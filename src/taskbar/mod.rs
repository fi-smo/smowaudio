//! The taskbar widget: the playing output device and live meters for Game, Chat, Media, Aux,
//! Master and the mic, on the taskbar left of the notification area. Every part is its own
//! widget: a click opens that part's own flyout (`popup`), the scroll wheel changes its volume
//! (over the device: switches outputs), and its tooltip tells what it is. Which parts it shows
//! and on which monitors is set under Settings → General.
//!
//! The strip is drawn by `widget`; this feeds it the app's state. It runs on the strip's own
//! thread, which shares its input with Explorer's taskbar, so the state is only ever try-locked
//! and anything slow is handed to the thread that does it (the flyouts to the main thread, output
//! and volume changes to the shortcut worker, which also shows the overlay).

pub mod popup;
mod widget;

use std::sync::Arc;

use widget::{Action, Device, MenuChoice, Part, Shown, Source, Taskbars, BARS};

use crate::app::AppHandle;
use crate::config::{TaskbarMonitors, TaskbarParts, CHANNEL_COUNT, CHANNEL_NAMES};
use crate::dsp::chain::ChannelSettings;
use crate::flyout::meter_fraction;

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
        let _ = slint::invoke_from_event_loop(popup::hide);
    }
}

/// What the widget shows and where, in its terms.
fn shown(parts: &TaskbarParts, monitors: TaskbarMonitors) -> Shown {
    let rows = parts.rows();
    let mut bars = [false; BARS];
    bars[..CHANNEL_COUNT + 1].copy_from_slice(&rows);
    bars[BARS - 1] = parts.mic;
    let taskbars = match monitors {
        TaskbarMonitors::All => Taskbars::All,
        TaskbarMonitors::Main => Taskbars::Main,
        TaskbarMonitors::Others => Taskbars::Others,
    };
    Shown { name: parts.name, bars, taskbars }
}

/// The flyout a part opens.
fn popup_kind(part: Part) -> popup::Kind {
    match part {
        Part::Device => popup::Kind::Device,
        Part::Bar(i) if i < CHANNEL_COUNT => popup::Kind::Channel(i),
        Part::Bar(i) if i == CHANNEL_COUNT => popup::Kind::Master,
        Part::Bar(_) => popup::Kind::Mic,
    }
}

/// The shortcut action a wheel step over a part runs: up, or down.
fn scroll_action(part: Part, up: bool) -> String {
    match part {
        Part::Device => (if up { "output.previous" } else { "output.next" }).to_string(),
        Part::Bar(i) if i < CHANNEL_COUNT + 1 => {
            let name = if i < CHANNEL_COUNT { CHANNEL_NAMES[i].to_lowercase() } else { "master".to_string() };
            format!("channel.{name}.{}", if up { "volume_up" } else { "volume_down" })
        }
        Part::Bar(_) => (if up { "mic.gain_up" } else { "mic.gain_down" }).to_string(),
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
        let config = self.app.state().config.try_lock()?;
        Some(shown(&config.taskbar_parts, config.taskbar_monitors))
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
        Some(Device { label: if name.is_empty() { "No output".into() } else { crate::audio::device::label(&name) }, worn })
    }

    fn tip(&mut self, part: Part) -> Option<String> {
        let state = self.app.state();
        let volume = |s: &ChannelSettings| if s.muted { "muted".to_string() } else { format!("{} %", (s.volume * 100.0).round()) };
        Some(match part {
            Part::Device => {
                let name = state.playing_output_name.try_lock()?.clone();
                format!("{}\nClick for the outputs · Scroll to switch outputs", name.as_deref().unwrap_or("No output device"))
            }
            Part::Bar(i) => {
                let config = state.config.try_lock()?;
                if i < CHANNEL_COUNT {
                    format!("{} {}\nClick for its volume and apps · Scroll for its volume", CHANNEL_NAMES[i], volume(&config.channels[i].settings))
                } else if i == CHANNEL_COUNT {
                    format!("Master {}\nClick for its volume · Scroll for its volume", volume(&config.master))
                } else {
                    format!("Mic {}\nClick for Mute and Listen · Scroll for its gain", if config.mic.muted { "muted" } else { "on" })
                }
            }
        })
    }

    fn act(&mut self, action: Action) {
        let app = self.app;
        match action {
            Action::Click { part, at: (x, y) } => popup::toggle(&app, popup_kind(part), x, y),
            Action::Scroll { part, steps } => {
                let action = scroll_action(part, steps > 0);
                for _ in 0..steps.unsigned_abs() {
                    crate::hotkeys::trigger(&action);
                }
            }
            Action::Menu { choice, at: (x, y) } => match choice {
                MenuChoice::QuickControls => {
                    let _ = slint::invoke_from_event_loop(move || crate::app::toggle_flyout(&app, x, y));
                }
                MenuChoice::WidgetSettings => {
                    let _ = slint::invoke_from_event_loop(move || crate::mainwin::open(&app, Some("settings:general")));
                }
                MenuChoice::OpenApp => {
                    let _ = slint::invoke_from_event_loop(move || crate::mainwin::open(&app, None));
                }
                MenuChoice::Hide => {
                    widget::stop();
                    let _ = slint::invoke_from_event_loop(popup::hide);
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
        assert_eq!(shown(&parts, TaskbarMonitors::All).bars, [true, true, true, true, false, true]);
        parts.set("chat", false);
        parts.set("master", true);
        parts.set("mic", false);
        let s = shown(&parts, TaskbarMonitors::Others);
        assert_eq!(s.bars, [true, false, true, true, true, false]);
        assert_eq!(s.taskbars, Taskbars::Others);
        assert!(s.name);
    }

    #[test]
    fn each_part_has_its_own_flyout_and_wheel() {
        assert_eq!(popup_kind(Part::Device), popup::Kind::Device);
        assert_eq!(popup_kind(Part::Bar(2)), popup::Kind::Channel(2));
        assert_eq!(popup_kind(Part::Bar(4)), popup::Kind::Master);
        assert_eq!(popup_kind(Part::Bar(5)), popup::Kind::Mic);
        assert_eq!(scroll_action(Part::Bar(0), true), "channel.game.volume_up");
        assert_eq!(scroll_action(Part::Bar(4), false), "channel.master.volume_down");
        assert_eq!(scroll_action(Part::Bar(5), true), "mic.gain_up");
        assert_eq!(scroll_action(Part::Device, false), "output.next");
    }
}
