//! The flyout of one part of the taskbar widget, opened by clicking that part: the output device
//! (every output, and the device's own volume), a channel (its volume and meter, and the apps
//! playing on it), Master (its volume and the device's), or the mic (its level, Mute and Listen).
//! A small window of its own (ui/part.slint) on the main thread, placed above the part clicked,
//! hidden again when it loses focus like the tray flyout.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use slint::winit_030::{winit, WinitWindowAccessor};
use slint::{ComponentHandle, Model, ModelRc, VecModel};

use crate::app::AppHandle;
use crate::audio;
use crate::config::{CHANNEL_COUNT, CHANNEL_NAMES};
use crate::flyout::{meter_fraction, mic_summary, output_choices, place, update_row, Anchor};
use crate::ui::{Device, PartApp, PartWindow, Px, Row, Theme};

/// Width in logical pixels (ui/part.slint); the height follows the content.
const WIDTH: f64 = 280.0;
/// How often the meters update while it's open.
const METER_EVERY: Duration = Duration::from_millis(50);
/// The apps and the device's volume are read again this often (in meter ticks: once a second).
const SLOW_EVERY: u32 = 20;
const PEAK_HOLD: Duration = Duration::from_millis(900);
/// The most apps listed for a channel.
const MAX_APPS: usize = 8;

/// Which part of the widget a flyout is for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Device,
    /// Game, Chat, Media or Aux.
    Channel(usize),
    Master,
    Mic,
}

impl Kind {
    /// The channel row it controls: 0..3 the channels, 4 Master.
    fn row(self) -> Option<usize> {
        match self {
            Kind::Channel(i) => Some(i),
            Kind::Master => Some(CHANNEL_COUNT),
            _ => None,
        }
    }
}

thread_local! {
    static POPUP: RefCell<Option<Popup>> = const { RefCell::new(None) };
}

struct Popup {
    window: PartWindow,
    devices: Rc<VecModel<Device>>,
    apps: Rc<VecModel<PartApp>>,
    /// Each listed app's processes, for its meter.
    app_pids: Vec<Vec<u32>>,
    kind: Kind,
    /// When and for which part it last hid by losing focus: the click on that same part that
    /// took the focus mustn't open it again.
    hidden: Option<(Kind, Instant)>,
    /// Where it hangs, to place it again when its height changes.
    anchor: Option<Anchor>,
    /// The row's peak hold and when it was last raised.
    hold: (f32, Instant),
    timer: slint::Timer,
    ticks: u32,
}

/// Creates the window, hidden. Call on the main thread once the Slint backend is set up.
pub fn create(app: &AppHandle) -> Result<(), slint::PlatformError> {
    let window = crate::app::create_window(crate::app::WindowKind::Flyout, PartWindow::new)?;
    let devices = Rc::new(VecModel::<Device>::default());
    let apps = Rc::new(VecModel::<PartApp>::default());
    window.set_devices(ModelRc::from(devices.clone()));
    window.set_apps(ModelRc::from(apps.clone()));
    wire_callbacks(&window, app);
    POPUP.with(|p| {
        *p.borrow_mut() = Some(Popup {
            window,
            devices,
            apps,
            app_pids: Vec::new(),
            kind: Kind::Device,
            hidden: None,
            anchor: None,
            hold: (0.0, Instant::now()),
            timer: slint::Timer::default(),
            ticks: 0,
        })
    });
    Ok(())
}

pub fn is_window(id: winit::window::WindowId) -> bool {
    POPUP.with(|p| p.borrow().as_ref().and_then(|p| p.window.window().with_winit_window(|w: &winit::window::Window| w.id())))
        == Some(id)
}

/// Shows the flyout for `kind` above a point on the taskbar (physical pixels), or hides it if
/// it's already open for that part. Any thread.
pub fn toggle(app: &AppHandle, kind: Kind, x: f64, y: f64) {
    let app = *app;
    let _ = slint::invoke_from_event_loop(move || {
        let (open, recently_hidden) = POPUP.with(|p| {
            let p = p.borrow();
            let Some(p) = p.as_ref() else { return (None, false) };
            let open = p.window.window().is_visible().then_some(p.kind);
            let recent = p.hidden.is_some_and(|(k, at)| k == kind && at.elapsed() < Duration::from_millis(350));
            (open, recent)
        });
        if open == Some(kind) {
            hide();
        } else if !recently_hidden {
            crate::flyout::hide();
            show(&app, kind, crate::app::anchor_at(x, y));
        }
    });
}

pub fn hide() {
    POPUP.with(|p| {
        if let Some(p) = p.borrow_mut().as_mut() {
            p.timer.stop();
            let _ = p.window.hide();
        }
    });
}

/// It lost focus (a click elsewhere): hide, and remember for which part.
pub fn lost_focus() {
    POPUP.with(|p| {
        if let Some(p) = p.borrow_mut().as_mut() {
            if p.window.window().is_visible() {
                p.hidden = Some((p.kind, Instant::now()));
            }
        }
    });
    hide();
}

/// Settings changed elsewhere: show them if it's open. Call on the main thread.
pub fn config_changed(app: &AppHandle, source: &str) {
    if source == "popup" {
        return;
    }
    let visible = POPUP.with(|p| p.borrow().as_ref().is_some_and(|p| p.window.window().is_visible()));
    if visible {
        refresh(app);
    }
}

fn show(app: &AppHandle, kind: Kind, anchor: Anchor) {
    POPUP.with(|p| {
        if let Some(p) = p.borrow_mut().as_mut() {
            p.kind = kind;
            p.hold = (0.0, Instant::now());
            p.apps.set_vec(Vec::new());
            p.app_pids.clear();
        }
    });
    refresh(app);
    POPUP.with(|p| {
        let mut p = p.borrow_mut();
        let Some(p) = p.as_mut() else { return };
        let w = &p.window;
        w.global::<Theme>().set_dark(!crate::apps_use_light_theme());
        w.global::<Px>().set_scale(anchor.scale as f32);
        // It comes back empty, and the renderer would only draw what changed since it was hidden.
        w.set_repaint(!w.get_repaint());
        p.anchor = Some(anchor);
        place(w.window(), anchor, size_for(w, anchor));
        if w.show().is_ok() {
            // Focus, so a click elsewhere hides it and the scroll wheel works over its sliders.
            slint::Timer::single_shot(Duration::from_millis(30), focus);
            // The window takes its new height a moment after it appears (it may still have the
            // last part's): sit on the taskbar again once it has.
            slint::Timer::single_shot(Duration::from_millis(16), replace);
            slint::Timer::single_shot(Duration::from_millis(120), replace);
        }
        let handle = *app;
        p.ticks = 0;
        p.timer.start(slint::TimerMode::Repeated, METER_EVERY, move || tick(&handle));
    });
}

/// Its size in physical pixels, from its layout (the window's own size lags behind a change).
fn size_for(w: &PartWindow, anchor: Anchor) -> (f64, f64) {
    (WIDTH * anchor.scale, w.get_wanted_height() as f64 * anchor.scale)
}

/// Places it above its part again, for content that changed its height (apps coming and going).
fn replace() {
    POPUP.with(|p| {
        let p = p.borrow();
        let Some(p) = p.as_ref().filter(|p| p.window.window().is_visible()) else { return };
        if let Some(anchor) = p.anchor {
            place(p.window.window(), anchor, size_for(&p.window, anchor));
        }
    });
}

fn focus() {
    POPUP.with(|p| {
        let p = p.borrow();
        let Some(p) = p.as_ref().filter(|p| p.window.window().is_visible()) else { return };
        p.window.window().with_winit_window(|w: &winit::window::Window| {
            w.focus_window();
            if let Some(hwnd) = crate::app::hwnd_of(w) {
                unsafe {
                    let _ = windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow(windows::Win32::Foundation::HWND(hwnd as *mut _));
                }
            }
        });
    });
}

/// Fills in everything but the meters, for the part it's open for.
fn refresh(app: &AppHandle) {
    let state = app.state();
    let config = state.config.lock().clone();
    let Some(kind) = POPUP.with(|p| p.borrow().as_ref().map(|p| p.kind)) else { return };
    let mic_status = state.engine.lock().as_ref().and_then(|e| e.shared.status.lock().get("Microphone").cloned());
    let outputs = (kind == Kind::Device).then(|| output_choices(&config).1);
    let (mic_text, mic_failed) = if kind == Kind::Mic { mic_summary(&config, mic_status.as_deref()) } else { Default::default() };
    let apps = match kind {
        Kind::Channel(ch) => Some(channel_apps(&config, ch)),
        _ => None,
    };
    let device = state.device_volume();
    let device_name = device.as_ref().and(state.playing_output_name.lock().clone()).map(|n| crate::audio::device::label(&n)).unwrap_or_default();

    POPUP.with(|p| {
        let mut p = p.borrow_mut();
        let Some(p) = p.as_mut() else { return };
        let w = &p.window;
        let (kind_name, heading) = match kind {
            Kind::Device => ("device", "Output".to_string()),
            Kind::Channel(i) => ("channel", CHANNEL_NAMES[i].to_string()),
            Kind::Master => ("master", "Master".to_string()),
            Kind::Mic => ("mic", "Mic".to_string()),
        };
        w.set_kind(kind_name.into());
        w.set_heading(heading.as_str().into());
        if let Kind::Channel(i) = kind {
            w.set_channel(i as i32);
        }
        if let Some(row) = kind.row() {
            let s = if row < CHANNEL_COUNT { &config.channels[row].settings } else { &config.master };
            let old = w.get_volume_row();
            w.set_volume_row(Row { name: heading.as_str().into(), volume: s.volume, muted: s.muted, level: old.level, peak: old.peak });
        }
        if let Some(outputs) = outputs {
            p.devices.set_vec(outputs);
        }
        if let Some(apps) = apps {
            // Keep each app's meter where it is; the meter timer moves it.
            let rows: Vec<PartApp> = apps
                .iter()
                .map(|(icon, _)| {
                    let level = p.apps.iter().find(|a| a.icon.name == icon.name).map_or(0.0, |a| a.level);
                    PartApp { icon: icon.clone(), level }
                })
                .collect();
            p.app_pids = apps.into_iter().map(|(_, pids)| pids).collect();
            p.apps.set_vec(rows);
        }
        w.set_device_shown(device.is_some());
        if let Some((_, v)) = &device {
            w.set_device_volume(v.volume);
            w.set_device_muted(v.muted);
        }
        w.set_device_name(device_name.into());
        w.set_mic_text(mic_text.into());
        w.set_mic_failed(mic_failed);
        w.set_mic_muted(config.mic.muted);
        w.set_mic_listen(config.mic.monitor);
    });
}

/// The apps on a channel (placed there, or Game's by default), playing ones first.
fn channel_apps(config: &crate::config::Config, channel: usize) -> Vec<(crate::ui::AppIcon, Vec<u32>)> {
    let apps = crate::mainwin::group_apps(audio::routing::list_apps().unwrap_or_default());
    let mut here: Vec<_> = apps.into_iter().filter(|a| crate::mainwin::channel_of(config, a).0 == channel).collect();
    here.sort_by(|a, b| b.active.cmp(&a.active).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    here.truncate(MAX_APPS);
    here.iter().map(|a| (crate::mainwin::app_icon(a), a.pids.clone())).collect()
}

/// The meters at 20 fps; once a second the apps and the device's volume too.
fn tick(app: &AppHandle) {
    let ticks = POPUP.with(|p| {
        p.borrow_mut().as_mut().map_or(0, |p| {
            p.ticks = p.ticks.wrapping_add(1);
            p.ticks
        })
    });
    if ticks.is_multiple_of(SLOW_EVERY) {
        refresh(app);
        // An app started or stopped playing: the list's height changed.
        slint::Timer::single_shot(Duration::from_millis(16), replace);
    }
    let state = app.state();
    let Some(meters) = state.engine.lock().as_ref().map(|e| e.meters()) else { return };
    let mic_running = state.engine.lock().as_ref().and_then(|e| e.shared.status.lock().get("Microphone").cloned()).as_deref() == Some("running");
    let mic_muted = state.config.lock().mic.muted;
    let kind = POPUP.with(|p| p.borrow().as_ref().map(|p| p.kind));
    let app_levels: std::collections::HashMap<u32, f32> = match kind {
        Some(Kind::Channel(_)) => audio::routing::app_levels().unwrap_or_default().into_iter().collect(),
        _ => Default::default(),
    };
    let now = Instant::now();
    POPUP.with(|p| {
        let mut p = p.borrow_mut();
        let Some(p) = p.as_mut() else { return };
        if let Some(row) = p.kind.row() {
            let pair = if row < CHANNEL_COUNT { meters.channels[row] } else { meters.master };
            let mut r = p.window.get_volume_row();
            let level = if r.muted { 0.0 } else { meter_fraction(pair[0].max(pair[1])) };
            let (hold, at) = &mut p.hold;
            if level >= *hold {
                *hold = level;
                *at = now;
            } else if now - *at > PEAK_HOLD {
                *hold = (*hold - 0.025).max(level);
            }
            if (r.level - level).abs() > 0.001 || (r.peak - *hold).abs() > 0.001 {
                r.level = level;
                r.peak = *hold;
                p.window.set_volume_row(r);
            }
        }
        if p.kind == Kind::Mic {
            p.window.set_mic_level(if mic_running && !mic_muted { meter_fraction(meters.mic.output_db) } else { 0.0 });
        }
        for (i, pids) in p.app_pids.iter().enumerate() {
            let Some(mut a) = p.apps.row_data(i) else { continue };
            let peak = pids.iter().filter_map(|pid| app_levels.get(pid)).fold(0f32, |m, v| m.max(*v));
            let target = if peak > 0.0 { meter_fraction(20.0 * peak.log10()) } else { 0.0 };
            // Instant rise, a smooth fall.
            let level = target.max(a.level - 0.04);
            if (a.level - level).abs() > 0.001 {
                a.level = level;
                p.apps.set_row_data(i, a);
            }
        }
    });
}

fn wire_callbacks(window: &PartWindow, app: &AppHandle) {
    let handle = *app;
    window.on_set_volume(move |volume| {
        let Some(row) = POPUP.with(|p| p.borrow().as_ref().and_then(|p| p.kind.row())) else { return };
        update_row(&handle, row, |s| s.volume = volume);
        POPUP.with(|p| {
            if let Some(p) = p.borrow().as_ref() {
                let mut r = p.window.get_volume_row();
                r.volume = volume;
                p.window.set_volume_row(r);
            }
        });
    });
    let handle = *app;
    window.on_toggle_mute(move || {
        let Some(row) = POPUP.with(|p| p.borrow().as_ref().and_then(|p| p.kind.row())) else { return };
        update_row(&handle, row, |s| s.muted = !s.muted);
        refresh(&handle);
    });
    let handle = *app;
    window.on_set_device_volume(move |volume| {
        if let Some((id, _)) = handle.state().device_volume() {
            if let Err(e) = audio::endpoint::set_volume(&id, volume) {
                crate::append_log(&format!("device volume: {e:#}"));
            }
        }
        refresh(&handle);
    });
    let handle = *app;
    window.on_toggle_device_mute(move || {
        if let Some((id, v)) = handle.state().device_volume() {
            if let Err(e) = audio::endpoint::set_muted(&id, !v.muted) {
                crate::append_log(&format!("device mute: {e:#}"));
            }
        }
        refresh(&handle);
    });
    let handle = *app;
    window.on_choose_output(move |id| {
        let output = (!id.is_empty()).then(|| id.to_string());
        // Reopening the output stream takes a moment: off this thread, like the tray flyout.
        std::thread::spawn(move || {
            let _com = audio::ComGuard::new();
            handle.state().set_output(output);
            crate::notify_config_changed(&handle, "popup");
            let _ = slint::invoke_from_event_loop(move || refresh(&handle));
        });
    });
    let handle = *app;
    window.on_toggle_mic_mute(move || {
        let state = handle.state();
        let mut mic = state.config.lock().mic.clone();
        mic.muted = !mic.muted;
        state.set_mic_settings(mic);
        crate::notify_config_changed(&handle, "popup");
        refresh(&handle);
    });
    let handle = *app;
    window.on_toggle_mic_listen(move || {
        let state = handle.state();
        let mut mic = state.config.lock().mic.clone();
        mic.monitor = !mic.monitor;
        state.set_mic_settings(mic);
        crate::notify_config_changed(&handle, "popup");
        refresh(&handle);
    });
    let handle = *app;
    window.on_open_main(move |view| {
        hide();
        crate::mainwin::open(&handle, Some(view.as_str()));
    });
    window.on_dismiss(hide);
}
