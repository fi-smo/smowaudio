//! The taskbar widget: the playing output device and live meters for Game, Chat, Media, Aux and
//! the mic, on the taskbar left of the notification area. Click the device to pick another
//! output and the meters for the quick controls; scroll over the device to switch outputs and
//! over the meters for the master volume. Right-click for a menu.
//!
//! The strip is drawn by `widget`; this feeds it the app's state. It runs on the strip's own
//! thread, which shares its input with Explorer's taskbar, so the state is only ever try-locked
//! and anything slow is handed to the thread that does it (the flyout to the main thread, output
//! and volume changes to the shortcut worker, which also shows the overlay).

mod widget;

use std::sync::Arc;

use widget::{Action, Device, MenuChoice, Part, Source, BARS};

use crate::app::AppHandle;
use crate::config::CHANNEL_NAMES;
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
        for (i, pair) in meters.channels.iter().enumerate() {
            off[i] = config.master.muted || config.channels.get(i).is_some_and(|c| c.settings.muted);
            levels[i] = meter_fraction(pair[0].max(pair[1]));
        }
        let mic_running = engine.shared.status.try_lock()?.get("Microphone").is_some_and(|s| s == "running");
        off[BARS - 1] = !mic_running || config.mic.muted;
        levels[BARS - 1] = meter_fraction(meters.mic.output_db);
        Some((levels, off))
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
        let device = format!(
            "{}\nClick to choose the output · Scroll to switch outputs",
            name.as_deref().unwrap_or("No output device")
        );
        let volume = |s: &ChannelSettings| if s.muted { "muted".to_string() } else { format!("{} %", (s.volume * 100.0).round()) };
        let channels: Vec<String> =
            config.channels.iter().zip(CHANNEL_NAMES).map(|(c, name)| format!("{name} {}", volume(&c.settings))).collect();
        let meters = format!(
            "{}\nMaster {} · Mic {}\nClick for quick controls · Scroll for the master volume",
            channels.join(" · "),
            volume(&config.master),
            if config.mic.muted { "muted" } else { "on" },
        );
        Some([device, meters])
    }

    fn act(&mut self, action: Action) {
        let app = self.app;
        let flyout = move |(x, y): (f64, f64), outputs: bool| {
            let _ = slint::invoke_from_event_loop(move || crate::app::toggle_flyout(&app, x, y, outputs));
        };
        match action {
            Action::Click { part, at } => flyout(at, part == Part::Device),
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
                MenuChoice::QuickControls => flyout(at, false),
                MenuChoice::ChooseOutput => flyout(at, true),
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
}
