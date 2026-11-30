//! Puts the taskbar widget on the taskbar with moving sample meters, for checking its look and
//! clicks without the app around it (it can run next to an installed Smowaudio):
//! `cargo run --example taskbar_preview [seconds] [device name] [muted] [parts=ngcmaMi]`
//! Clicks, scrolling and menu choices are printed; "Hide from the taskbar" or the time limit ends it.
#[allow(dead_code)]
#[path = "../src/taskbar/widget.rs"]
mod widget;

use std::time::{Duration, Instant};

use widget::{Action, Device, MenuChoice, Part, Shown, Source, Taskbars, BARS};

struct Sample {
    started: Instant,
    label: String,
    muted: bool,
    sent_device: bool,
}

impl Source for Sample {
    fn sample(&mut self) -> Option<([f32; BARS], [bool; BARS])> {
        let t = self.started.elapsed().as_secs_f32();
        // Game busy, Chat in bursts of speech, Media steady, Aux silent, the mic talking now and then.
        let speech = |t: f32| if (t * 0.7).sin() > 0.2 { 0.55 + 0.3 * (t * 9.0).sin().abs() } else { 0.0 };
        let game = 0.7 + 0.2 * (t * 5.3).sin() * (t * 1.7).cos();
        let media = 0.62 + 0.08 * (t * 3.1).sin();
        let levels = [game, speech(t), media, 0.0, game.max(media) + 0.04, speech(t + 2.5)];
        let mut off = [false; BARS];
        if self.muted {
            off[3] = true;
            off[BARS - 1] = true;
        }
        Some((levels, off))
    }

    fn shown(&mut self) -> Option<Shown> {
        // `parts=` and letters: n(ame) g c m a M(aster) i (mic), e.g. `parts=ngmMi`.
        let spec = std::env::args().find_map(|a| a.strip_prefix("parts=").map(str::to_string));
        let Some(spec) = spec else {
            return Some(Shown { name: true, bars: [true, true, true, true, false, true], taskbars: Taskbars::All });
        };
        let has = |c: char| spec.contains(c);
        let bars = [has('g'), has('c'), has('m'), has('a'), has('M'), has('i')];
        Some(Shown { name: has('n'), bars, taskbars: Taskbars::All })
    }

    fn device(&mut self) -> Option<Device> {
        if self.sent_device {
            return None;
        }
        self.sent_device = true;
        let worn = self.label.to_lowercase().contains("headphone") || self.label.to_lowercase().contains("arctis");
        Some(Device { label: self.label.clone(), worn })
    }

    fn tip(&mut self, part: Part) -> Option<String> {
        const NAMES: [&str; BARS] = ["Game", "Chat", "Media", "Aux", "Master", "Mic"];
        Some(match part {
            Part::Device => format!("{}\nClick for the outputs · Scroll to switch outputs", self.label),
            Part::Bar(i) => format!("{} 80 %\nClick for its own flyout · Scroll for its volume", NAMES[i]),
        })
    }

    fn act(&mut self, action: Action) {
        println!("{action:?}");
        if let Action::Menu { choice: MenuChoice::Hide, .. } = action {
            widget::stop();
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let seconds = args.first().and_then(|s| s.parse::<u64>().ok());
    let label = args.get(1).cloned().unwrap_or_else(|| "soundcore Select 4 Go".into());
    let muted = args.iter().any(|a| a == "muted");
    if let Some(seconds) = seconds {
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(seconds));
            widget::stop();
        });
    }
    widget::run(Box::new(Sample { started: Instant::now(), label, muted, sent_device: false }));
}
