//! The taskbar widget: the playing output device and live meters for Game, Chat, Media, Aux,
//! Master and the mic (each can be hidden), on the taskbar left of the notification area. A click
//! opens its own flyout: the outputs, the volumes of what it shows, and which parts it shows.
//! Scroll over the device to switch outputs, over the meters for the master volume; right-click
//! for a menu.
//!
//! The strip is drawn by `widget`; this feeds it the app's state. It runs on the strip's own
//! thread, which shares its input with Explorer's taskbar, so the state is only ever try-locked
//! and anything slow is handed to the thread that does it (the flyout to the main thread, output
//! and volume changes to the shortcut worker, which also shows the overlay).

mod widget;

use std::sync::Arc;

use widget::{Action, Device, MenuChoice, Part, Shown, Source, BARS};

use crate::app::AppHandle;
use crate::config::{TaskbarParts, CHANNEL_COUNT, CHANNEL_NAMES};
use crate::dsp::chain::ChannelSettings;
use crate::flyout::{meter_fraction, short_name};

/// Puts the widget on the taskbar (or keeps it there). Any thread.
pub fn start(app: &AppHandle) {
    let app = *app;
    // Created on the widget's thread, which then has COM for reading the device's form factor.
    widget::start(Arc::new(move || Box::new(AppSource { app, output: None, _com: crate::audio::ComGuard::new() }) as Box<dyn Source>));
}

pub fn set_enabled(app: &AppHandle, on: bool) {
    if on {
        start(app);
    } else {
        widget::stop();
    }
}

/// Shows or hides one of the widget's parts (a `TaskbarParts` key). The widget picks it up
/// within a frame. Call on the main thread.
pub fn set_part(app: &AppHandle, key: &str, on: bool) {
    app.state().update(|c| c.taskbar_parts.set(key, on));
    crate::notify_config_changed(app, "taskbar");
}

/// What the widget shows, in its terms.
fn shown(parts: &TaskbarParts) -> Shown {
    let rows = parts.rows();
    let mut bars = [false; BARS];
    bars[..CHANNEL_COUNT + 1].copy_from_slice(&rows);
    bars[BARS - 1] = parts.mic;
    Shown { name: parts.name, bars }
}

struct AppSource {
    app: AppHandle,
    /// The playing device's id and name, as last shown.
    output: Option<(Option<String>, Option<String>)>,
    _com: crate::audio::ComGuard,
}

impl Source for AppSource {
    fn sample(&mut self) -> Option<([f32; BARS], [bool; BARS])> {
        let state = self.app.state();
        let engine = state.engine.try_lock()?;
        let config = state.config.try_lock()?;
        let Some(engine) = engine.as_ref() else { return Some(([0.0; BARS], [true; BARS])) };
        let meters = engine.meters();
        let mut levels = [0f32; BARS];
        let mut off = [false; BARS];
        // Game, Chat, Media, Aux, then Master.
        for (i, pair) in meters.channels.iter().chain(std::iter::once(&meters.master)).enumerate() {
            off[i] = config.master.muted || config.channels.get(i).is_some_and(|c| c.settings.muted);
            levels[i] = meter_fraction(pair[0].max(pair[1]));
        }
        let mic_running = engine.shared.status.try_lock()?.get("Microphone").is_some_and(|s| s == "running");
        off[BARS - 1] = !mic_running || config.mic.muted;
        levels[BARS - 1] = meter_fraction(meters.mic.output_db);
        Some((levels, off))
    }

    fn shown(&mut self) -> Option<Shown> {
        Some(shown(&self.app.state().config.try_lock()?.taskbar_parts))
    }

    fn device(&mut self) -> Option<Device> {
        let state = self.app.state();
        let id = state.playing_output.try_lock()?.clone();
        let name = state.playing_output_name.try_lock()?.clone();
        if self.output.as_ref() == Some(&(id.clone(), name.clone())) {
            return None;
        }
        self.output = Some((id.clone(), name.clone()));
        let name = name.unwrap_or_default();
        // Reading the form factor is a quick property lookup, and only happens when the device changes.
        let worn = id.as_deref().and_then(|id| crate::audio::device::is_worn(id).ok()).unwrap_or_else(|| worn_by_name(&name));
        Some(Device { label: if name.is_empty() { "No output".into() } else { short_name(&name) }, worn })
    }

    fn tips(&mut self) -> Option<[String; 2]> {
        let state = self.app.state();
        let name = state.playing_output_name.try_lock()?.clone();
        let config = state.config.try_lock()?;
        let device = format!("{}\nClick for the outputs · Scroll to switch outputs", name.as_deref().unwrap_or("No output device"));
        let volume = |s: &ChannelSettings| if s.muted { "muted".to_string() } else { format!("{} %", (s.volume * 100.0).round()) };
        let channels: Vec<String> =
            config.channels.iter().zip(CHANNEL_NAMES).map(|(c, name)| format!("{name} {}", volume(&c.settings))).collect();
        let meters = format!(
            "{}\nMaster {} · Mic {}\nClick for the volumes · Scroll for the master volume",
            channels.join(" · "),
            volume(&config.master),
            if config.mic.muted { "muted" } else { "on" },
        );
        Some([device, meters])
    }

    fn act(&mut self, action: Action) {
        let app = self.app;
        let flyout = move |(x, y): (f64, f64), widget: bool| {
            let _ = slint::invoke_from_event_loop(move || crate::app::toggle_flyout(&app, x, y, widget));
        };
        match action {
            Action::Click { at, .. } => flyout(at, true),
            Action::Scroll { part, steps } => {
                let action = match (part, steps > 0) {
                    (Part::Device, true) => "output.previous",
                    (Part::Device, false) => "output.next",
                    (Part::Meters, true) => "channel.master.volume_up",
                    (Part::Meters, false) => "channel.master.volume_down",
                };
                for _ in 0..steps.unsigned_abs() {
                    crate::hotkeys::trigger(action);
                }
            }
            Action::Menu { choice, at } => match choice {
                MenuChoice::Widget => flyout(at, true),
                MenuChoice::QuickControls => flyout(at, false),
                MenuChoice::OpenApp => {
                    let _ = slint::invoke_from_event_loop(move || crate::mainwin::open(&app, None));
                }
                MenuChoice::Hide => {
                    widget::stop();
                    // Saving and telling the open windows may wait on the app's locks: not on this thread.
                    std::thread::spawn(move || {
                        app.state().update(|c| c.taskbar_widget = false);
                        crate::notify_config_changed(&app, "taskbar");
                    });
                }
            },
        }
    }
}

/// "Headphones (…)", "Arctis Nova…": a guess for drivers that don't say what they are.
fn worn_by_name(name: &str) -> bool {
    let name = name.to_lowercase();
    ["headphone", "headset", "earphone", "earbud", "buds", "airpods", "arctis", "słuchawki"].iter().any(|w| name.contains(w))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worn_devices_are_guessed_from_their_names() {
        assert!(worn_by_name("Headphones (Arctis Nova Pro Wireless)"));
        assert!(!worn_by_name("Speakers (soundcore Select 4 Go)"));
    }

    #[test]
    fn parts_map_to_the_widgets_meters() {
        let mut parts = TaskbarParts::default();
        assert_eq!(shown(&parts).bars, [true, true, true, true, false, true]);
        parts.set("chat", false);
        parts.set("master", true);
        parts.set("mic", false);
        let s = shown(&parts);
        assert_eq!(s.bars, [true, false, true, true, true, false]);
        assert!(s.name);
        assert!(!parts.get("chat") && parts.get("master"));
    }
}
