//! The taskbar strip itself: a layered child window of each of Explorer's taskbars
//! (`Shell_TrayWnd`, and `Shell_SecondaryTrayWnd` on other monitors), left of the notification
//! area, drawn here pixel by pixel (GDI only draws the text) and handed to Windows with
//! `UpdateLayeredWindow`. It shows what a [`Source`] reads and hands clicks, scrolling and its menu
//! back to it; nothing here knows about the rest of the app, so `examples/taskbar_preview.rs` can
//! show it with sample data.
//!
//! A child window of another process shares its input queue with that process's thread, so the
//! strips run on a thread of its own, and a `Source` must never wait for anything there. Where
//! the clock sits on a secondary taskbar (drawn by XAML, without a window of its own) is asked of
//! UI Automation on yet another thread, as those calls wait for Explorer.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::core::{w, PCSTR, PCWSTR, PWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject, DrawTextW, GetTextExtentPoint32W,
    GetTextFaceW, ScreenToClient, SelectObject, SetBkMode, SetTextColor, AC_SRC_ALPHA, AC_SRC_OVER, ANTIALIASED_QUALITY,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DIB_RGB_COLORS,
    DT_CENTER, DT_END_ELLIPSIS, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, FF_DONTCARE, FW_NORMAL, HBITMAP, HDC, HFONT,
    HGDIOBJ, OUT_TT_PRECIS, TRANSPARENT,
};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Accessibility::{CUIAutomation, IUIAutomation, TreeScope_Descendants};
use windows::Win32::UI::Controls::{
    InitCommonControlsEx, SetWindowTheme, ICC_BAR_CLASSES, INITCOMMONCONTROLSEX, TOOLTIPS_CLASSW, TTF_SUBCLASS,
    TTM_ADDTOOLW, TTM_NEWTOOLRECTW, TTM_POP, TTM_SETMAXTIPWIDTH, TTM_UPDATETIPTEXTW, TTS_ALWAYSTIP, TTS_NOPREFIX,
    TTTOOLINFOW,
    WM_MOUSELEAVE,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows::Win32::UI::WindowsAndMessaging::*;

/// The meters: Game, Chat, Media, Aux, Master, then the mic.
pub const BARS: usize = 6;

/// How often the meters are read while the strip is up (it only redraws when they change).
const FRAME_EVERY: Duration = Duration::from_millis(33);
/// How often it checks its place on the taskbars, the theme, the device and the tooltips.
const CHECK_EVERY: Duration = Duration::from_millis(1000);
/// How often UI Automation is asked where the secondary taskbars' clocks are.
const TRAY_EVERY: Duration = Duration::from_millis(2000);
/// Peak marks hold this long before they start falling, like the flyout's.
const PEAK_HOLD: Duration = Duration::from_millis(900);
const TIMER_FRAME: usize = 1;
const TIMER_CHECK: usize = 2;
/// The app's channel colours (ui/common.slint), for dark and light taskbars.
const DARK_COLORS: [u32; BARS] = [0xf0a23b, 0x4cc4a0, 0xea6a92, 0x949bff, 0xd9d5cc, 0x6cc0f2];
const LIGHT_COLORS: [u32; BARS] = [0xb86e0c, 0x13896d, 0xbd3a66, 0x5059cf, 0x3a404c, 0x1b7fb8];
const DARK_HOT: u32 = 0xec5b56;
const LIGHT_HOT: u32 = 0xcf423c;
/// Segoe Fluent Icons / MDL2 Assets: Headphone and Speakers.
const GLYPH_WORN: &str = "\u{E7F6}";
const GLYPH_SPEAKERS: &str = "\u{E7F5}";

/// What the strip shows, and where its clicks go. Called on the strip's thread, which shares its
/// input with Explorer's taskbar: every call must return right away (try-lock, never wait).
pub trait Source {
    /// Each meter's level (0..1, already on the meter's scale) and whether it's off (muted, or
    /// the mic not running). None to keep what's shown, when the data is busy.
    fn sample(&mut self) -> Option<([f32; BARS], [bool; BARS])>;
    /// Which parts to show, and on which taskbars. None to keep the current ones.
    fn shown(&mut self) -> Option<Shown>;
    /// The device playing. None to keep what's shown.
    fn device(&mut self) -> Option<Device>;
    /// The tooltip for a part. None to keep the current one.
    fn tip(&mut self, part: Part) -> Option<String>;
    /// A click, a scroll or a menu choice.
    fn act(&mut self, action: Action);
}

#[derive(Clone, Default, PartialEq, Debug)]
pub struct Device {
    /// Shown in the strip ("soundcore Select 4 Go").
    pub label: String,
    /// Headphones or a headset rather than speakers, for its icon.
    pub worn: bool,
}

/// What the strip shows besides the device's icon, which is always there, and where.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Shown {
    /// The device's name next to its icon.
    pub name: bool,
    /// Each meter.
    pub bars: [bool; BARS],
    pub taskbars: Taskbars,
}

impl Default for Shown {
    fn default() -> Self {
        Self { name: true, bars: [true; BARS], taskbars: Taskbars::All }
    }
}

/// Which taskbars get a strip.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Taskbars {
    All,
    /// The main monitor's (`Shell_TrayWnd`).
    Main,
    /// The other monitors' (`Shell_SecondaryTrayWnd`).
    Others,
}

/// A part of the strip, each with its own click, scroll and tooltip.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Part {
    /// The device's icon and name.
    Device,
    /// A meter: 0..3 the channels, 4 Master, 5 the mic.
    Bar(usize),
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Action {
    /// A left click; `at` is the top centre of the part on screen, to open a flyout above it.
    Click { part: Part, at: (f64, f64) },
    /// Wheel steps over a part: positive away from the user (up).
    Scroll { part: Part, steps: i32 },
    /// A choice from the right-click menu; `at` is the strip's top centre on screen.
    Menu { choice: MenuChoice, at: (f64, f64) },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MenuChoice {
    /// The tray icon's flyout, with everything.
    QuickControls,
    /// What the widget shows and where (Settings).
    WidgetSettings,
    OpenApp,
    Hide,
}

/// Wanted on: set by `start`, cleared by `stop`.
static WANTED: AtomicBool = AtomicBool::new(false);
/// The strips' thread is running (or starting).
static SPAWNED: AtomicBool = AtomicBool::new(false);
/// Its thread id once its message queue exists, else 0.
static THREAD_ID: AtomicU32 = AtomicU32::new(0);
/// Left edge of each secondary taskbar's notification area (its clock), by taskbar window, from
/// UI Automation. Only try-locked on the strips' thread.
static TRAY_EDGES: Mutex<Vec<(isize, i32)>> = Mutex::new(Vec::new());

thread_local! {
    /// Everything the strips' thread knows; only touched on that thread, and only try-borrowed
    /// in window procedures, as Windows calls them again from inside the calls they make.
    static WIDGET: RefCell<Option<Widget>> = const { RefCell::new(None) };
}

/// Puts the strips on the taskbars, on a thread of their own, with a source `make` creates there.
/// They follow Explorer restarts and monitors coming and going by themselves. Any thread.
pub fn start(make: Arc<dyn Fn() -> Box<dyn Source> + Send + Sync>) {
    WANTED.store(true, Ordering::SeqCst);
    if SPAWNED.swap(true, Ordering::SeqCst) {
        return;
    }
    let spawned = std::thread::Builder::new().name("Taskbar widget".into()).spawn(move || {
        unsafe {
            // Creates this thread's message queue, so `stop` can post to it from now on.
            let mut msg = MSG::default();
            let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
            THREAD_ID.store(GetCurrentThreadId(), Ordering::SeqCst);
        }
        if WANTED.load(Ordering::SeqCst) {
            run_strips(make());
        }
        THREAD_ID.store(0, Ordering::SeqCst);
        SPAWNED.store(false, Ordering::SeqCst);
        // Turned back on while this thread was ending.
        if WANTED.load(Ordering::SeqCst) {
            start(make);
        }
    });
    if let Err(e) = spawned {
        SPAWNED.store(false, Ordering::SeqCst);
        eprintln!("taskbar widget: {e}");
    }
}

/// Takes the strips off the taskbars. Any thread.
pub fn stop() {
    WANTED.store(false, Ordering::SeqCst);
    let id = THREAD_ID.load(Ordering::SeqCst);
    if id != 0 {
        unsafe {
            let _ = PostThreadMessageW(id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
    }
}

/// Runs the strips on this thread until `stop`, instead of on one of their own (for the preview).
#[allow(dead_code)]
pub fn run(source: Box<dyn Source>) {
    unsafe {
        let mut msg = MSG::default();
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
        THREAD_ID.store(GetCurrentThreadId(), Ordering::SeqCst);
    }
    WANTED.store(true, Ordering::SeqCst);
    run_strips(source);
    THREAD_ID.store(0, Ordering::SeqCst);
}

/// The strips' thread: a hidden window for timers and Explorer's "TaskbarCreated" broadcast, and
/// a strip on every taskbar there's room on, until `stop`.
fn run_strips(source: Box<dyn Source>) {
    let finder = std::thread::Builder::new().name("Taskbar clocks".into()).spawn(find_tray_edges);
    unsafe {
        let controls = INITCOMMONCONTROLSEX { dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32, dwICC: ICC_BAR_CLASSES };
        let _ = InitCommonControlsEx(&controls);
        allow_dark_menus();
        let instance: HINSTANCE = GetModuleHandleW(None).map(|m| m.into()).unwrap_or_default();
        let cursor = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
        let classes: [(PCWSTR, WNDPROC); 2] =
            [(w!("SmowaudioTaskbarHost"), Some(host_proc)), (w!("SmowaudioTaskbarWidget"), Some(strip_proc))];
        for (name, proc) in classes {
            let class = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: proc,
                hInstance: instance,
                hCursor: cursor,
                lpszClassName: name,
                ..Default::default()
            };
            RegisterClassExW(&class);
        }
        let host = match CreateWindowExW(
            WS_EX_TOOLWINDOW,
            w!("SmowaudioTaskbarHost"),
            w!("Smowaudio taskbar widget"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance),
            None,
        ) {
            Ok(host) => host,
            Err(e) => {
                eprintln!("taskbar widget: {e}");
                return;
            }
        };
        SetTimer(Some(host), TIMER_FRAME, FRAME_EVERY.as_millis() as u32, None);
        SetTimer(Some(host), TIMER_CHECK, CHECK_EVERY.as_millis() as u32, None);
        WIDGET.with(|w| *w.borrow_mut() = Some(Widget::new(source, host, instance)));
        with_widget(|w| w.check());

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let widget = WIDGET.with(|w| w.borrow_mut().take());
        if let Some(mut widget) = widget {
            widget.detach_all();
        }
        let _ = DestroyWindow(host);
    }
    // It notices WANTED going off within one round.
    if let Ok(finder) = finder {
        let _ = finder.join();
    }
}

/// While the strips are wanted: where each secondary taskbar's notification area starts, which
/// on Windows 11 is only known to UI Automation (it's the clock, unless tray icons show there).
fn find_tray_edges() {
    unsafe {
        let com = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let automation: Option<IUIAutomation> = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok();
        if let Some(automation) = automation {
            let mut last = Instant::now() - TRAY_EVERY;
            while WANTED.load(Ordering::SeqCst) {
                if last.elapsed() >= TRAY_EVERY {
                    last = Instant::now();
                    let edges: Vec<(isize, i32)> = secondary_taskbars()
                        .into_iter()
                        .filter_map(|bar| tray_edge(&automation, bar).map(|edge| (bar.0 as isize, edge)))
                        .collect();
                    if let Ok(mut shared) = TRAY_EDGES.lock() {
                        *shared = edges;
                    }
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        if com {
            CoUninitialize();
        }
    }
}

/// The left edge of the tray buttons (the clock and any icons) UI Automation finds in a taskbar.
fn tray_edge(automation: &IUIAutomation, taskbar: HWND) -> Option<i32> {
    unsafe {
        let root = automation.ElementFromHandle(taskbar).ok()?;
        let all = root.FindAll(TreeScope_Descendants, &automation.CreateTrueCondition().ok()?).ok()?;
        let mut edge: Option<i32> = None;
        for i in 0..all.Length().ok()? {
            let Ok(element) = all.GetElement(i) else { continue };
            let id = element.CurrentAutomationId().map(|id| id.to_string()).unwrap_or_default();
            if id == "SystemTrayIcon" || id == "NotifyItemIcon" {
                if let Ok(rect) = element.CurrentBoundingRectangle() {
                    if rect.right > rect.left {
                        edge = Some(edge.map_or(rect.left, |e| e.min(rect.left)));
                    }
                }
            }
        }
        edge
    }
}

fn secondary_taskbars() -> Vec<HWND> {
    let mut bars = Vec::new();
    let mut after: Option<HWND> = None;
    while let Ok(bar) = unsafe { FindWindowExW(None, after, w!("Shell_SecondaryTrayWnd"), PCWSTR::null()) } {
        if bar.is_invalid() {
            break;
        }
        bars.push(bar);
        after = Some(bar);
    }
    bars
}

/// Runs `f` on the widget unless a call further up the stack is already using it.
fn with_widget<T>(f: impl FnOnce(&mut Widget) -> T) -> Option<T> {
    WIDGET.with(|w| w.try_borrow_mut().ok().and_then(|mut w| w.as_mut().map(f)))
}

/// Lets Windows draw this process's menus dark when the system is dark (uxtheme's unnamed
/// SetPreferredAppMode and FlushMenuThemes, ordinals 135 and 136). Skipped if they're missing.
fn allow_dark_menus() {
    unsafe {
        let Ok(uxtheme) = LoadLibraryW(w!("uxtheme.dll")) else { return };
        if let Some(set_mode) = GetProcAddress(uxtheme, PCSTR(135 as *const u8)) {
            let set_mode: unsafe extern "system" fn(i32) -> i32 = std::mem::transmute(set_mode);
            set_mode(1); // AllowDark: follow the system
        }
        if let Some(flush) = GetProcAddress(uxtheme, PCSTR(136 as *const u8)) {
            let flush: unsafe extern "system" fn() = std::mem::transmute(flush);
            flush();
        }
    }
}

/// Whether the taskbar is light: it follows "Choose your default Windows mode", not the apps'.
fn taskbar_light() -> bool {
    winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
        .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
        .and_then(|key| key.get_value::<u32, _>("SystemUsesLightTheme"))
        .is_ok_and(|v| v != 0)
}

/// What's drawn; a strip is only redrawn when this changes.
#[derive(Clone, PartialEq, Default)]
struct Frame {
    levels: [u8; BARS],
    peaks: [u8; BARS],
    off: [bool; BARS],
    hover: Option<Part>,
    pressed: Option<Part>,
    light: bool,
    device: Device,
    layout: Layout,
}

/// Where things are in the strip, in physical pixels.
#[derive(Clone, Copy, PartialEq, Default, Debug)]
struct Layout {
    width: i32,
    height: i32,
    /// Left and right edge of each part.
    device: (i32, i32),
    meters: (i32, i32),
    /// The device name's width; 0 when it's hidden or there's only room for the icon.
    name: i32,
    /// The meters shown.
    bars: [bool; BARS],
    /// Each shown meter's left edge.
    bar_x: [i32; BARS],
    scale: f32,
}

impl Layout {
    fn px(scale: f32, v: f32) -> i32 {
        (v * scale).round() as i32
    }

    fn new(scale: f32, height: i32, name: i32, bars: [bool; BARS]) -> Self {
        let px = |v: f32| Self::px(scale, v);
        let device_w = px(8.0) + px(16.0) + if name > 0 { px(7.0) + name } else { 0 } + px(8.0);
        let count = bars.iter().filter(|b| **b).count() as i32;
        let (bar, gap) = (bar_width(scale), bar_gap(scale));
        let between = if count == 0 { 0 } else { px(2.0) };
        let mut bar_x = [0; BARS];
        let mut x = device_w + between + bar_pad(scale);
        for (i, shown) in bars.iter().enumerate() {
            if !shown {
                continue;
            }
            if i == BARS - 1 && mic_apart(&bars) {
                x += mic_gap(scale);
            }
            bar_x[i] = x;
            x += bar + gap;
        }
        let meters_w = if count == 0 { 0 } else { x - gap + bar_pad(scale) - (device_w + between) };
        Self {
            width: device_w + between + meters_w,
            height,
            device: (0, device_w),
            meters: (device_w + between, device_w + between + meters_w),
            name,
            bars,
            bar_x,
            scale,
        }
    }

    /// Centre of a shown meter.
    fn bar_centre(&self, i: usize) -> i32 {
        self.bar_x[i] + bar_width(self.scale) / 2
    }

    /// The part at `x`: the device, or the meter nearest to it.
    fn part_at(&self, x: i32) -> Option<Part> {
        if x >= self.device.0 && x < self.device.1 {
            Some(Part::Device)
        } else if x >= self.meters.0 && x < self.meters.1 {
            (0..BARS).filter(|i| self.bars[*i]).min_by_key(|i| (self.bar_centre(*i) - x).abs()).map(Part::Bar)
        } else {
            None
        }
    }

    /// Left and right edge of a part: a meter reaches halfway to its neighbours.
    fn part_span(&self, part: Part) -> (i32, i32) {
        match part {
            Part::Device => self.device,
            Part::Bar(i) => {
                let shown: Vec<usize> = (0..BARS).filter(|b| self.bars[*b]).collect();
                let Some(at) = shown.iter().position(|b| *b == i) else { return (0, 0) };
                let left = if at == 0 { self.meters.0 } else { (self.bar_centre(shown[at - 1]) + self.bar_centre(i) + 1) / 2 };
                let right = shown.get(at + 1).map_or(self.meters.1, |next| (self.bar_centre(i) + self.bar_centre(*next) + 1) / 2);
                (left, right)
            }
        }
    }
}

fn bar_width(scale: f32) -> i32 {
    Layout::px(scale, 5.0).max(3)
}

/// Wide enough for each meter to be a target of its own.
fn bar_gap(scale: f32) -> i32 {
    Layout::px(scale, 7.0).max(4)
}

/// Room between the meters and their part's edges.
fn bar_pad(scale: f32) -> i32 {
    Layout::px(scale, 7.0)
}

/// The mic's meter stands a little apart from the channels', when there are both.
fn mic_apart(bars: &[bool; BARS]) -> bool {
    bars[BARS - 1] && bars[..BARS - 1].iter().any(|b| *b)
}

fn mic_gap(scale: f32) -> i32 {
    Layout::px(scale, 3.0)
}

/// The strip on one taskbar.
struct Strip {
    hwnd: HWND,
    taskbar: HWND,
    tip: HWND,
    dpi: u32,
    layout: Layout,
    /// Position in the taskbar's client area.
    at: (i32, i32),
    painter: Painter,
    /// The tooltip's text, to only send changes.
    tip_text: String,
    drawn: Option<Frame>,
}

impl Strip {
    fn destroy(self) {
        unsafe {
            if !self.tip.is_invalid() {
                let _ = DestroyWindow(self.tip);
            }
            let _ = DestroyWindow(self.hwnd);
        }
    }

    /// The top centre on screen of a part (or of the whole strip), where its flyout opens above.
    fn anchor(&self, part: Option<Part>) -> Option<(f64, f64)> {
        let mut rect = RECT::default();
        unsafe { GetWindowRect(self.hwnd, &mut rect) }.ok()?;
        let x = match part {
            Some(part) => {
                let (left, right) = self.layout.part_span(part);
                rect.left as f64 + (left + right) as f64 / 2.0
            }
            None => (rect.left + rect.right) as f64 / 2.0,
        };
        Some((x, rect.top as f64))
    }

    /// Shows `text` in the strip's tooltip.
    fn set_tip(&mut self, text: &str) {
        if self.tip.is_invalid() || self.tip_text == text {
            return;
        }
        let mut wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let mut info = tool_info(self.hwnd, self.layout.width, self.layout.height);
        info.lpszText = PWSTR(wide.as_mut_ptr());
        unsafe {
            SendMessageW(self.tip, TTM_NEWTOOLRECTW, None, Some(LPARAM(&info as *const _ as isize)));
            SendMessageW(self.tip, TTM_UPDATETIPTEXTW, None, Some(LPARAM(&info as *const _ as isize)));
        }
        self.tip_text = text.to_string();
    }
}

struct Widget {
    source: Box<dyn Source>,
    host: HWND,
    instance: HINSTANCE,
    taskbar_created: u32,
    strips: Vec<Strip>,
    device: Device,
    shown: Shown,
    light: bool,
    levels: [f32; BARS],
    off: [bool; BARS],
    holds: [(f32, Instant); BARS],
    /// The strip the mouse is over, and the part.
    hover: Option<(HWND, Part)>,
    pressed: Option<(HWND, Part)>,
    /// The strip whose mouse leaving is being tracked.
    tracking: Option<HWND>,
    /// Scroll wheel movement not yet turned into a step.
    wheel: i32,
    /// Logged once, not every second.
    warned: bool,
}

impl Widget {
    fn new(source: Box<dyn Source>, host: HWND, instance: HINSTANCE) -> Self {
        Self {
            source,
            host,
            instance,
            taskbar_created: unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) },
            strips: Vec::new(),
            device: Device::default(),
            shown: Shown::default(),
            light: taskbar_light(),
            levels: [0.0; BARS],
            off: [false; BARS],
            holds: [(0.0, Instant::now()); BARS],
            hover: None,
            pressed: None,
            tracking: None,
            wheel: 0,
            warned: false,
        }
    }

    /// Once a second: the device, the theme and each strip's place, which moves with the
    /// notification area, the taskbar's size and scaling, monitors and Explorer restarts.
    fn check(&mut self) {
        if !WANTED.load(Ordering::SeqCst) {
            unsafe { PostQuitMessage(0) };
            return;
        }
        self.light = taskbar_light();
        if let Some(device) = self.source.device() {
            self.device = device;
        }
        if let Some(shown) = self.source.shown() {
            self.shown = shown;
        }

        // Every taskbar, and where its notification area starts. The finder only holds the lock
        // to swap in its results, so waiting for it is instant.
        // Only the monitors chosen in Settings.
        let mut bars: Vec<(HWND, Tray)> = Vec::new();
        if self.shown.taskbars != Taskbars::Others {
            if let Ok(primary) = unsafe { FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null()) } {
                if !primary.is_invalid() {
                    bars.push((primary, Tray::Window));
                }
            }
        }
        if self.shown.taskbars != Taskbars::Main {
            let edges = TRAY_EDGES.lock().map(|e| e.clone()).unwrap_or_default();
            for bar in secondary_taskbars() {
                let edge = edges.iter().find(|(h, _)| *h == bar.0 as isize).map(|(_, e)| *e);
                bars.push((bar, edge.map_or(Tray::Unknown, Tray::At)));
            }
        }

        // Strips whose taskbar is gone (Explorer restarted, a monitor was unplugged).
        let (keep, gone): (Vec<Strip>, Vec<Strip>) = std::mem::take(&mut self.strips).into_iter().partition(|s| unsafe {
            IsWindow(Some(s.hwnd)).as_bool() && IsWindow(Some(s.taskbar)).as_bool() && bars.iter().any(|(b, _)| *b == s.taskbar)
        });
        self.strips = keep;
        gone.into_iter().for_each(Strip::destroy);

        let measure = |dpi: u32, label: &str| Painter::new(dpi).measure(label);
        let own: Vec<HWND> = self.strips.iter().map(|s| s.hwnd).collect();
        for (taskbar, tray) in bars {
            let existing = self.strips.iter().position(|s| s.taskbar == taskbar);
            let slot = match tray {
                Tray::Window => find_slot(taskbar, &own, None, &self.device.label, &self.shown, measure),
                Tray::At(left) => find_slot(taskbar, &own, Some(left), &self.device.label, &self.shown, measure),
                // A secondary taskbar whose clock UI Automation hasn't found (yet).
                Tray::Unknown => None,
            };
            let Some(slot) = slot else {
                if let Some(i) = existing {
                    self.strips.remove(i).destroy();
                }
                continue;
            };
            let Some(i) = existing else {
                match self.attach(taskbar, &slot) {
                    Ok(strip) => {
                        self.warned = false;
                        self.strips.push(strip);
                    }
                    Err(e) if !self.warned => {
                        self.warned = true;
                        eprintln!("taskbar widget: {e}");
                    }
                    Err(_) => {}
                }
                continue;
            };
            let strip = &mut self.strips[i];
            if strip.dpi != slot.dpi {
                strip.dpi = slot.dpi;
                strip.painter = Painter::new(slot.dpi);
            }
            if strip.layout != slot.layout || strip.at != slot.at {
                strip.layout = slot.layout;
                strip.at = slot.at;
                unsafe {
                    let _ = SetWindowPos(
                        strip.hwnd,
                        Some(HWND_TOP),
                        slot.at.0,
                        slot.at.1,
                        slot.layout.width,
                        slot.layout.height,
                        SWP_NOACTIVATE | SWP_SHOWWINDOW,
                    );
                }
                strip.tip_text.clear();
            } else if unsafe { GetWindow(strip.hwnd, GW_HWNDPREV) }.is_ok_and(|w| !w.is_invalid()) {
                // Explorer put one of its own windows over it (the Windows 11 taskbar's content).
                unsafe {
                    let _ = SetWindowPos(strip.hwnd, Some(HWND_TOP), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                }
            }
        }
        self.update_tips();
        self.frame();
    }

    fn attach(&mut self, taskbar: HWND, slot: &Slot) -> windows::core::Result<Strip> {
        unsafe {
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_NOACTIVATE,
                w!("SmowaudioTaskbarWidget"),
                w!("Smowaudio"),
                WS_CHILD | WS_CLIPSIBLINGS,
                slot.at.0,
                slot.at.1,
                slot.layout.width,
                slot.layout.height,
                Some(taskbar),
                None,
                Some(self.instance),
                None,
            )?;
            let tip = CreateWindowExW(
                WS_EX_TOPMOST,
                TOOLTIPS_CLASSW,
                PCWSTR::null(),
                WS_POPUP | WINDOW_STYLE(TTS_ALWAYSTIP | TTS_NOPREFIX),
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                Some(hwnd),
                None,
                Some(self.instance),
                None,
            )
            .unwrap_or_default();
            if !tip.is_invalid() {
                SendMessageW(tip, TTM_SETMAXTIPWIDTH, None, Some(LPARAM(Layout::px(slot.layout.scale, 400.0) as isize)));
                if !self.light {
                    let _ = SetWindowTheme(tip, w!("DarkMode_Explorer"), PCWSTR::null());
                }
                // One tool over the whole strip; its text follows the part under the mouse.
                let mut empty = [0u16];
                let mut info = tool_info(hwnd, slot.layout.width, slot.layout.height);
                info.lpszText = PWSTR(empty.as_mut_ptr());
                SendMessageW(tip, TTM_ADDTOOLW, None, Some(LPARAM(&info as *const _ as isize)));
            }
            let mut strip = Strip {
                hwnd,
                taskbar,
                tip,
                dpi: slot.dpi,
                layout: slot.layout,
                at: slot.at,
                painter: Painter::new(slot.dpi),
                tip_text: String::new(),
                drawn: None,
            };
            // Drawn before it appears, so it never shows empty.
            let frame = self.frame_for(&strip);
            strip.painter.paint(hwnd, &frame);
            strip.drawn = Some(frame);
            let _ = SetWindowPos(hwnd, Some(HWND_TOP), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
            Ok(strip)
        }
    }

    fn detach_all(&mut self) {
        std::mem::take(&mut self.strips).into_iter().for_each(Strip::destroy);
        self.hover = None;
        self.pressed = None;
        self.tracking = None;
    }

    fn strip(&self, hwnd: HWND) -> Option<&Strip> {
        self.strips.iter().find(|s| s.hwnd == hwnd)
    }

    fn part_at(&self, hwnd: HWND, x: i32) -> Option<Part> {
        self.strip(hwnd).and_then(|s| s.layout.part_at(x))
    }

    /// What a strip shows right now.
    fn frame_for(&self, strip: &Strip) -> Frame {
        let peaks = self.holds.map(|(hold, _)| hold);
        let mine = |state: Option<(HWND, Part)>| state.filter(|(h, _)| *h == strip.hwnd).map(|(_, p)| p);
        Frame {
            levels: self.levels.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8),
            peaks: peaks.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8),
            off: self.off,
            hover: mine(self.hover),
            pressed: mine(self.pressed),
            light: self.light,
            device: self.device.clone(),
            layout: strip.layout,
        }
    }

    /// Reads the meters and redraws the strips where anything visible changed.
    fn frame(&mut self) {
        if self.strips.is_empty() {
            return;
        }
        // A part shown or hidden (from the flyout or Settings): lay the strips out again now.
        if self.source.shown().is_some_and(|shown| shown != self.shown) {
            self.check();
            return;
        }
        if let Some((levels, off)) = self.source.sample() {
            self.levels = levels;
            self.off = off;
        }
        let now = Instant::now();
        for i in 0..BARS {
            let level = if self.off[i] { 0.0 } else { self.levels[i].clamp(0.0, 1.0) };
            let (hold, at) = &mut self.holds[i];
            if level >= *hold {
                *hold = level;
                *at = now;
            } else if now - *at > PEAK_HOLD {
                *hold = (*hold - 0.017).max(level);
            }
        }
        let frames: Vec<Frame> = self.strips.iter().map(|s| self.frame_for(s)).collect();
        for (strip, frame) in self.strips.iter_mut().zip(frames) {
            if strip.drawn.as_ref() != Some(&frame) {
                strip.painter.paint(strip.hwnd, &frame);
                strip.drawn = Some(frame);
            }
        }
    }

    /// The tooltip of the part under the mouse, kept up to date (volumes change while it shows).
    fn update_tips(&mut self) {
        let Some((hwnd, part)) = self.hover else { return };
        let Some(text) = self.source.tip(part) else { return };
        if let Some(strip) = self.strips.iter_mut().find(|s| s.hwnd == hwnd) {
            strip.set_tip(&text);
        }
    }
}

/// The tooltip tool covering a strip.
fn tool_info(hwnd: HWND, width: i32, height: i32) -> TTTOOLINFOW {
    let rect = RECT { left: 0, top: 0, right: width, bottom: height };
    TTTOOLINFOW {
        cbSize: std::mem::size_of::<TTTOOLINFOW>() as u32,
        uFlags: TTF_SUBCLASS,
        hwnd,
        uId: 1,
        rect,
        ..Default::default()
    }
}

/// Where a taskbar's notification area starts.
#[derive(Clone, Copy)]
enum Tray {
    /// The primary taskbar's TrayNotifyWnd says.
    Window,
    /// At this x on screen, from UI Automation.
    At(i32),
    /// Not found (yet).
    Unknown,
}

/// Where the strip goes on a taskbar.
struct Slot {
    dpi: u32,
    layout: Layout,
    /// Top-left in the taskbar's client area.
    at: (i32, i32),
}

/// Left of the notification area (`tray_left` on screen, else the primary taskbar's
/// TrayNotifyWnd) and of any other app's strip next to it (BatteryHub's, for one), with only the
/// icon when the name doesn't fit before the taskbar's buttons. None on a vertical taskbar, or
/// when even the icon doesn't fit.
fn find_slot(
    taskbar: HWND,
    own: &[HWND],
    tray_left: Option<i32>,
    label: &str,
    shown: &Shown,
    measure: impl Fn(u32, &str) -> i32,
) -> Option<Slot> {
    unsafe {
        let mut bar = RECT::default();
        GetWindowRect(taskbar, &mut bar).ok()?;
        let height = bar.bottom - bar.top;
        if bar.right - bar.left <= height || height <= 0 {
            return None;
        }
        let dpi = match GetDpiForWindow(taskbar) {
            0 => 96,
            d => d,
        };
        let scale = dpi as f32 / 96.0;
        let gap = Layout::px(scale, 6.0);
        let rect_of = |class: PCWSTR| -> Option<RECT> {
            let hwnd = FindWindowExW(Some(taskbar), None, class, PCWSTR::null()).ok()?;
            let mut rect = RECT::default();
            (IsWindowVisible(hwnd).as_bool() && GetWindowRect(hwnd, &mut rect).is_ok()).then_some(rect)
        };
        let mut right = match tray_left {
            Some(left) => left,
            None => rect_of(w!("TrayNotifyWnd")).map_or(bar.right - Layout::px(scale, 160.0), |r| r.left),
        };
        if right <= bar.left || right > bar.right {
            return None;
        }

        // Other apps' windows on the taskbar: step left past each one at our right edge.
        let mut explorer = 0u32;
        GetWindowThreadProcessId(taskbar, Some(&mut explorer));
        let mut others = Vec::new();
        let mut child = GetWindow(taskbar, GW_CHILD).ok();
        while let Some(hwnd) = child.filter(|h| !h.is_invalid()) {
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            let mut rect = RECT::default();
            if !own.contains(&hwnd) && pid != explorer && IsWindowVisible(hwnd).as_bool() && GetWindowRect(hwnd, &mut rect).is_ok() {
                others.push(rect);
            }
            child = GetWindow(hwnd, GW_HWNDNEXT).ok();
        }
        while let Some(r) = others.iter().find(|r| r.right > r.left && r.left < right && r.right > right - gap * 2) {
            right = r.left;
        }
        right -= gap;
        // The taskbar's own buttons (the task list: ReBarWindow32 on the primary taskbar, WorkerW
        // on the others), which a left-aligned taskbar fills from the left.
        let buttons = [w!("ReBarWindow32"), w!("WorkerW")].into_iter().filter_map(rect_of).map(|r| r.right).max().unwrap_or(bar.left) + gap;

        let name = if shown.name { measure(dpi, label).min(Layout::px(scale, 140.0)) } else { 0 };
        let mut layout = Layout::new(scale, height, name, shown.bars);
        if right - layout.width < buttons {
            layout = Layout::new(scale, height, 0, shown.bars);
        }
        if right - layout.width < buttons {
            return None;
        }
        let mut origin = POINT { x: right - layout.width, y: bar.top };
        let _ = ScreenToClient(taskbar, &mut origin);
        Some(Slot { dpi, layout, at: (origin.x, origin.y) })
    }
}

/// Draws a strip: shapes straight into premultiplied pixels, text with GDI into a mask that
/// then tints them.
struct Painter {
    dc: HDC,
    text: HFONT,
    icon: HFONT,
    /// The DIB selected into `dc`, its pixels and size.
    bitmap: Option<(HBITMAP, *mut u32, i32, i32)>,
    original: HGDIOBJ,
    /// The text mask for the last device and layout.
    mask: Option<(Device, Layout, Vec<u8>)>,
}

impl Painter {
    fn new(dpi: u32) -> Self {
        let scale = dpi as f32 / 96.0;
        unsafe {
            let dc = CreateCompatibleDC(None);
            let text = font(dc, Layout::px(scale, 12.0), &["Segoe UI Variable Text", "Segoe UI"]);
            let icon = font(dc, Layout::px(scale, 15.0), &["Segoe Fluent Icons", "Segoe MDL2 Assets"]);
            let original = SelectObject(dc, text.into());
            SetBkMode(dc, TRANSPARENT);
            SetTextColor(dc, COLORREF(0x00ff_ffff));
            Self { dc, text, icon, bitmap: None, original, mask: None }
        }
    }

    /// The label's width in pixels.
    fn measure(&self, label: &str) -> i32 {
        let wide: Vec<u16> = label.encode_utf16().collect();
        let mut size = SIZE::default();
        unsafe {
            SelectObject(self.dc, self.text.into());
            let _ = GetTextExtentPoint32W(self.dc, &wide, &mut size);
        }
        size.cx
    }

    fn ensure_bitmap(&mut self, width: i32, height: i32) -> Option<(*mut u32, usize)> {
        if let Some((_, bits, w, h)) = self.bitmap {
            if w == width && h == height {
                return Some((bits, (w * h) as usize));
            }
        }
        unsafe {
            if let Some((old, ..)) = self.bitmap.take() {
                SelectObject(self.dc, self.original);
                let _ = DeleteObject(old.into());
            }
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    biHeight: -height, // top-down
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let bitmap = CreateDIBSection(Some(self.dc), &info, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
            SelectObject(self.dc, bitmap.into());
            self.bitmap = Some((bitmap, bits as *mut u32, width, height));
            Some((bits as *mut u32, (width * height) as usize))
        }
    }

    /// The icon and device name as coverage (0..255) per pixel, drawn white on black by GDI.
    fn text_mask(&mut self, layout: &Layout, device: &Device) -> Vec<u8> {
        if let Some((d, l, mask)) = &self.mask {
            if d == device && l == layout {
                return mask.clone();
            }
        }
        let Some((bits, len)) = self.ensure_bitmap(layout.width, layout.height) else { return Vec::new() };
        let px = |v: f32| Layout::px(layout.scale, v);
        unsafe {
            std::ptr::write_bytes(bits, 0, len);
            let left = layout.device.0 + px(8.0);
            let mut icon_rect = RECT { left, top: 0, right: left + px(16.0), bottom: layout.height };
            let mut glyph: Vec<u16> = (if device.worn { GLYPH_WORN } else { GLYPH_SPEAKERS }).encode_utf16().collect();
            SelectObject(self.dc, self.icon.into());
            DrawTextW(self.dc, &mut glyph, &mut icon_rect, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
            if layout.name > 0 {
                let left = icon_rect.right + px(7.0);
                let mut name_rect = RECT { left, top: 0, right: left + layout.name, bottom: layout.height };
                let mut label: Vec<u16> = device.label.encode_utf16().collect();
                SelectObject(self.dc, self.text.into());
                DrawTextW(self.dc, &mut label, &mut name_rect, DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS);
            }
            let pixels = std::slice::from_raw_parts(bits, len);
            let mask: Vec<u8> = pixels.iter().map(|p| ((p >> 8) & 0xff) as u8).collect();
            self.mask = Some((device.clone(), *layout, mask.clone()));
            mask
        }
    }

    fn paint(&mut self, hwnd: HWND, frame: &Frame) {
        let layout = &frame.layout;
        let mask = self.text_mask(layout, &frame.device);
        let canvas = draw(frame, &mask);
        // Into the DIB and onto the taskbar.
        let Some((bits, len)) = self.ensure_bitmap(layout.width, layout.height) else { return };
        unsafe {
            std::ptr::copy_nonoverlapping(canvas.pixels.as_ptr(), bits, len.min(canvas.pixels.len()));
            let size = SIZE { cx: layout.width, cy: layout.height };
            let source = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
            let _ = UpdateLayeredWindow(
                hwnd,
                None,
                None,
                Some(&size as *const _),
                Some(self.dc),
                Some(&source as *const _),
                COLORREF(0),
                Some(&blend as *const _),
                ULW_ALPHA,
            );
        }
    }
}

impl Drop for Painter {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.original);
            if let Some((bitmap, ..)) = self.bitmap.take() {
                let _ = DeleteObject(bitmap.into());
            }
            let _ = DeleteObject(self.text.into());
            let _ = DeleteObject(self.icon.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

/// A strip's pixels: hover, the text mask tinted, and the meters.
fn draw(frame: &Frame, mask: &[u8]) -> Canvas {
    let layout = &frame.layout;
    let mut canvas = Canvas::new(layout.width, layout.height);
    let ink = if frame.light { 0x000000 } else { 0xffffff };
    let colors = if frame.light { LIGHT_COLORS } else { DARK_COLORS };
    let hot = if frame.light { LIGHT_HOT } else { DARK_HOT };
    let px = |v: f32| v * layout.scale;
    let height = layout.height as f32;

    // Hover and press on the part under the mouse, like the taskbar's own buttons.
    let inset = if height >= px(40.0) { px(4.0) } else { px(2.0) };
    if let Some(part) = frame.pressed.or(frame.hover) {
        let alpha = if frame.pressed.is_some() {
            0.05
        } else if frame.light {
            0.06
        } else {
            0.09
        };
        let (left, right) = layout.part_span(part);
        canvas.round_rect(left as f32, inset, (right - left) as f32, height - 2.0 * inset, px(4.0), ink, alpha);
    }

    canvas.tint(mask, ink, 0.92);

    let bar = bar_width(layout.scale) as f32;
    let bar_h = (height - 2.0 * inset - px(10.0)).clamp(px(8.0), px(22.0)).round();
    let bottom = ((height + bar_h) / 2.0).round();
    let radius = bar / 2.0;
    for (i, &color) in colors.iter().enumerate() {
        if !layout.bars[i] {
            continue;
        }
        let x = layout.bar_x[i] as f32;
        if frame.off[i] {
            canvas.round_rect(x, bottom - bar_h, bar, bar_h, radius, hot, 0.5);
        } else {
            let level = frame.levels[i] as f32 / 255.0;
            let peak = frame.peaks[i] as f32 / 255.0;
            canvas.round_rect(x, bottom - bar_h, bar, bar_h, radius, ink, if frame.light { 0.12 } else { 0.16 });
            let fill = level * bar_h;
            if fill >= 0.5 {
                canvas.round_rect(x, bottom - fill, bar, fill, radius.min(fill / 2.0), color, 1.0);
            }
            if peak > level + 0.02 {
                let line = px(1.5).max(1.0);
                let y = (bottom - peak * bar_h).min(bottom - line);
                canvas.round_rect(x, y, bar, line, 0.0, color, 0.9);
            }
        }
    }
    canvas
}

/// The first of `faces` that's installed, `height` pixels tall (em size).
fn font(dc: HDC, height: i32, faces: &[&str]) -> HFONT {
    let make = |face: &str| unsafe {
        let wide: Vec<u16> = face.encode_utf16().chain(std::iter::once(0)).collect();
        CreateFontW(
            -height,
            0,
            0,
            0,
            FW_NORMAL.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_TT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            ANTIALIASED_QUALITY,
            FF_DONTCARE.0 as u32,
            PCWSTR(wide.as_ptr()),
        )
    };
    for face in faces {
        let font = make(face);
        let mut actual = [0u16; 64];
        let matches = unsafe {
            let old = SelectObject(dc, font.into());
            let n = GetTextFaceW(dc, Some(&mut actual));
            SelectObject(dc, old);
            n > 0 && String::from_utf16_lossy(&actual[..(n as usize).saturating_sub(1)]).eq_ignore_ascii_case(face)
        };
        if matches {
            return font;
        }
        unsafe {
            let _ = DeleteObject(font.into());
        }
    }
    make(faces.last().copied().unwrap_or("Segoe UI"))
}

/// Premultiplied BGRA pixels.
struct Canvas {
    width: i32,
    height: i32,
    pixels: Vec<u32>,
}

impl Canvas {
    /// Almost transparent but not quite: fully transparent pixels of a layered window let clicks
    /// through to the taskbar underneath.
    fn new(width: i32, height: i32) -> Self {
        Self { width, height, pixels: vec![0x0100_0000; (width.max(0) * height.max(0)) as usize] }
    }

    fn blend(&mut self, i: usize, rgb: u32, alpha: f32) {
        if alpha <= 0.0 {
            return;
        }
        let a = alpha.min(1.0);
        let dst = self.pixels[i];
        let channel = |shift: u32, src: u32| -> u32 {
            let d = ((dst >> shift) & 0xff) as f32;
            ((src as f32 * a + d * (1.0 - a)).round() as u32).min(255) << shift
        };
        let (r, g, b) = ((rgb >> 16) & 0xff, (rgb >> 8) & 0xff, rgb & 0xff);
        self.pixels[i] = channel(24, 255) | channel(16, r) | channel(8, g) | channel(0, b);
    }

    /// A rounded rectangle with antialiased edges.
    #[allow(clippy::too_many_arguments)]
    fn round_rect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, rgb: u32, alpha: f32) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let r = r.min(w / 2.0).min(h / 2.0).max(0.0);
        let (cx, cy, hw, hh) = (x + w / 2.0, y + h / 2.0, w / 2.0, h / 2.0);
        let (x0, x1) = ((x.floor() as i32).max(0), ((x + w).ceil() as i32).min(self.width));
        let (y0, y1) = ((y.floor() as i32).max(0), ((y + h).ceil() as i32).min(self.height));
        for py in y0..y1 {
            for px in x0..x1 {
                let qx = (px as f32 + 0.5 - cx).abs() - (hw - r);
                let qy = (py as f32 + 0.5 - cy).abs() - (hh - r);
                let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
                let distance = outside + qx.max(qy).min(0.0) - r;
                let coverage = (0.5 - distance).clamp(0.0, 1.0);
                if coverage > 0.0 {
                    self.blend((py * self.width + px) as usize, rgb, alpha * coverage);
                }
            }
        }
    }

    /// Paints `rgb` through a coverage mask.
    fn tint(&mut self, mask: &[u8], rgb: u32, alpha: f32) {
        for (i, &m) in mask.iter().enumerate().take(self.pixels.len()) {
            if m > 0 {
                self.blend(i, rgb, alpha * m as f32 / 255.0);
            }
        }
    }
}

/// Runs a window procedure's body. A panic must not cross into Windows (it would end the whole
/// app, sound and all): it takes the widget down instead, and the app's panic hook logs it.
fn guarded(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM, body: fn(HWND, u32, WPARAM, LPARAM) -> LRESULT) -> LRESULT {
    match std::panic::catch_unwind(|| body(hwnd, msg, wparam, lparam)) {
        Ok(result) => result,
        Err(_) => {
            stop();
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
    }
}

extern "system" fn host_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    guarded(hwnd, msg, wparam, lparam, host_messages)
}

extern "system" fn strip_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    guarded(hwnd, msg, wparam, lparam, strip_messages)
}

/// The hidden window: timers, and Explorer starting again.
fn host_messages(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_TIMER {
        match wparam.0 {
            TIMER_FRAME => with_widget(|w| w.frame()),
            TIMER_CHECK => with_widget(|w| w.check()),
            _ => None,
        };
        return LRESULT(0);
    }
    let taskbar_created = WIDGET.with(|w| w.try_borrow().ok().and_then(|w| w.as_ref().map(|w| w.taskbar_created)));
    if msg != 0 && taskbar_created == Some(msg) {
        // The old taskbars took the strips with them; put them on the new ones.
        with_widget(|w| {
            w.detach_all();
            w.check();
        });
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// A strip on a taskbar: hover, clicks, the scroll wheel and the menu.
fn strip_messages(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let x = (lparam.0 & 0xffff) as i16 as i32;
    match msg {
        // Clicks mustn't take focus from what the user is doing.
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_MOUSEMOVE => {
            with_widget(|w| {
                if w.tracking != Some(hwnd) {
                    let mut track = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    w.tracking = unsafe { TrackMouseEvent(&mut track) }.is_ok().then_some(hwnd);
                }
                let hover = w.part_at(hwnd, x).map(|p| (hwnd, p));
                if hover != w.hover {
                    w.hover = hover;
                    if w.pressed != hover {
                        w.pressed = None;
                    }
                    // The tooltip tells what's under the mouse now: hide the old one first.
                    if let Some(strip) = w.strips.iter().find(|s| s.hwnd == hwnd).filter(|s| !s.tip.is_invalid()) {
                        unsafe {
                            SendMessageW(strip.tip, TTM_POP, None, None);
                        }
                    }
                    w.update_tips();
                    w.frame();
                }
            });
            return LRESULT(0);
        }
        WM_MOUSELEAVE => {
            with_widget(|w| {
                if w.tracking == Some(hwnd) {
                    w.tracking = None;
                }
                if w.hover.is_some_and(|(h, _)| h == hwnd) {
                    w.hover = None;
                    w.pressed = None;
                    w.frame();
                }
            });
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            with_widget(|w| {
                w.pressed = w.part_at(hwnd, x).map(|p| (hwnd, p));
                w.frame();
            });
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            with_widget(|w| {
                let part = w.part_at(hwnd, x);
                let clicked = part.filter(|p| w.pressed == Some((hwnd, *p)));
                w.pressed = None;
                w.frame();
                if let Some(part) = clicked {
                    if let Some(at) = w.strip(hwnd).and_then(|s| s.anchor(Some(part))) {
                        w.source.act(Action::Click { part, at });
                    }
                }
            });
            return LRESULT(0);
        }
        WM_RBUTTONUP => {
            show_menu(hwnd);
            return LRESULT(0);
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) & 0xffff) as i16 as i32;
            // The wheel's position comes in screen coordinates.
            let mut point = POINT { x: (lparam.0 & 0xffff) as i16 as i32, y: ((lparam.0 >> 16) & 0xffff) as i16 as i32 };
            unsafe {
                let _ = ScreenToClient(hwnd, &mut point);
            }
            with_widget(|w| {
                w.wheel += delta;
                let steps = w.wheel / WHEEL_DELTA as i32;
                w.wheel -= steps * WHEEL_DELTA as i32;
                if let (Some(part), true) = (w.part_at(hwnd, point.x), steps != 0) {
                    w.source.act(Action::Scroll { part, steps });
                }
            });
            return LRESULT(0);
        }
        WM_NCDESTROY => {
            // Explorer went away (or a monitor did) and took the strip with it.
            with_widget(|w| {
                if let Some(i) = w.strips.iter().position(|s| s.hwnd == hwnd) {
                    // Already destroyed: only forget it, and its tooltip.
                    let strip = w.strips.remove(i);
                    unsafe {
                        if !strip.tip.is_invalid() {
                            let _ = DestroyWindow(strip.tip);
                        }
                    }
                }
            });
        }
        _ => {}
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// The right-click menu, at the cursor. The widget isn't borrowed while it's open: the menu runs
/// its own message loop, which keeps the timers going.
fn show_menu(strip: HWND) {
    const CHOICES: [(MenuChoice, PCWSTR); 4] = [
        (MenuChoice::QuickControls, w!("Quick controls")),
        (MenuChoice::WidgetSettings, w!("Widget settings…")),
        (MenuChoice::OpenApp, w!("Open Smowaudio")),
        (MenuChoice::Hide, w!("Hide from the taskbar")),
    ];
    let Some((host, anchor)) = with_widget(|w| (w.host, w.strip(strip).and_then(|s| s.anchor(None)))) else { return };
    let chosen = unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        for (i, (choice, text)) in CHOICES.iter().enumerate() {
            if *choice == MenuChoice::Hide {
                let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            }
            let _ = AppendMenuW(menu, MF_STRING, i + 1, *text);
        }
        let mut cursor = POINT::default();
        let _ = GetCursorPos(&mut cursor);
        // A menu only closes on a click elsewhere if its owner is in the foreground.
        let _ = SetForegroundWindow(host);
        let chosen = TrackPopupMenuEx(menu, (TPM_RETURNCMD | TPM_BOTTOMALIGN | TPM_RIGHTBUTTON).0, cursor.x, cursor.y, host, None);
        let _ = PostMessageW(Some(host), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
        chosen.0 as usize
    };
    let Some((choice, _)) = chosen.checked_sub(1).and_then(|i| CHOICES.get(i)) else { return };
    let at = anchor.unwrap_or_default();
    with_widget(|w| w.source.act(Action::Menu { choice: *choice, at }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_are_found_by_position() {
        let all = [true; BARS];
        let layout = Layout::new(1.25, 40, 100, all);
        assert_eq!(layout.part_at(0), Some(Part::Device));
        assert_eq!(layout.part_at(layout.device.1 - 1), Some(Part::Device));
        assert_eq!(layout.part_at(layout.meters.0), Some(Part::Bar(0)));
        assert_eq!(layout.part_at(layout.width - 1), Some(Part::Bar(BARS - 1)));
        assert_eq!(layout.part_at(layout.width), None);
        assert!(Layout::new(1.25, 40, 0, all).width < layout.width);
    }

    #[test]
    fn each_meter_is_its_own_target() {
        let mut bars = [true; BARS];
        bars[4] = false; // Master hidden
        let layout = Layout::new(1.25, 40, 0, bars);
        for i in [0, 1, 2, 3, 5] {
            assert_eq!(layout.part_at(layout.bar_centre(i)), Some(Part::Bar(i)), "meter {i}");
            let (left, right) = layout.part_span(Part::Bar(i));
            assert!(left <= layout.bar_x[i] && right >= layout.bar_x[i] + bar_width(1.25), "meter {i} span");
            // Every pixel of its span picks it.
            assert!((left..right).all(|x| layout.part_at(x) == Some(Part::Bar(i))), "meter {i} span picks it");
        }
        // The spans tile the meters' part without gaps.
        assert_eq!(layout.part_span(Part::Bar(0)).0, layout.meters.0);
        assert_eq!(layout.part_span(Part::Bar(0)).1, layout.part_span(Part::Bar(1)).0);
        assert_eq!(layout.part_span(Part::Bar(5)).1, layout.meters.1);
    }

    #[test]
    fn hidden_meters_take_no_room() {
        let mut bars = [true; BARS];
        let all = Layout::new(1.0, 40, 0, bars);
        bars[1] = false;
        let fewer = Layout::new(1.0, 40, 0, bars);
        assert_eq!(all.width - fewer.width, bar_width(1.0) + bar_gap(1.0));
        // No meters at all: only the device's icon, and no meter to click.
        let none = Layout::new(1.0, 40, 0, [false; BARS]);
        assert_eq!(none.width, none.device.1);
        assert_eq!(none.part_at(none.width - 1), Some(Part::Device));
        assert_eq!(none.part_at(none.width), None);
    }

    #[test]
    fn canvas_blends_premultiplied() {
        let mut canvas = Canvas::new(2, 1);
        canvas.round_rect(0.0, 0.0, 1.0, 1.0, 0.0, 0xff0000, 1.0);
        assert_eq!(canvas.pixels[0], 0xffff_0000);
        canvas.round_rect(1.0, 0.0, 1.0, 1.0, 0.0, 0xffffff, 0.5);
        // Half-transparent white over the almost transparent background.
        let a = canvas.pixels[1] >> 24;
        assert!((127..=129).contains(&a), "alpha {a}");
        assert!(canvas.pixels[1] & 0xff <= a);
    }

    #[test]
    fn muted_meters_draw_no_level() {
        let layout = Layout::new(1.0, 40, 0, [true; BARS]);
        let frame = Frame { levels: [255; BARS], peaks: [255; BARS], off: [true; BARS], layout, ..Default::default() };
        let canvas = draw(&frame, &[]);
        // No pixel carries a channel colour at full strength: only the dimmed "off" bars.
        assert!(canvas.pixels.iter().all(|p| (p >> 24) < 0xc0));
    }
}
