use std::time::Duration;
use tauri::{AppHandle, Manager};

use crate::state::{self, MonitorInfo, Shared};

/// Windows only (ignored elsewhere): how the web engine is started. Sound
/// must be allowed to start without a click, because the program output has
/// nobody to click it. Every window of the app has to pass the very same
/// string (tauri.conf.json carries it for the control window), or the engine
/// refuses to start the second one.
pub const BROWSER_ARGS: &str = "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection --autoplay-policy=no-user-gesture-required";

/// A display's human name ("LG HDR WFHD") with the position the window
/// system reports for it, so it can be matched to a monitor in the list.
#[derive(Clone, Default)]
pub struct ScreenName {
    pub name: String,
    pub x: i32,
    pub y: i32,
}

/// Where the output should go: one display (fullscreen there), a set of
/// displays treated as one canvas (span), or wherever the OS puts it.
enum Target {
    One(MonitorInfo),
    Span(Vec<MonitorInfo>),
    None,
}

fn target(app: &AppHandle) -> (Target, bool) {
    let shared = app.state::<Shared>();
    let st = shared.st();
    let span: Vec<MonitorInfo> = st
        .span
        .iter()
        .filter_map(|k| state::resolve_monitor(&st.monitors, k))
        .map(|i| st.monitors[i].clone())
        .collect();
    let t = if span.len() >= 2 {
        Target::Span(span)
    } else {
        st.selected_monitor
            .and_then(|i| st.monitors.get(i).cloned())
            // Automatic: any display that isn't the operator's own.
            .or_else(|| st.monitors.iter().find(|m| !m.primary).cloned())
            .map(Target::One)
            .unwrap_or(Target::None)
    };
    (t, st.launch_fullscreen)
}

/// Open the output window on its target. If it is already open, leave it be.
pub fn launch(app: &AppHandle) {
    if app.get_window("output").is_some() {
        return;
    }
    // The projector is often plugged in after the app was started: read the
    // displays now, not at launch.
    if state::refresh_monitors(app) {
        state::broadcast(app);
    }
    let (target, fullscreen) = target(app);
    span_checks(app, &target);

    // Window creation must happen on the main thread on macOS.
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        let mut builder = tauri::WindowBuilder::new(
            &handle,
            "output",
            tauri::WindowUrl::App("index.html".into()),
        )
        .title("AVPlayback — Output")
        .inner_size(1280.0, 720.0);
        if matches!(target, Target::Span(_)) {
            builder = builder.decorations(false).resizable(false).always_on_top(true);
        }
        builder = builder.additional_browser_args(BROWSER_ARGS);

        match builder.build() {
            Ok(w) => {
                place(&handle, &w, &target, fullscreen);
                // Keys belong to the operator's window, not the program one.
                if let Some(c) = handle.get_window("control") {
                    let _ = c.set_focus();
                }
                let h2 = handle.clone();
                std::thread::spawn(move || state::output_window_changed(&h2, true));
            }
            Err(e) => {
                crate::log::line("display", &format!("failed to open output window: {e}"));
                let h2 = handle.clone();
                std::thread::spawn(move || {
                    state::set_alert(
                        &h2,
                        "output",
                        Some(("error", format!("The output window could not be opened: {e}"))),
                    )
                });
            }
        }
    });
}

/// Put the window on its target. Positioning at build time is unreliable
/// (ignored on macOS), so this runs once the window exists; position comes
/// before fullscreen so it fills the intended display.
fn place(_app: &AppHandle, w: &tauri::Window, target: &Target, fullscreen: bool) {
    // Test aid: PLAYBACK_OUTPUT_RECT="x,y,width,height" (in points) pins the
    // output window as a plain window, so two test decks on one machine can
    // sit side by side in one screenshot.
    if let Some([x, y, wd, ht]) = test_rect() {
        let _ = w.set_fullscreen(false);
        let _ = w.set_size(tauri::Size::Logical(tauri::LogicalSize::new(wd, ht)));
        let _ = w.set_position(tauri::Position::Logical(tauri::LogicalPosition::new(x, y)));
        return;
    }
    match target {
        Target::One(m) => {
            let _ = w.set_position(centered_on(m, 1280.0, 720.0));
            if fullscreen {
                let _ = w.set_fullscreen(true);
            }
        }
        Target::Span(ms) => {
            let (pos, size) = span_rect(ms);
            crate::log::line(
                "display",
                &format!(
                    "span across {} displays ({}): window at {:?}, size {:?}",
                    ms.len(),
                    ms.iter()
                        .map(|m| format!("{} {}x{} at {},{}", m.name, m.width, m.height, m.x, m.y))
                        .collect::<Vec<_>>()
                        .join("; "),
                    pos,
                    size
                ),
            );
            let _ = w.set_fullscreen(false);
            let _ = w.set_decorations(false);
            let _ = w.set_always_on_top(true);
            let _ = w.set_position(pos);
            let _ = w.set_size(size);
            cover_span(w, ms);
        }
        // One display only: stay a normal window so it can't bury the
        // control window.
        Target::None => {}
    }
}

fn test_rect() -> Option<[f64; 4]> {
    let raw = std::env::var("PLAYBACK_OUTPUT_RECT").ok()?;
    let v: Vec<f64> = raw.split(',').filter_map(|p| p.trim().parse().ok()).collect();
    (v.len() == 4 && v[2] >= 100.0 && v[3] >= 100.0).then(|| [v[0], v[1], v[2], v[3]])
}

/// Center a window of the given logical size on a monitor.
///
/// macOS: window positions are logical, and logical coordinates form one
/// consistent global space, so convert with the monitor's own scale factor.
#[cfg(target_os = "macos")]
fn centered_on(m: &MonitorInfo, w: f64, h: f64) -> tauri::Position {
    let lw = m.width as f64 / m.scale;
    let lh = m.height as f64 / m.scale;
    let lx = m.x as f64 / m.scale;
    let ly = m.y as f64 / m.scale;
    tauri::Position::Logical(tauri::LogicalPosition::new(
        lx + ((lw - w) / 2.0).max(0.0),
        ly + ((lh - h) / 2.0).max(0.0),
    ))
}

/// Windows/Linux: a LogicalPosition is converted using the scale of the
/// monitor the window is CURRENTLY on, not the target's — with mixed-DPI
/// setups (scaled laptop panel + 100% output display) the window lands on
/// the wrong monitor. Physical pixels are unambiguous, so use those; the
/// window's expected physical size uses the target monitor's scale.
#[cfg(not(target_os = "macos"))]
fn centered_on(m: &MonitorInfo, w: f64, h: f64) -> tauri::Position {
    let pw = w * m.scale;
    let ph = h * m.scale;
    tauri::Position::Physical(tauri::PhysicalPosition::new(
        m.x + (((m.width as f64 - pw) / 2.0).max(0.0)) as i32,
        m.y + (((m.height as f64 - ph) / 2.0).max(0.0)) as i32,
    ))
}

/// The rectangle covering every display in a span.
///
/// macOS: in points (each display's pixels divided by its own scale), the
/// one coordinate space that is consistent across mixed-density displays.
#[cfg(target_os = "macos")]
fn span_rect(ms: &[MonitorInfo]) -> (tauri::Position, tauri::Size) {
    let x0 = ms.iter().map(|m| m.x as f64 / m.scale).fold(f64::MAX, f64::min);
    let y0 = ms.iter().map(|m| m.y as f64 / m.scale).fold(f64::MAX, f64::min);
    let x1 = ms
        .iter()
        .map(|m| (m.x as f64 + m.width as f64) / m.scale)
        .fold(f64::MIN, f64::max);
    let y1 = ms
        .iter()
        .map(|m| (m.y as f64 + m.height as f64) / m.scale)
        .fold(f64::MIN, f64::max);
    (
        tauri::Position::Logical(tauri::LogicalPosition::new(x0, y0)),
        tauri::Size::Logical(tauri::LogicalSize::new(x1 - x0, y1 - y0)),
    )
}

/// Windows/Linux: the virtual desktop is one physical-pixel space.
#[cfg(not(target_os = "macos"))]
fn span_rect(ms: &[MonitorInfo]) -> (tauri::Position, tauri::Size) {
    let x0 = ms.iter().map(|m| m.x).min().unwrap_or(0);
    let y0 = ms.iter().map(|m| m.y).min().unwrap_or(0);
    let x1 = ms.iter().map(|m| m.x + m.width as i32).max().unwrap_or(0);
    let y1 = ms.iter().map(|m| m.y + m.height as i32).max().unwrap_or(0);
    (
        tauri::Position::Physical(tauri::PhysicalPosition::new(x0, y0)),
        tauri::Size::Physical(tauri::PhysicalSize::new((x1 - x0) as u32, (y1 - y0) as u32)),
    )
}

/// macOS won't take a span from the ordinary window calls: it keeps the
/// window at its old size, tucks it under the menu bar, and keeps the menu
/// bar and Dock above it. So the frame and the level are set natively, a
/// moment after the ordinary calls (which are applied late) and once more
/// for good measure.
///
/// Measured 2026-12-17: with "Displays have separate Spaces" ON, macOS
/// itself drags any window that crosses two displays back onto one of them
/// within half a second (a bare AppKit window too). Nothing here can stop
/// that; `spaces_block` tells the operator which setting to change.
#[cfg(target_os = "macos")]
fn cover_span(w: &tauri::Window, ms: &[MonitorInfo]) {
    let x0 = ms.iter().map(|m| m.x as f64 / m.scale).fold(f64::MAX, f64::min);
    let y0 = ms.iter().map(|m| m.y as f64 / m.scale).fold(f64::MAX, f64::min);
    let x1 = ms.iter().map(|m| (m.x as f64 + m.width as f64) / m.scale).fold(f64::MIN, f64::max);
    let y1 = ms.iter().map(|m| (m.y as f64 + m.height as f64) / m.scale).fold(f64::MIN, f64::max);
    let w = w.clone();
    std::thread::spawn(move || {
        for wait in [150u64, 500] {
            std::thread::sleep(std::time::Duration::from_millis(wait));
            let w2 = w.clone();
            let _ = w.run_on_main_thread(move || {
                use cocoa::foundation::{NSPoint, NSRect, NSSize};
                use objc::{class, msg_send, sel, sel_impl};
                let Ok(ptr) = w2.ns_window() else { return };
                let ns_window = ptr as cocoa::base::id;
                unsafe {
                    // Cocoa measures up from the bottom of the menu-bar
                    // display; everything else here measures down from its top.
                    let screens: cocoa::base::id = msg_send![class!(NSScreen), screens];
                    let count: u64 = msg_send![screens, count];
                    if count == 0 {
                        return;
                    }
                    let primary: cocoa::base::id = msg_send![screens, objectAtIndex: 0u64];
                    let pf: NSRect = msg_send![primary, frame];
                    let rect = NSRect::new(
                        NSPoint::new(x0, pf.size.height - y1),
                        NSSize::new(x1 - x0, y1 - y0),
                    );
                    let _: () = msg_send![ns_window, setFrame: rect display: true];
                    // NSScreenSaverWindowLevel: above the menu bar and Dock.
                    let _: () = msg_send![ns_window, setLevel: 1000i64];
                }
            });
        }
    });
}

#[cfg(not(target_os = "macos"))]
fn cover_span(_w: &tauri::Window, _ms: &[MonitorInfo]) {}

/// A Mac shows one window on one display at a time unless "Displays have
/// separate Spaces" is switched off. Say so rather than leave the operator
/// wondering why half the wall is dark.
#[cfg(target_os = "macos")]
fn spaces_block() -> Option<(&'static str, String)> {
    let out = std::process::Command::new("/usr/bin/defaults")
        .args(["read", "com.apple.spaces", "spans-displays"])
        .output();
    let spans = out
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim() == "1")
        .unwrap_or(false);
    (!spans).then(|| {
        (
            "warn",
            "Span needs one setting on a Mac: System Settings › Desktop & Dock › turn off “Displays have separate Spaces”, then log out and back in. Until then the picture only appears on one display.".to_string(),
        )
    })
}

#[cfg(not(target_os = "macos"))]
fn spaces_block() -> Option<(&'static str, String)> {
    None
}

/// Is the control window on one of these displays?
fn control_on(app: &AppHandle, ms: &[MonitorInfo]) -> bool {
    let Some(mon) = app
        .get_window("control")
        .and_then(|w| w.current_monitor().ok().flatten())
    else {
        return false;
    };
    let pos = mon.position();
    ms.iter().any(|m| m.x == pos.x && m.y == pos.y)
}

/// The two things worth saying about a span as soon as it is chosen, before
/// anything is launched: a Mac setting that stops it working, and a span
/// that will cover the control window.
fn span_checks(app: &AppHandle, target: &Target) {
    let (is_span, covers) = match target {
        Target::Span(ms) => (true, control_on(app, ms)),
        _ => (false, false),
    };
    let app = app.clone();
    std::thread::spawn(move || {
        state::set_alert(&app, "span", if is_span { spaces_block() } else { None });
        state::set_alert(
            &app,
            "span-cover",
            covers.then(|| {
                (
                    "warn",
                    "This span includes the display this window is on, so the output will cover it. Run the show from the web remote, Companion or the hotkeys (they work with the output in front). Esc on the output ends the span.".to_string(),
                )
            }),
        );
    });
}

/// Move an already-open output window onto its target (after the operator
/// picks another display or span, or a display comes back).
pub fn move_to_target(app: &AppHandle) {
    let (target, _) = target(app);
    span_checks(app, &target);
    let Some(w) = app.get_window("output") else { return };
    match &target {
        Target::One(_) => {
            let was_fullscreen = w.is_fullscreen().unwrap_or(false);
            if was_fullscreen {
                let _ = w.set_fullscreen(false);
            }
            let _ = w.set_always_on_top(false);
            let _ = w.set_decorations(true);
            let _ = w.set_size(tauri::Size::Logical(tauri::LogicalSize::new(1280.0, 720.0)));
            place(app, &w, &target, was_fullscreen);
        }
        Target::Span(_) => place(app, &w, &target, false),
        Target::None => {}
    }
}

/// Flash a big number on every display for a few seconds, so the operator
/// can tell which is which in the list.
pub fn identify(app: &AppHandle) {
    if state::refresh_monitors(app) {
        state::broadcast(app);
    }
    let monitors = app.state::<Shared>().st().monitors.clone();
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        for (i, m) in monitors.iter().enumerate() {
            let label = format!("ident-{}", i + 1);
            if handle.get_window(&label).is_some() {
                continue;
            }
            let built = tauri::WindowBuilder::new(
                &handle,
                &label,
                tauri::WindowUrl::App("index.html".into()),
            )
            .title("AVPlayback — Display")
            .inner_size(420.0, 260.0)
            .decorations(false)
            .resizable(false)
            .always_on_top(true)
            .focused(false)
            .additional_browser_args(BROWSER_ARGS)
            .build();
            if let Ok(w) = built {
                let _ = w.set_position(centered_on(m, 420.0, 260.0));
            }
        }
        if let Some(c) = handle.get_window("control") {
            let _ = c.set_focus();
        }
    });
    let handle = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(5));
        for (label, w) in handle.windows() {
            if label.starts_with("ident-") {
                let _ = w.close();
            }
        }
    });
}

/// Watch for displays being plugged in or pulled. When the list changes the
/// control window is told, and an open output goes back to its display (the
/// OS parks it on the operator's screen when its display drops).
pub fn start_watch(app: AppHandle) {
    let _ = std::thread::Builder::new().name("displays".into()).spawn(move || loop {
        std::thread::sleep(Duration::from_secs(2));
        if state::refresh_monitors(&app) {
            crate::log::line("display", "the set of displays changed");
            state::broadcast(&app);
            if app.get_window("output").is_some() {
                // Let the window system settle before moving anything.
                std::thread::sleep(Duration::from_millis(1200));
                move_to_target(&app);
            }
        }
    });
}

/// Human names for the connected displays. macOS only (NSScreen); elsewhere
/// the list is empty and the window system's own names are tidied instead.
#[cfg(target_os = "macos")]
pub fn friendly_names_on_main() -> Vec<ScreenName> {
    use cocoa::base::id;
    use cocoa::foundation::NSRect;
    use objc::runtime::{BOOL, NO};
    use objc::{class, msg_send, sel, sel_impl};
    let mut out = Vec::new();
    unsafe {
        let screens: id = msg_send![class!(NSScreen), screens];
        if screens.is_null() {
            return out;
        }
        let count: usize = msg_send![screens, count];
        if count == 0 {
            return out;
        }
        // AppKit measures from the bottom of the primary display; the window
        // system (and the monitor list) from its top.
        let primary: id = msg_send![screens, objectAtIndex: 0usize];
        let pf: NSRect = msg_send![primary, frame];
        for i in 0..count {
            let s: id = msg_send![screens, objectAtIndex: i];
            let f: NSRect = msg_send![s, frame];
            let scale: f64 = msg_send![s, backingScaleFactor];
            let has_name: BOOL = msg_send![s, respondsToSelector: sel!(localizedName)];
            let mut name = String::new();
            if has_name != NO {
                let n: id = msg_send![s, localizedName];
                if !n.is_null() {
                    let c: *const std::os::raw::c_char = msg_send![n, UTF8String];
                    if !c.is_null() {
                        name = std::ffi::CStr::from_ptr(c).to_string_lossy().into_owned();
                    }
                }
            }
            let top = pf.size.height - (f.origin.y + f.size.height);
            out.push(ScreenName {
                name,
                x: (f.origin.x * scale).round() as i32,
                y: (top * scale).round() as i32,
            });
        }
    }
    out.retain(|s| !s.name.is_empty());
    out
}

#[cfg(target_os = "macos")]
pub fn friendly_names() -> Vec<ScreenName> {
    // AppKit wants the main thread; hop there and wait briefly.
    let Some(app) = APP.get() else { return Vec::new() };
    let (tx, rx) = std::sync::mpsc::channel();
    let _ = app.run_on_main_thread(move || {
        let _ = tx.send(friendly_names_on_main());
    });
    rx.recv_timeout(Duration::from_millis(800)).unwrap_or_default()
}

#[cfg(not(target_os = "macos"))]
pub fn friendly_names() -> Vec<ScreenName> {
    Vec::new()
}

static APP: std::sync::OnceLock<AppHandle> = std::sync::OnceLock::new();

pub fn init(app: &AppHandle) {
    let _ = APP.set(app.clone());
}
