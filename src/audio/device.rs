use anyhow::{Context, Result};
use serde::Serialize;
use windows::core::PCWSTR;
use windows::Win32::Devices::FunctionDiscovery::{PKEY_Device_EnumeratorName, PKEY_Device_FriendlyName};
use windows::Win32::Media::Audio::{
    eCapture, eConsole, eRender, EDataFlow, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator,
    DEVICE_STATE_ACTIVE,
};
use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_ALL, STGM_READ};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Flow {
    Render,
    Capture,
}

impl Flow {
    fn data_flow(self) -> EDataFlow {
        match self {
            Flow::Render => eRender,
            Flow::Capture => eCapture,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct DeviceInfo {
    pub id: String,
    pub name: String,
    pub flow: Flow,
    pub is_default: bool,
    /// Hardware description in the trailing parentheses, e.g. "VB-Audio Cable A".
    /// Survives the user renaming the endpoint, so it is used to pair cable sides.
    pub hardware: String,
    /// A Bluetooth headset's Hands-Free (call) endpoint, see [`is_hands_free`].
    pub hands_free: bool,
}

/// Hardware names of virtual audio drivers that must never be used as "physical" devices.
/// Other mixer apps (Sonar, Wave Link, Voicemeeter) often leave theirs set as the Windows default.
const VIRTUAL_HARDWARE: &[&str] = &["VB-Audio", "SteelSeries Sonar", "Elgato Virtual Audio", "Voicemeeter", "VoiceMeeter"];

impl DeviceInfo {
    pub fn is_virtual(&self) -> bool {
        VIRTUAL_HARDWARE.iter().any(|v| self.hardware.contains(v))
    }

    /// One of VB-Audio's virtual cables, whose sound comes out of its recording side.
    pub fn is_cable(&self) -> bool {
        self.hardware.contains("VB-Audio") && self.hardware.contains("Cable")
    }

    /// Whether Smowaudio may pick the device on its own: not virtual, and not a Bluetooth
    /// headset's Hands-Free side, which would silence the headphones (see [`is_hands_free`]).
    fn automatic_ok(&self) -> bool {
        !self.is_virtual() && !self.hands_free
    }
}

pub fn enumerator() -> Result<IMMDeviceEnumerator> {
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }.context("create device enumerator")
}

pub fn device_id(device: &IMMDevice) -> Result<String> {
    unsafe {
        let raw = device.GetId()?;
        let id = raw.to_string();
        CoTaskMemFree(Some(raw.0 as *const _));
        Ok(id?)
    }
}

fn string_property(device: &IMMDevice, key: &windows::Win32::Foundation::PROPERTYKEY) -> Result<String> {
    unsafe {
        let store = device.OpenPropertyStore(STGM_READ)?;
        let value = store.GetValue(key)?;
        let raw = PropVariantToStringAlloc(&value)?;
        let text = raw.to_string();
        CoTaskMemFree(Some(raw.0 as *const _));
        Ok(text?)
    }
}

pub fn friendly_name(device: &IMMDevice) -> Result<String> {
    string_property(device, &PKEY_Device_FriendlyName)
}

/// Whether the device is a Bluetooth headset's Hands-Free (call) side: "Headset (OnePlus Buds)"
/// for recording, "Headset (OnePlus Buds Hands-Free)" for playback. Opening either switches the
/// headset into its call profile, which silences its music side ("Headphones (OnePlus Buds)")
/// for as long as it stays open, and leaves only low-quality mono sound.
fn is_hands_free(device: &IMMDevice) -> bool {
    string_property(device, &PKEY_Device_EnumeratorName).is_ok_and(|e| e.eq_ignore_ascii_case("BTHHFENUM"))
}

/// Whether the device is worn (headphones, a headset, earbuds) rather than speakers, from the
/// form factor its driver reports.
pub fn is_worn(id: &str) -> Result<bool> {
    use windows::Win32::Media::Audio::{Handset, Headphones, Headset, PKEY_AudioEndpoint_FormFactor};
    use windows::Win32::System::Com::StructuredStorage::PropVariantToUInt32;
    unsafe {
        let store = by_id(id)?.OpenPropertyStore(STGM_READ)?;
        let value = store.GetValue(&PKEY_AudioEndpoint_FormFactor)?;
        let form = PropVariantToUInt32(&value)?;
        Ok([Headphones.0, Headset.0, Handset.0].contains(&(form as i32)))
    }
}

/// Splits Windows' "Speakers (Realtek(R) Audio)" into the device's own name, which the user can
/// change in Windows' Sound settings, and the hardware in the trailing parentheses, which can
/// hold parentheses of its own. A name without them is all name, with no hardware.
pub fn split_name(full: &str) -> (&str, &str) {
    let trimmed = full.trim();
    if let Some(inner_end) = trimmed.strip_suffix(')').map(str::len) {
        let mut depth = 0;
        for (i, c) in trimmed.char_indices().rev() {
            match c {
                ')' => depth += 1,
                '(' => {
                    depth -= 1;
                    if depth == 0 {
                        return (trimmed[..i].trim(), trimmed[i + 1..inner_end].trim());
                    }
                }
                _ => {}
            }
        }
    }
    (trimmed, "")
}

/// The hardware without Windows' numbering of duplicates: "5- soundcore Select 4 Go".
fn hardware_label(hardware: &str) -> &str {
    match hardware.split_once("- ") {
        Some((n, rest)) if !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()) => rest.trim(),
        _ => hardware,
    }
}

/// What the app calls a device: its name in Windows ("Speakers", or whatever the user renamed it
/// to there), or the hardware when that name is empty.
pub fn label(full: &str) -> String {
    match split_name(full) {
        ("", "") => full.trim().to_string(),
        ("", hardware) => hardware_label(hardware).to_string(),
        (name, _) => name.to_string(),
    }
}

/// Labels for a list of devices, with the hardware added where two share a name, so two
/// "Speakers" become "Speakers (Realtek(R) Audio)" and "Speakers (soundcore Select 4 Go)".
pub fn labels<'a>(names: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let names: Vec<&str> = names.into_iter().collect();
    let short: Vec<String> = names.iter().map(|n| label(n)).collect();
    names
        .iter()
        .zip(&short)
        .map(|(full, l)| {
            let shared = short.iter().filter(|o| o.eq_ignore_ascii_case(l)).count() > 1;
            match split_name(full) {
                (name, hardware) if shared && !name.is_empty() && !hardware.is_empty() => {
                    format!("{l} ({})", hardware_label(hardware))
                }
                _ => l.clone(),
            }
        })
        .collect()
}

fn hardware_part(name: &str) -> String {
    match split_name(name) {
        (_, "") => name.to_string(),
        (_, hardware) => hardware.to_string(),
    }
}

pub fn list(flow: Flow) -> Result<Vec<DeviceInfo>> {
    let enumerator = enumerator()?;
    let default_id = unsafe { enumerator.GetDefaultAudioEndpoint(flow.data_flow(), eConsole) }
        .ok()
        .and_then(|d| device_id(&d).ok());
    let collection = unsafe { enumerator.EnumAudioEndpoints(flow.data_flow(), DEVICE_STATE_ACTIVE)? };
    let count = unsafe { collection.GetCount()? };
    let mut out = Vec::with_capacity(count as usize);
    for i in 0..count {
        let device = unsafe { collection.Item(i)? };
        let id = device_id(&device)?;
        let name = friendly_name(&device).unwrap_or_else(|_| id.clone());
        out.push(DeviceInfo {
            is_default: default_id.as_deref() == Some(id.as_str()),
            hardware: hardware_part(&name),
            hands_free: is_hands_free(&device),
            id,
            name,
            flow,
        });
    }
    Ok(out)
}

pub fn by_id(id: &str) -> Result<IMMDevice> {
    let wide: Vec<u16> = id.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe { enumerator()?.GetDevice(PCWSTR(wide.as_ptr())) }.with_context(|| format!("device {id} not found"))
}

/// The device to use for a physical role, in order: the user's explicit choice if it's connected;
/// `preferred` (their own Windows default from before Smowaudio made the cables default) if
/// it's connected and physical; the current Windows default if physical; any physical device.
/// Never a virtual device: a cable would feed back into itself, another mixer's device may be dead.
/// Never on its own a Bluetooth headset's Hands-Free side: with no other microphone connected,
/// recording from earbuds' call mic would silence the music they play (the user can still pick it).
pub fn resolve_physical(flow: Flow, configured: Option<&str>, preferred: Option<&str>) -> Result<IMMDevice> {
    let devices = list(flow)?;
    let active = |id: Option<&str>| id.and_then(|id| devices.iter().find(|d| d.id == id));
    let pick = active(configured)
        .or_else(|| active(preferred).filter(|d| d.automatic_ok()))
        .or_else(|| devices.iter().find(|d| d.is_default && d.automatic_ok()))
        .or_else(|| devices.iter().find(|d| d.automatic_ok()))
        .context("no physical audio device available")?;
    by_id(&pick.id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_split_into_the_windows_name_and_the_hardware() {
        assert_eq!(split_name("Speakers (Realtek(R) Audio)"), ("Speakers", "Realtek(R) Audio"));
        assert_eq!(split_name("Desk (left) (Realtek(R) Audio)"), ("Desk (left)", "Realtek(R) Audio"));
        assert_eq!(split_name("Speakers (5- soundcore Select 4 Go )"), ("Speakers", "5- soundcore Select 4 Go"));
        assert_eq!(split_name("Speakers"), ("Speakers", ""));
        assert_eq!(hardware_part("CABLE-A Input (VB-Audio Cable A)"), "VB-Audio Cable A");
        assert_eq!(hardware_part("Speakers (Realtek(R) Audio)"), "Realtek(R) Audio");
    }

    #[test]
    #[ignore = "lists the real devices"]
    fn finds_bluetooth_hands_free_devices() {
        let _com = crate::audio::ComGuard::new();
        for flow in [Flow::Render, Flow::Capture] {
            for d in list(flow).unwrap() {
                println!("{flow:?} hands_free={} {}", d.hands_free, d.name);
            }
        }
    }

    #[test]
    fn devices_go_by_the_name_they_have_in_windows() {
        assert_eq!(label("Speakers (Realtek(R) Audio)"), "Speakers");
        assert_eq!(label("Apple DAC (USB-C to 3.5mm Headphone Jack Adapter)"), "Apple DAC");
        assert_eq!(label("Desk (left) (Realtek(R) Audio)"), "Desk (left)");
        assert_eq!(label("(5- soundcore Select 4 Go )"), "soundcore Select 4 Go");
        assert_eq!(label("Speakers"), "Speakers");
    }

    #[test]
    fn devices_sharing_a_name_add_their_hardware() {
        let names = ["Speakers (Realtek(R) Audio)", "Speakers (5- soundcore Select 4 Go )", "Apple DAC (USB-C Adapter)"];
        assert_eq!(labels(names), ["Speakers (Realtek(R) Audio)", "Speakers (soundcore Select 4 Go)", "Apple DAC"]);
    }
}
