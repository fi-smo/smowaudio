//! Notifications for audio device changes: plugged in, removed, enabled/disabled, a new
//! Windows default device, or a device renamed in Windows' Sound settings.

#![allow(non_snake_case)]

use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::Result;
use windows::Win32::Devices::FunctionDiscovery::{PKEY_DeviceInterface_FriendlyName, PKEY_Device_DeviceDesc, PKEY_Device_FriendlyName};
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Media::Audio::{
    EDataFlow, ERole, IMMNotificationClient, IMMNotificationClient_Impl, DEVICE_STATE,
};
use windows_core::{implement, PCWSTR};

use super::device;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Event {
    /// Devices came, went or became the default.
    Changed,
    /// Only a device's name changed.
    Renamed,
}

#[implement(IMMNotificationClient)]
struct Listener {
    // Windows calls these from its own threads.
    events: Mutex<Sender<Event>>,
}

impl Listener {
    fn send(&self, event: Event) {
        if let Ok(events) = self.events.lock() {
            let _ = events.send(event);
        }
    }

    fn notify(&self) {
        self.send(Event::Changed);
    }
}

/// Whether a property is one of the device's names. Other properties (a Bluetooth headset's
/// battery level, say) change often and matter to nothing here.
fn is_name(key: &PROPERTYKEY) -> bool {
    [PKEY_Device_FriendlyName, PKEY_Device_DeviceDesc, PKEY_DeviceInterface_FriendlyName]
        .iter()
        .any(|k| k.fmtid == key.fmtid && k.pid == key.pid)
}

impl IMMNotificationClient_Impl for Listener_Impl {
    fn OnDeviceStateChanged(&self, _device: &PCWSTR, _state: DEVICE_STATE) -> windows_core::Result<()> {
        self.notify();
        Ok(())
    }

    fn OnDeviceAdded(&self, _device: &PCWSTR) -> windows_core::Result<()> {
        self.notify();
        Ok(())
    }

    fn OnDeviceRemoved(&self, _device: &PCWSTR) -> windows_core::Result<()> {
        self.notify();
        Ok(())
    }

    fn OnDefaultDeviceChanged(&self, _flow: EDataFlow, _role: ERole, _device: &PCWSTR) -> windows_core::Result<()> {
        self.notify();
        Ok(())
    }

    fn OnPropertyValueChanged(&self, _device: &PCWSTR, key: &PROPERTYKEY) -> windows_core::Result<()> {
        if is_name(key) {
            self.send(Event::Renamed);
        }
        Ok(())
    }
}

/// Calls `on_change` after audio devices change, once things have been quiet for 1.5 s (plugging
/// in a USB headset fires a burst of events), or only `on_rename` when all that changed is a
/// device's name. Runs until `keep_going` returns false.
pub fn watch(keep_going: impl Fn() -> bool, mut on_change: impl FnMut(), mut on_rename: impl FnMut()) -> Result<()> {
    let enumerator = device::enumerator()?;
    let (tx, rx) = channel();
    let client: IMMNotificationClient = Listener { events: Mutex::new(tx) }.into();
    unsafe { enumerator.RegisterEndpointNotificationCallback(&client)? };

    while keep_going() {
        match rx.recv_timeout(Duration::from_millis(500)) {
            Ok(first) => {
                let mut seen = vec![first];
                let mut last_event = Instant::now();
                while last_event.elapsed() < Duration::from_millis(1500) {
                    if let Ok(event) = rx.recv_timeout(Duration::from_millis(100)) {
                        seen.push(event);
                        last_event = Instant::now();
                    }
                }
                if seen.contains(&Event::Changed) {
                    on_change();
                }
                if seen.contains(&Event::Renamed) {
                    on_rename();
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }

    unsafe { enumerator.UnregisterEndpointNotificationCallback(&client)? };
    Ok(())
}
