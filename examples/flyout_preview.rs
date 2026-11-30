//! Shows the tray flyout with sample data, for checking its look without the app around it:
//! `cargo run --example flyout_preview [light] [widget]` (`widget`: the taskbar widget's own,
//! showing Game, Media and Master and not the mic).
slint::include_modules!();

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let widget = args.iter().any(|a| a == "widget");
    let window = FlyoutWindow::new().unwrap();
    window.global::<Theme>().set_dark(!args.iter().any(|a| a == "light"));
    // Like the app: the scale of the screen it opens on (known once the window exists).
    let weak = window.as_weak();
    slint::Timer::single_shot(std::time::Duration::from_millis(1), move || {
        if let Some(w) = weak.upgrade() {
            w.global::<Px>().set_scale(w.window().scale_factor());
        }
    });
    let row = |id: i32, name: &str, volume: f32, muted: bool, level: f32, peak: f32| Row { id, name: name.into(), volume, muted, level, peak };
    let rows = vec![
        row(0, "Game", 0.2, false, 0.86, 0.9),
        row(1, "Chat", 1.0, false, 0.0, 0.0),
        row(2, "Media", 1.0, false, 0.95, 0.97),
        row(3, "Aux", 1.0, true, 0.0, 0.0),
        row(4, "Master", 1.0, false, 0.88, 0.93),
    ];
    let shown = [true, false, true, false, true];
    let rows: Vec<Row> = rows.into_iter().filter(|r| !widget || shown[r.id as usize]).collect();
    window.set_rows(std::rc::Rc::new(slint::VecModel::from(rows)).into());
    let device = |id: &str, label: &str, selected: bool| Device { id: id.into(), label: label.into(), title: label.into(), selected };
    window.set_devices(std::rc::Rc::new(slint::VecModel::from(vec![
        device("", "Automatic", true),
        device("a", "soundcore Select 4 Go", false),
        device("b", "Arctis Nova Pro Wireless", false),
    ])).into());
    let part = |key: &str, label: &str, on: bool, tint: i32| WidgetPart { key: key.into(), label: label.into(), on, tint };
    window.set_widget_parts(std::rc::Rc::new(slint::VecModel::from(vec![
        part("name", "Name", true, -1),
        part("game", "Game", true, 0),
        part("chat", "Chat", false, 1),
        part("media", "Media", true, 2),
        part("aux", "Aux", false, 3),
        part("master", "Master", true, 4),
        part("mic", "Mic", false, 5),
    ])).into());
    window.set_widget_mode(widget);
    window.set_mic_shown(!widget);
    window.set_device_shown(true);
    window.set_device_volume(0.5);
    window.set_device_name("soundcore Select 4 Go".into());
    window.set_output_label("Automatic".into());
    window.set_status_text("All running".into());
    window.set_mic_text("Off · not connected".into());
    window.run().unwrap();
}
