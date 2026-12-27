//! `--script <file>` (#1005): one scenario as plain steps (`trunkr_core::scenario`), run inside
//! the app on its first window. It finds texts where the window painted them (gpui's
//! `Window::painted_text`, Trunkr's patch in `vendor/gpui-pre`), presses keys and the mouse
//! through gpui's own dispatch (nothing goes through the OS, so no other window gets them), and
//! writes one line per step to stdout and to `<out>/script.txt`. A value a `type` step names
//! (`{name}`) is the file `<out>/values/<name>`, which the run's driver may write while it runs.
//!
//! The run ends the app: exit code 0 once every step passed, 1 at the first that failed (with a
//! picture of the window, `<out>/fail-<line>.png`), 2 for a script that does not read. A watchdog
//! thread ends a run that takes longer than its steps' limits allow, so it never hangs.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui::{
    AnyWindowHandle, App, AsyncApp, KeyUpEvent, Keystroke, Modifiers, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, PlatformInput, Point, Window, point, px,
};
use trunkr_core::scenario::{
    self, ACTION_LIMIT, Click, FIND_LIMIT, Line, PICTURE_LIMIT, Painted, Rect, SEE_LIMIT, Step,
    TYPE_PAUSE, Target, VALUE_LIMIT, VALUE_MAX,
};

/// How long the run waits for the window's first text before its first step.
const FIRST_PAINT: Duration = Duration::from_secs(20);
/// How often a step looks at the window again.
const POLL: Duration = Duration::from_millis(100);
/// Between a step's input events, and after each step: a frame to paint what it did.
const SETTLE: Duration = Duration::from_millis(100);

/// A read scenario and where its lines and pictures go.
pub struct Script {
    lines: Vec<Line>,
    out: PathBuf,
}

/// The scenario in `file`, its results to `out` (made, `script.txt` emptied). A file that does not
/// read ends the start with exit code 2, before a window opens.
pub fn load(file: &Path, out: &Path) -> Script {
    let fail = |why: String| -> ! {
        eprintln!("--script {}: {why}", file.display());
        std::process::exit(2);
    };
    let text = fs::read_to_string(file).unwrap_or_else(|e| fail(e.to_string()));
    let lines = scenario::parse(&text).unwrap_or_else(|why| fail(why));
    if let Err(e) = fs::create_dir_all(out).and_then(|()| fs::write(out.join("script.txt"), "")) {
        fail(format!("{}: {e}", out.display()));
    }
    Script { lines, out: out.to_owned() }
}

/// The run's lines, to stdout and `script.txt`; shared with the watchdog.
#[derive(Clone)]
struct Report {
    file: Arc<Mutex<Option<fs::File>>>,
}

impl Report {
    fn new(out: &Path) -> Self {
        let file = fs::OpenOptions::new().append(true).open(out.join("script.txt")).ok();
        Self { file: Arc::new(Mutex::new(file)) }
    }

    fn line(&self, text: &str) {
        println!("{text}");
        let _ = std::io::stdout().flush();
        if let Ok(mut file) = self.file.lock()
            && let Some(file) = file.as_mut()
        {
            let _ = writeln!(file, "{text}");
            let _ = file.flush();
        }
    }
}

/// Runs `script` on `handle`'s window, then ends the app.
pub fn run(handle: AnyWindowHandle, script: Script, cx: &mut App) {
    let Script { lines, out } = script;
    let report = Report::new(&out);
    let window = handle.update(cx, |_, window, _| {
        window.record_painted_text(true);
        Shot::of(window)
    });
    let Ok(shot) = window else {
        report.line("FAIL 0 start: no window");
        std::process::exit(1);
    };
    watchdog(scenario::run_limit(&lines), report.clone(), shot.clone(), out.clone());
    cx.spawn(async move |cx| {
        // The first step once the window shows something: a key before that would go nowhere.
        let start = Instant::now();
        while painted(handle, cx).is_ok_and(|p| p.is_empty()) && start.elapsed() < FIRST_PAINT {
            cx.background_executor().timer(POLL).await;
        }
        for line in &lines {
            let outcome = step(&line.step, handle, &shot, &out, cx).await;
            report.line(&scenario::result_line(line, &outcome));
            if outcome.is_err() {
                let file = out.join(format!("fail-{}.png", line.number));
                if let Err(e) = shot.take(&file) {
                    report.line(&format!("     no picture: {e}"));
                }
                // What the window painted, to see why a text was not found.
                let texts = painted(handle, cx).unwrap_or_default();
                let _ = fs::write(out.join(format!("fail-{}.txt", line.number)), listing(&texts));
                std::process::exit(1);
            }
            cx.background_executor().timer(SETTLE).await;
        }
        report.line(&format!("ok   all {} steps", lines.len()));
        std::process::exit(0);
    })
    .detach();
}

/// Ends a run that is still going after `limit`, with a line that says so and a picture, which
/// it waits for [`PICTURE_LIMIT`] at most: a hung window may not answer for one.
fn watchdog(limit: Duration, report: Report, shot: Shot, out: PathBuf) {
    std::thread::spawn(move || {
        std::thread::sleep(limit);
        report.line(&format!("FAIL run: not done within {} s", limit.as_secs()));
        let (done, taken) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = done.send(shot.take(&out.join("fail-run.png")));
        });
        let why = match taken.recv_timeout(PICTURE_LIMIT) {
            Ok(Ok(())) => None,
            Ok(Err(e)) => Some(e),
            Err(_) => Some(format!("none within {} s", PICTURE_LIMIT.as_secs())),
        };
        if let Some(why) = why {
            report.line(&format!("     no picture: {why}"));
        }
        std::process::exit(1);
    });
}

async fn step(
    step: &Step,
    handle: AnyWindowHandle,
    shot: &Shot,
    out: &Path,
    cx: &mut AsyncApp,
) -> Result<(), String> {
    match step {
        Step::Action(entry) => act(entry, handle, cx).await,
        Step::Keys(keys) => {
            for key in keys {
                let wait = on_window(handle, cx, |window, cx| crate::press_key(key, window, cx))?;
                cx.background_executor().timer(Duration::from_millis(wait)).await;
            }
            Ok(())
        }
        Step::Type(text) => {
            let text = value_filled(text, out, cx).await?;
            for c in text.chars() {
                on_window(handle, cx, |window, cx| {
                    let keystroke = Keystroke {
                        modifiers: Modifiers { shift: c.is_uppercase(), ..Modifiers::default() },
                        key: match c {
                            ' ' => "space".into(),
                            c => c.to_lowercase().collect(),
                        },
                        key_char: Some(c.to_string()),
                    };
                    window.dispatch_keystroke(keystroke.clone(), cx);
                    window.dispatch_event(PlatformInput::KeyUp(KeyUpEvent { keystroke }), cx);
                    Ok(())
                })?;
                cx.background_executor().timer(TYPE_PAUSE).await;
            }
            Ok(())
        }
        Step::Click(click, target) => {
            let at = locate(target, handle, cx).await?;
            mouse_move(at, None, handle, cx)?;
            cx.background_executor().timer(SETTLE).await;
            let (button, presses) = match click {
                Click::Left => (MouseButton::Left, 1),
                Click::Right => (MouseButton::Right, 1),
                Click::Double => (MouseButton::Left, 2),
            };
            for count in 1..=presses {
                mouse_button(at, button, count, true, handle, cx)?;
                mouse_button(at, button, count, false, handle, cx)?;
                cx.background_executor().timer(Duration::from_millis(30)).await;
            }
            Ok(())
        }
        Step::Hover(target) => {
            let at = locate(target, handle, cx).await?;
            mouse_move(at, None, handle, cx)
        }
        Step::Drag(from, to) => {
            let from = locate(from, handle, cx).await?;
            let to = locate(to, handle, cx).await?;
            mouse_move(from, None, handle, cx)?;
            cx.background_executor().timer(SETTLE).await;
            mouse_button(from, MouseButton::Left, 1, true, handle, cx)?;
            // In steps, as a hand moves: a drag starts only once the pointer left its place.
            const STEPS: usize = 10;
            for i in 1..=STEPS {
                let t = i as f32 / STEPS as f32;
                let at = point(from.x + (to.x - from.x) * t, from.y + (to.y - from.y) * t);
                mouse_move(at, Some(MouseButton::Left), handle, cx)?;
                cx.background_executor().timer(Duration::from_millis(30)).await;
            }
            mouse_button(to, MouseButton::Left, 1, false, handle, cx)
        }
        Step::Wait(text, limit) => until(text, true, *limit, handle, cx).await,
        Step::See(text) => until(text, true, SEE_LIMIT, handle, cx).await,
        Step::Gone(text, limit) => until(text, false, *limit, handle, cx).await,
        Step::Pause(time) => {
            cx.background_executor().timer(*time).await;
            Ok(())
        }
        Step::Picture(name) => shot.take(&out.join(format!("{name}.png"))),
    }
}

/// `text` with the values it names, once their files are there (up to [`VALUE_LIMIT`]).
async fn value_filled(text: &str, out: &Path, cx: &mut AsyncApp) -> Result<String, String> {
    let read = |name: &str| {
        let value = fs::read_to_string(out.join("values").join(name)).ok()?;
        let value = value.trim_end_matches(['\r', '\n']);
        (!value.is_empty() && value.len() <= VALUE_MAX).then(|| value.to_owned())
    };
    let start = Instant::now();
    loop {
        match scenario::fill(text, read) {
            Ok(filled) => return Ok(filled),
            Err(name) if start.elapsed() >= VALUE_LIMIT => {
                return Err(format!("no value {{{name}}} after {}", seconds(VALUE_LIMIT)));
            }
            Err(_) => cx.background_executor().timer(POLL).await,
        }
    }
}

/// `f` on the window, or why there is none any more.
fn on_window<T>(
    handle: AnyWindowHandle,
    cx: &mut AsyncApp,
    f: impl FnOnce(&mut Window, &mut App) -> Result<T, String>,
) -> Result<T, String> {
    handle.update(cx, |_, window, cx| f(window, cx)).map_err(|_| "the window is gone".to_owned())?
}

/// The window's painted texts now.
fn painted(handle: AnyWindowHandle, cx: &mut AsyncApp) -> Result<Vec<Painted>, String> {
    on_window(handle, cx, |window, _| {
        Ok(window
            .painted_text()
            .iter()
            .map(|p| Painted {
                text: p.text.to_string(),
                bounds: rect(p.bounds),
                visible: rect(p.visible),
                line_height: p.line_height.into(),
            })
            .collect())
    })
}

fn rect(b: gpui::Bounds<Pixels>) -> Rect {
    let (x, y) = (b.origin.x.into(), b.origin.y.into());
    Rect { x, y, width: b.size.width.into(), height: b.size.height.into() }
}

/// The painted texts, one per line with its place: `120,40 80x16 "Settings"`, and the part that
/// shows when something clips it.
fn listing(texts: &[Painted]) -> String {
    texts
        .iter()
        .map(|p| {
            let (b, v) = (p.bounds, p.visible);
            let shows = if b == v {
                String::new()
            } else {
                format!(" (shows {:.0},{:.0} {:.0}x{:.0})", v.x, v.y, v.width, v.height)
            };
            format!("{:.0},{:.0} {:.0}x{:.0}{shows} {:?}\n", b.x, b.y, b.width, b.height, p.text)
        })
        .collect()
}

/// Where a pointer step acts: a point as it is, a text once it shows (within [`FIND_LIMIT`]).
async fn locate(
    target: &Target,
    handle: AnyWindowHandle,
    cx: &mut AsyncApp,
) -> Result<Point<Pixels>, String> {
    let text = match target {
        Target::Point(x, y) => return Ok(point(px(*x), px(*y))),
        Target::Text(text) => text,
    };
    let start = Instant::now();
    loop {
        if let Some((x, y)) = scenario::find(&painted(handle, cx)?, text) {
            return Ok(point(px(x), px(y)));
        }
        if start.elapsed() >= FIND_LIMIT {
            return Err(format!("\"{text}\" not shown within {} s", FIND_LIMIT.as_secs()));
        }
        cx.background_executor().timer(POLL).await;
    }
}

/// Sends the action `entry` names once something in the window takes it. One that nothing takes is
/// lost without a word, so the step fails then: a dialog may still have the keys.
async fn act(entry: &str, handle: AnyWindowHandle, cx: &mut AsyncApp) -> Result<(), String> {
    for _ in 0..looks(ACTION_LIMIT) {
        let sent = on_window(handle, cx, |window, cx| {
            let (name, data) = crate::parse_action(entry).map_err(|e| e.to_string())?;
            let action = cx.build_action(name, data).map_err(|e| e.to_string())?;
            let taken =
                window.is_action_available(&*action, cx) || cx.is_action_available(&*action);
            if taken {
                window.dispatch_action(action, cx);
            }
            Ok(taken)
        })?;
        if sent {
            return Ok(());
        }
        cx.background_executor().timer(POLL).await;
    }
    Err(format!("nothing takes {entry} after {}", seconds(ACTION_LIMIT)))
}

/// How many looks, [`POLL`] apart, `limit` has room for.
fn looks(limit: Duration) -> u128 {
    limit.as_millis() / POLL.as_millis()
}

/// Until `text` shows (`shown`) or no longer does, within `limit`.
async fn until(
    text: &str,
    shown: bool,
    limit: Duration,
    handle: AnyWindowHandle,
    cx: &mut AsyncApp,
) -> Result<(), String> {
    let start = Instant::now();
    loop {
        if scenario::shows(&painted(handle, cx)?, text) == shown {
            return Ok(());
        }
        if start.elapsed() >= limit {
            let state = if shown { "not shown" } else { "still shown" };
            return Err(format!("{state} after {}", seconds(limit)));
        }
        cx.background_executor().timer(POLL).await;
    }
}

fn seconds(d: Duration) -> String {
    format!("{} s", (d.as_secs_f32() * 10.0).round() / 10.0)
}

fn mouse_move(
    position: Point<Pixels>,
    pressed_button: Option<MouseButton>,
    handle: AnyWindowHandle,
    cx: &mut AsyncApp,
) -> Result<(), String> {
    let event = MouseMoveEvent { position, pressed_button, modifiers: Modifiers::default() };
    on_window(handle, cx, |window, cx| {
        window.dispatch_event(PlatformInput::MouseMove(event), cx);
        Ok(())
    })
}

fn mouse_button(
    position: Point<Pixels>,
    button: MouseButton,
    click_count: usize,
    down: bool,
    handle: AnyWindowHandle,
    cx: &mut AsyncApp,
) -> Result<(), String> {
    let modifiers = Modifiers::default();
    let event = if down {
        PlatformInput::MouseDown(MouseDownEvent {
            button,
            position,
            modifiers,
            click_count,
            first_mouse: false,
        })
    } else {
        PlatformInput::MouseUp(MouseUpEvent { button, position, modifiers, click_count })
    };
    on_window(handle, cx, |window, cx| {
        window.dispatch_event(event, cx);
        Ok(())
    })
}

/// A picture of the app's window, taken from any thread (the watchdog's too).
#[derive(Clone)]
struct Shot {
    /// The window's `HWND`: `PrintWindow` takes its own content, covered or not.
    #[cfg(windows)]
    hwnd: isize,
}

impl Shot {
    #[cfg(windows)]
    fn of(window: &Window) -> Self {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let hwnd = match HasWindowHandle::window_handle(window).map(|h| h.as_raw()) {
            Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
            _ => 0,
        };
        Self { hwnd }
    }

    #[cfg(not(windows))]
    fn of(_: &Window) -> Self {
        Self {}
    }

    /// The screen, as `scripts/gui-shot.sh` takes it: the app runs alone on a virtual display (or
    /// GitHub's macOS runner).
    #[cfg(not(windows))]
    fn take(&self, file: &Path) -> Result<(), String> {
        let mut command = if cfg!(target_os = "macos") {
            let mut c = std::process::Command::new("screencapture");
            c.arg("-x");
            c
        } else {
            let mut c = std::process::Command::new("import");
            c.args(["-window", "root"]);
            c
        };
        let mut child = command.arg(file).spawn().map_err(|e| e.to_string())?;
        let start = Instant::now();
        loop {
            match child.try_wait().map_err(|e| e.to_string())? {
                Some(status) if status.success() => return Ok(()),
                Some(status) => return Err(format!("the picture tool ended with {status}")),
                None if start.elapsed() > PICTURE_LIMIT => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("the picture tool did not end".into());
                }
                None => std::thread::sleep(Duration::from_millis(50)),
            }
        }
    }

    #[cfg(windows)]
    fn take(&self, file: &Path) -> Result<(), String> {
        use windows::Win32::Foundation::{HWND, RECT};
        use windows::Win32::Graphics::Gdi::{
            BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleBitmap, CreateCompatibleDC,
            DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetDIBits, ReleaseDC, SelectObject,
        };
        use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
        use windows::Win32::UI::WindowsAndMessaging::GetClientRect;
        let hwnd = HWND(self.hwnd as _);
        let mut rect = RECT::default();
        // SAFETY: plain GDI on our own window; every object made here is released below.
        unsafe {
            GetClientRect(hwnd, &mut rect).map_err(|e| e.to_string())?;
            let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
            if w <= 0 || h <= 0 {
                return Err("the window has no size".into());
            }
            let screen = GetDC(Some(hwnd));
            let dc = CreateCompatibleDC(Some(screen));
            let bitmap = CreateCompatibleBitmap(screen, w, h);
            let old = SelectObject(dc, bitmap.into());
            // PW_CLIENTONLY | PW_RENDERFULLCONTENT: a DirectX window's content too.
            let printed = PrintWindow(hwnd, dc, PRINT_WINDOW_FLAGS(1 | 2)).as_bool();
            let mut info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut pixels = vec![0u8; (w * h * 4) as usize];
            SelectObject(dc, old);
            let lines = GetDIBits(
                dc,
                bitmap,
                0,
                h as u32,
                Some(pixels.as_mut_ptr().cast()),
                &mut info,
                DIB_RGB_COLORS,
            );
            let _ = DeleteObject(bitmap.into());
            let _ = DeleteDC(dc);
            ReleaseDC(Some(hwnd), screen);
            if !printed || lines != h {
                return Err("PrintWindow took no picture".into());
            }
            // BGRA to RGBA, every pixel opaque.
            for px in pixels.as_chunks_mut::<4>().0 {
                px.swap(0, 2);
                px[3] = 255;
            }
            image::save_buffer(file, &pixels, w as u32, h as u32, image::ColorType::Rgba8)
                .map_err(|e| e.to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An action sent while a dialog still has the keys waits until the window takes it. One that
    /// nothing takes fails its step, which names it.
    #[gpui::test]
    async fn an_action_waits_until_something_takes_it(cx: &mut gpui::TestAppContext) {
        const OPEN: &str = "settings::OpenAccountSettings";
        let (_view, cx) = crate::workspace::onboarding::bare_window(cx);
        let handle = cx.update(|window, _| window.window_handle());
        let ask = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                trunkr_ui::confirm(window, cx, "Sure?", "It asks.", "Yes", "No", |_, _, _| {});
            });
            cx.run_until_parked();
        };
        let send = |cx: &mut gpui::VisualTestContext| {
            cx.spawn(|mut cx| async move { act(OPEN, handle, &mut cx).await })
        };
        let settings = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            cx.debug_bounds("settings-close").is_some()
        };
        ask(cx);
        let sent = send(cx);
        assert!(!settings(cx), "behind the dialog");
        cx.simulate_keystrokes("escape");
        cx.executor().advance_clock(POLL);
        assert_eq!(sent.await, Ok(()));
        assert!(settings(cx), "lost");

        ask(cx);
        let sent = send(cx);
        for _ in 0..=looks(ACTION_LIMIT) {
            cx.executor().advance_clock(POLL);
            cx.run_until_parked();
        }
        assert_eq!(sent.await, Err(format!("nothing takes {OPEN} after 2 s")));
    }
}
