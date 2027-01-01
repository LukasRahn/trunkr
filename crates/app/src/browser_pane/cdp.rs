//! What the pane asks WebView2's dev tools protocol for: a script's value from a world of the
//! app's own, a picture of the page and its console. Each is asked for once, by the app; nothing
//! of it stays switched on, and a page has no way to call back. What comes is the page's word.
//!
//! The runtime's callbacks may run inside gpui's own work, so `done` never touches gpui.

use std::cell::RefCell;
use std::io::Cursor;
use std::rc::Rc;

use base64::Engine as _;
use serde_json::{Value, json};
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    CallDevToolsProtocolMethodCompletedHandler, DevToolsProtocolEventReceivedEventHandler,
    take_pwstr,
};
use windows::core::{HSTRING, PWSTR};

use super::guard::Done;
#[cfg(test)]
use super::guard::PICTURE_MAX;

/// What a picture has around an element, in CSS pixels.
const AROUND: f64 = 16.0;
/// How many lines of the console are kept, the last ones, and how much of each, in characters.
const LINES: usize = 100;
const LINE: usize = 1000;

/// Asks for `method`; `done` gets its answer, `None` where there is none.
fn call(
    view: &ICoreWebView2,
    method: &str,
    params: Value,
    done: impl FnOnce(Option<Value>) + 'static,
) {
    let answer = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |ok, answer| {
        done(ok.ok().and_then(|()| serde_json::from_str(&answer).ok()));
        Ok(())
    }));
    let (method, params) = (HSTRING::from(method), HSTRING::from(params.to_string()));
    // A call that is refused at once drops its handler, and whoever waits hears of that.
    let _ = unsafe { view.CallDevToolsProtocolMethod(&method, &params, &answer) };
}

/// The value of `js`, a text or the promise of one, in the app's own world of the page: it shares
/// the page's elements, not its variables. `None` where it has none, and once the page went.
pub fn run(view: &ICoreWebView2, js: String, done: Done<Option<String>>) {
    let page = view.clone();
    call(view, "Page.getFrameTree", json!({}), move |tree| {
        let frame = tree.and_then(|t| Some(t.pointer("/frameTree/frame/id")?.as_str()?.to_owned()));
        let Some(frame) = frame else { return done(None) };
        let world = json!({ "frameId": frame, "worldName": "trunkr" });
        let next = page.clone();
        call(&page, "Page.createIsolatedWorld", world, move |world| {
            let id = world.and_then(|w| w.get("executionContextId")?.as_i64());
            let Some(id) = id else { return done(None) };
            let ask = json!({
                "expression": js, "contextId": id, "awaitPromise": true, "returnByValue": true,
            });
            call(&next, "Runtime.evaluate", ask, move |value| {
                let failed = |v: &Value| v.get("exceptionDetails").is_some();
                let value = value.filter(|v| !failed(v));
                done(value.and_then(|v| Some(v.pointer("/result/value")?.as_str()?.to_owned())));
            });
        });
    });
}

/// A picture of what the page shows, as PNG: `at` of it (left, top, width, height in the viewport,
/// CSS pixels) with a little around it, or all; no side longer than `most` of its own pixels.
/// `None` where the page shows nothing of it.
pub fn picture(view: &ICoreWebView2, at: Option<[f64; 4]>, most: f64, done: Done<Option<Vec<u8>>>) {
    let page = view.clone();
    call(view, "Page.getLayoutMetrics", json!({}), move |metrics| {
        let clip = metrics.and_then(|m| clip_of(&m, at));
        let Some(clip) = clip else { return done(None) };
        let again = page.clone();
        capture(&page, clip, 1.0, move |png| {
            let longest = png.as_deref().and_then(longest_side);
            match longest.filter(|side| *side > most) {
                // Its size is known only now: it has the screen's own pixels.
                Some(side) => capture(&again, clip, most / side, done),
                None => done(png),
            }
        });
    });
}

/// As [`picture`] of all the page shows, `fine` as it is on the screen.
pub fn whole(view: &ICoreWebView2, fine: f64, done: Done<Option<Vec<u8>>>) {
    let page = view.clone();
    call(view, "Page.getLayoutMetrics", json!({}), move |metrics| {
        match metrics.and_then(|m| clip_of(&m, None)) {
            Some(clip) => capture(&page, clip, fine, done),
            None => done(None),
        }
    });
}

/// The page as it prints, as PDF: A4, with its grounds, and with the margins its own sheet has, else
/// 14 mm.
pub fn pdf(view: &ICoreWebView2, done: Done<Option<Vec<u8>>>) {
    const MARGIN: f64 = 14.0 / 25.4;
    let paper = json!({
        "printBackground": true, "preferCSSPageSize": false,
        "paperWidth": 210.0 / 25.4, "paperHeight": 297.0 / 25.4,
        "marginTop": MARGIN, "marginBottom": MARGIN, "marginLeft": MARGIN, "marginRight": MARGIN,
    });
    call(view, "Page.printToPDF", paper, |made| done(made.and_then(|made| data_of(&made))));
}

/// The bytes an answer has.
fn data_of(answer: &Value) -> Option<Vec<u8>> {
    let data = answer.get("data")?.as_str()?;
    base64::engine::general_purpose::STANDARD.decode(data).ok()
}

/// The part of the page to take, from its document's corner in the screen's own measure, by what
/// the engine says of the viewport.
fn clip_of(metrics: &Value, at: Option<[f64; 4]>) -> Option<[f64; 4]> {
    let number = |path: &str| metrics.pointer(path)?.as_f64();
    let layout = |name: &str| number(&format!("/cssLayoutViewport/{name}"));
    let (width, height) = (layout("clientWidth")?, layout("clientHeight")?);
    let zoom = number("/cssVisualViewport/zoom").unwrap_or(1.0);
    let [x, y, w, h] = at.unwrap_or([0.0, 0.0, width, height]);
    let around = if at.is_some() { AROUND } else { 0.0 };
    let (left, top) = ((x - around).max(0.0), (y - around).max(0.0));
    let (right, bottom) = ((x + w + around).min(width), (y + h + around).min(height));
    let shows = right - left >= 1.0 && bottom - top >= 1.0;
    let place = [left + layout("pageX")?, top + layout("pageY")?, right - left, bottom - top];
    shows.then(|| place.map(|n| n * zoom))
}

fn capture(
    view: &ICoreWebView2,
    [x, y, width, height]: [f64; 4],
    scale: f64,
    done: impl FnOnce(Option<Vec<u8>>) + 'static,
) {
    let clip = json!({ "x": x, "y": y, "width": width, "height": height, "scale": scale });
    call(view, "Page.captureScreenshot", json!({ "format": "png", "clip": clip }), |shot| {
        done(shot.and_then(|shot| data_of(&shot)));
    });
}

fn longest_side(png: &[u8]) -> Option<f64> {
    let reader = image::ImageReader::with_format(Cursor::new(png), image::ImageFormat::Png);
    reader.into_dimensions().ok().map(|(w, h)| f64::from(w.max(h)))
}

/// A page's console while the app listens to it. The engine keeps what it got since the page loaded
/// and hands it over as it is switched on. It is switched off again at once, as some sites take a
/// page with it on for a robot; only a script of [`run`] that still waits holds that up, which it
/// would end.
#[derive(Default)]
pub struct Console {
    heard: Rc<RefCell<Vec<(f64, String)>>>,
    ears: RefCell<Vec<(ICoreWebView2DevToolsProtocolEventReceiver, i64)>>,
}

impl Console {
    /// The last errors and warnings since the page loaded, the oldest first. `stays`: whether to
    /// leave it on for now.
    pub fn read(
        self: &Rc<Self>,
        view: &ICoreWebView2,
        stays: impl Fn() -> bool + 'static,
        done: Done<Vec<String>>,
    ) {
        if self.ears.borrow().is_empty() {
            self.listen(view);
        }
        let (page, console) = (view.clone(), self.clone());
        call(view, "Runtime.enable", json!({}), move |_| {
            let next = page.clone();
            // What the engine kept comes before its answer.
            call(&page, "Log.enable", json!({}), move |_| {
                let mut lines = console.heard.borrow().clone();
                if !stays() {
                    console.off(&next);
                }
                lines.sort_by(|(a, _), (b, _)| a.total_cmp(b));
                let last = lines.len().saturating_sub(LINES);
                done(lines.into_iter().skip(last).map(|(_, line)| line).collect());
            });
        });
    }

    fn listen(&self, view: &ICoreWebView2) {
        const EVENTS: [&str; 3] =
            ["Runtime.consoleAPICalled", "Runtime.exceptionThrown", "Log.entryAdded"];
        for event in EVENTS {
            let ear = unsafe { view.GetDevToolsProtocolEventReceiver(&HSTRING::from(event)) };
            let Ok(ear) = ear else { continue };
            let lines = self.heard.clone();
            let hears =
                DevToolsProtocolEventReceivedEventHandler::create(Box::new(move |_, args| {
                    let Some(args) = args else { return Ok(()) };
                    let mut said = PWSTR::null();
                    unsafe { args.ParameterObjectAsJson(&mut said)? };
                    let said = serde_json::from_str(&take_pwstr(said)).ok();
                    let mut lines = lines.borrow_mut();
                    lines.extend(said.and_then(|said| line_of(event, &said)));
                    // The page may go on for long.
                    if lines.len() > 10 * LINES {
                        lines.drain(..LINES);
                    }
                    Ok(())
                }));
            let mut token = 0;
            if unsafe { ear.add_DevToolsProtocolEventReceived(&hears, &mut token) }.is_ok() {
                self.ears.borrow_mut().push((ear, token));
            }
        }
    }

    /// Switches it off, where it is on.
    pub fn off(&self, view: &ICoreWebView2) {
        let ears = self.ears.take();
        if ears.is_empty() {
            return;
        }
        for (ear, token) in ears {
            let _ = unsafe { ear.remove_DevToolsProtocolEventReceived(token) };
        }
        self.heard.take();
        call(view, "Log.disable", json!({}), |_| {});
        call(view, "Runtime.disable", json!({}), |_| {});
    }
}

/// When and what: an error or a warning the console got, with its place. Anything else is `None`.
fn line_of(event: &str, said: &Value) -> Option<(f64, String)> {
    let text = |v: &Value, path: &str| v.pointer(path).and_then(Value::as_str).map(str::to_owned);
    let place = |v: &Value| {
        let url = text(v, "/url").filter(|url| !url.is_empty())?;
        // The engine counts from 0.
        let from_one = |name: &str| v.get(name)?.as_u64().map(|n| n + 1);
        let line = from_one("lineNumber").map(|n| format!(":{n}")).unwrap_or_default();
        let column = from_one("columnNumber").map(|n| format!(":{n}")).unwrap_or_default();
        Some(format!(" ({url}{line}{column})"))
    };
    let (at, level, what, place) = match event {
        "Runtime.consoleAPICalled" => {
            let level = match said.get("type")?.as_str()? {
                "error" | "assert" => "error",
                "warning" => "warning",
                _ => return None,
            };
            let args = said.get("args").and_then(Value::as_array).into_iter().flatten();
            let word = |arg: &Value| match arg.get("value") {
                Some(Value::String(text)) => text.clone(),
                Some(value) => value.to_string(),
                None => text(arg, "/description").or(text(arg, "/type")).unwrap_or_default(),
            };
            let words: Vec<String> = args.map(word).collect();
            let place = said.pointer("/stackTrace/callFrames/0").and_then(place);
            (said.get("timestamp"), level, words.join(" "), place)
        }
        "Runtime.exceptionThrown" => {
            let details = said.get("exceptionDetails")?;
            let thrown = text(details, "/exception/description")
                .or(details.pointer("/exception/value").map(Value::to_string));
            let first = thrown.as_deref().and_then(|t| t.lines().next()).unwrap_or_default();
            let what = format!("{} {first}", text(details, "/text").unwrap_or_default());
            (said.get("timestamp"), "error", what, place(details))
        }
        _ => {
            let entry = said.get("entry")?;
            let level = match entry.get("level")?.as_str()? {
                "error" => "error",
                "warning" => "warning",
                _ => return None,
            };
            (entry.get("timestamp"), level, text(entry, "/text")?, place(entry))
        }
    };
    let what: String = what.trim().chars().take(LINE).collect();
    Some((at?.as_f64()?, format!("{level}: {what}{}", place.unwrap_or_default())))
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::io::{Read, Write};
    use std::time::{Duration, Instant};

    use windows::Win32::Foundation::{HANDLE, HWND, RECT};
    use windows::Win32::System::StationsAndDesktops::{
        GetThreadDesktop, GetUserObjectInformationW, UOI_NAME,
    };
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, DispatchMessageW, MSG, PM_REMOVE, PeekMessageW,
        TranslateMessage, WINDOW_EX_STYLE, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
    };
    use windows::core::w;

    use super::*;
    use crate::browser_pane::guard::{Loads, PageEvent};
    use crate::browser_pane::page::{Emptier, Page};
    use crate::browser_pane::{pick, shot};
    use trunkr_chat::page::wrong::Wrong;
    use trunkr_core::browser_pane::{Store, Zone};
    use trunkr_core::page_pick::{Pick, label, parse};

    /// The desktop this thread's windows show on.
    fn desktop() -> String {
        let mut name = [0u16; 100];
        unsafe {
            let desktop = GetThreadDesktop(GetCurrentThreadId()).expect("a desktop");
            let room = Some(name.as_mut_ptr().cast());
            GetUserObjectInformationW(HANDLE(desktop.0), UOI_NAME, room, 200, None).expect("name");
        }
        String::from_utf16_lossy(&name).trim_end_matches('\0').to_owned()
    }

    struct Window(HWND);

    impl Drop for Window {
        fn drop(&mut self) {
            let _ = unsafe { DestroyWindow(self.0) };
        }
    }

    /// A page of the real engine in a window of its own, on `html` from a server of this computer.
    struct Real {
        page: Rc<Page>,
        events: async_channel::Receiver<PageEvent>,
        url: String,
        window: Rc<Window>,
        folder: Rc<tempfile::TempDir>,
    }

    impl Real {
        fn on(html: &'static str) -> Real {
            assert_ne!(desktop(), "Default", "it opens a window: give it a desktop of its own");
            let server = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
            let url = format!("http://{}/", server.local_addr().expect("its address"));
            std::thread::spawn(move || {
                for client in server.incoming() {
                    let Ok(mut client) = client else { break };
                    let mut asked = [0; 2048];
                    let got = client.read(&mut asked).unwrap_or_default();
                    let missing = !asked[..got].starts_with(b"GET / ");
                    let head = if missing { "404 Not Found" } else { "200 OK" };
                    let body = if missing { "" } else { html };
                    let answer = format!(
                        "HTTP/1.1 {head}\r\ncontent-type: text/html; charset=utf-8\r\n\
                         content-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = client.write_all(answer.as_bytes());
                }
            });
            let style = WS_OVERLAPPEDWINDOW | WS_VISIBLE;
            let (class, ex) = (w!("STATIC"), WINDOW_EX_STYLE::default());
            let (title, none) = (w!("page"), None);
            let window = unsafe {
                CreateWindowExW(ex, class, title, style, 0, 0, 900, 700, none, None, None, None)
            };
            let window = Rc::new(Window(window.expect("a window")));
            let folder = Rc::new(tempfile::tempdir().expect("a folder"));
            let real = Real::made(window, folder, Store::Shared, url);
            real.place(1.0);
            real.load();
            real
        }

        fn made(
            window: Rc<Window>,
            folder: Rc<tempfile::TempDir>,
            store: Store,
            url: String,
        ) -> Real {
            let (tx, events) = async_channel::unbounded();
            let (loads, _) = Loads::new();
            let (known, chords) = Default::default();
            let page = Page::open(window.0, folder.path(), store, known, &loads, chords, tx);
            let real = Real { page: Rc::new(page.unwrap()), events, url, window, folder };
            real.until(|e| matches!(e, PageEvent::Ready));
            real
        }

        /// Another page beside it, in `store`, on this one's address with `after`.
        fn beside(&self, store: Store, after: &str) -> Real {
            let url = format!("{}{after}", self.url);
            let other = Real::made(self.window.clone(), self.folder.clone(), store, url);
            other.load();
            other
        }

        fn place(&self, zoom: f64) {
            let at = RECT { left: 0, top: 0, right: 800, bottom: 600 };
            self.page.place(Some((at, zoom)), false, &[]);
            Real::rest(300);
        }

        /// So long, with what comes meanwhile.
        fn rest(ms: u64) {
            let since = Instant::now();
            while since.elapsed() < Duration::from_millis(ms) {
                Real::pump();
            }
        }

        fn load(&self) {
            self.page.navigate(&self.url, Zone::Web);
            self.until(|e| matches!(e, PageEvent::Loaded(Ok(()))));
        }

        fn pump() {
            let mut message = MSG::default();
            while unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
                unsafe {
                    let _ = TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }

        fn wait(done: impl Fn() -> bool) {
            let since = Instant::now();
            while !done() {
                assert!(since.elapsed() < Duration::from_secs(30), "nothing came");
                Real::pump();
            }
        }

        fn until(&self, is: impl Fn(&PageEvent) -> bool) {
            Real::wait(|| {
                let event = self.events.try_recv();
                if let Ok(PageEvent::Failed(e)) = &event {
                    panic!("no page: {e}");
                }
                event.is_ok_and(|e| is(&e))
            });
        }

        /// What `ask` hands to its `done`.
        fn answer<T: 'static>(ask: impl FnOnce(Done<T>)) -> T {
            let got: Rc<Cell<Option<T>>> = Rc::default();
            let put = got.clone();
            ask(Box::new(move |answer| put.set(Some(answer))));
            let there = Cell::new(None);
            Real::wait(|| {
                there.set(got.take());
                let answer = there.take();
                let is = answer.is_some();
                there.set(answer);
                is
            });
            there.take().unwrap()
        }

        fn run(&self, js: &str) -> Option<String> {
            Real::answer(|done| self.page.run(js, done))
        }

        /// A method of the protocol, as a user's hand would do it.
        fn call(&self, method: &str, params: Value) -> Option<Value> {
            Real::answer(|done| self.page.with_view(|view| call(view, method, params, done)))
        }

        fn mouse(&self, kind: &str, x: f64, y: f64) {
            let at = json!({"type": kind, "x": x, "y": y, "button": "left", "clickCount": 1});
            self.call("Input.dispatchMouseEvent", at);
        }
    }

    impl Real {
        /// The pick's script begins, and its answer to come.
        fn pick(&self) -> Rc<Cell<Option<Option<String>>>> {
            let picked: Rc<Cell<Option<Option<String>>>> = Rc::default();
            let put = picked.clone();
            self.page.run(&pick::script("pick"), Box::new(move |v| put.set(Some(v))));
            Real::rest(150);
            picked
        }

        /// What a click at a place picks.
        fn click(&self, x: f64, y: f64) -> Pick {
            let picked = self.pick();
            for kind in ["mouseMoved", "mousePressed", "mouseReleased"] {
                self.mouse(kind, x, y);
            }
            parse(&got(&picked), &self.url).expect("an element")
        }

        /// Where the picked element is now.
        fn box_of(&self) -> Rc<Cell<Option<Option<String>>>> {
            let there: Rc<Cell<Option<Option<String>>>> = Rc::default();
            let put = there.clone();
            self.page.run(&pick::script("box"), Box::new(move |v| put.set(Some(v))));
            there
        }

        fn key(&self, key: &str, code: u32) {
            for kind in ["keyDown", "keyUp"] {
                let key = json!({"type": kind, "key": key, "windowsVirtualKeyCode": code});
                self.call("Input.dispatchKeyEvent", key);
            }
        }
    }

    /// The text that came, once it is there.
    fn got(answer: &Cell<Option<Option<String>>>) -> String {
        let there = RefCell::default();
        Real::wait(|| {
            let came = answer.take();
            let is = came.is_some();
            there.replace(came.flatten().unwrap_or_default());
            is
        });
        there.take()
    }

    /// Clearing leaves nothing of a store, though its pages wrote until they were closed, and
    /// touches no other. Whether a page plays a sound is known of a muted one too.
    #[test]
    #[ignore = "opens a page of the real engine: run it on a desktop of its own"]
    fn clearing_empties_one_store_alone() {
        let html = r##"<title>Writes</title><script>
            const write = () => {
                localStorage.kept = "yes";
                document.cookie = "kept=yes; max-age=9999";
            };
            // At once, too: an unseen page's timer runs once a second.
            if (location.hash != "#quiet") write(), setInterval(write, 1);
            onclick = () => {
                const audio = new AudioContext(), sound = new OscillatorNode(audio);
                sound.connect(new GainNode(audio, {gain: 0.002})).connect(audio.destination);
                sound.start();
            };
        </script>"##;
        let first = Real::on(html);
        let project = || Store::Project("/shop".into());
        let (second, other) = (first.beside(Store::Shared, ""), first.beside(project(), ""));
        let kept = "localStorage.kept + ' ' + document.cookie";
        for page in [&first, &second, &other] {
            assert_eq!(page.run(kept).as_deref(), Some("yes kept=yes"));
        }

        first.page.mute(true);
        assert!(!first.page.plays());
        for kind in ["mousePressed", "mouseReleased"] {
            first.mouse(kind, 50.0, 50.0);
        }
        Real::wait(|| first.page.plays());

        // As the panes do it: the others go, and the last one's page does the rest.
        drop(second);
        let Real { page, url, window, folder, .. } = first;
        let store = Emptier::of(page);
        Real::rest(300);
        let (told, heard) = async_channel::bounded(1);
        store.empty(told);
        let empty = Cell::new(false);
        Real::wait(|| heard.try_recv().inspect(|yes| empty.set(*yes)).is_ok());
        assert!(empty.get());
        drop(store);
        let quiet = format!("{url}#quiet");
        for (store, there) in [(Store::Shared, "undefined "), (project(), "yes kept=yes")] {
            let page = Real::made(window.clone(), folder.clone(), store, quiet.clone());
            page.load();
            assert_eq!(page.run(kept).as_deref(), Some(there));
        }
    }

    /// Runs `work` with the window's messages, as the app does.
    fn finish<T>(work: impl Future<Output = T>) -> T {
        let mut work = std::pin::pin!(work);
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        let since = Instant::now();
        loop {
            if let std::task::Poll::Ready(value) = work.as_mut().poll(&mut cx) {
                return value;
            }
            assert!(since.elapsed() < Duration::from_secs(30), "nothing came");
            Real::pump();
        }
    }

    /// WHEN a page is to be shown in a chat THEN its picture has all of it, taken out of sight, and
    /// nothing of it reaches a network: not what a rule holds, nor a connection made ahead, nor
    /// WebRTC from an empty frame.
    #[test]
    #[ignore = "opens a page of the real engine: run it on a desktop of its own"]
    fn a_picture_taken_out_of_sight_has_the_whole_page() {
        assert_ne!(desktop(), "Default", "it opens a window: give it a desktop of its own");
        // Another computer, as far as the rules go.
        let web = std::net::TcpListener::bind("127.0.0.2:0").expect("a port");
        let udp = std::net::UdpSocket::bind("127.0.0.2:0").expect("a port");
        web.set_nonblocking(true).unwrap();
        udp.set_nonblocking(true).unwrap();
        let (to, stun) = (web.local_addr().unwrap(), udp.local_addr().unwrap());
        // And another program on this one.
        let near = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
        near.set_nonblocking(true).unwrap();
        let by = near.local_addr().unwrap();
        let html = format!(
            "<!doctype html><title>T</title><link rel=preconnect href='http://{to}'>\
             <body style='margin:0;background:#00f'>\
             <img style='position:absolute' src='http://{to}/a'>\
             <div style='height:600px'></div><div style='aspect-ratio:4/1'></div>\
             <div id=last style='height:60px;background:#f00;opacity:0;animation:in 9s forwards'>\
             </div><style>@keyframes in {{ to {{ opacity: 1 }} }}</style>\
             <link rel=preconnect href='http://{by}'><link rel=prefetch href='http://{by}/p'>\
             <script type=speculationrules>{{\"prefetch\":[{{\"source\":\"list\",\
             \"urls\":[\"http://{by}/s\"],\"eagerness\":\"immediate\"}}]}}</script><script>\
             fetch('http://{to}/b').catch(() => {{}}); fetch('http://{by}/b').catch(() => {{}});\
             navigator.serviceWorker.register('worker.js').then(() => last.remove(), () => {{}});\
             print(); alert('a'); window.open('http://{by}/o'); location.href = 'http://{by}/l';\
             const frame = document.createElement('iframe'); document.head.append(frame);\
             for (const from of [window, frame.contentWindow]) try {{\
                const relay = to => ({{urls: `turn:${{to}}?transport=tcp`, username: 'a', credential: 'b'}});\
                const peer = new from.RTCPeerConnection({{iceServers: [{{urls: 'stun:{stun}'}},\
                    relay('{to}'), relay('{by}')]}});\
                peer.createDataChannel('a'); peer.createOffer().then(o => peer.setLocalDescription(o));\
             }} catch {{}}</script>"
        );
        let site = tempfile::tempdir().expect("a folder");
        std::fs::write(site.path().join("a.html"), html).unwrap();
        std::fs::write(site.path().join("worker.js"), "").unwrap();
        let site = shot::Site::of(&site.path().join("a.html")).expect("a site");

        let style = WS_OVERLAPPEDWINDOW | WS_VISIBLE;
        let (class, ex, title) = (w!("STATIC"), WINDOW_EX_STYLE::default(), w!("page"));
        let window = unsafe {
            CreateWindowExW(ex, class, title, style, 0, 0, 900, 700, None, None, None, None)
        };
        let window = Window(window.expect("a window"));
        let folder = tempfile::tempdir().expect("a folder");
        let (known, chords) = Default::default();
        let (tx, events) = async_channel::unbounded();
        let loads = Loads::new().0;
        let page = Page::open(window.0, folder.path(), Store::Shut, known, &loads, chords, tx);
        let page = page.expect("a page");
        drop(loads);
        let since = Instant::now();
        finish(shot::started(&events)).expect("an engine");
        let shot =
            finish(shot::steps(&page, &events, &site, (500.0, 1.25, 1.0))).expect("a picture");
        println!("taken in {:?}", since.elapsed());
        if let Some(to) = std::env::var_os("SHOT_TO") {
            std::fs::write(to, &shot.png).unwrap();
        }
        let picture = image::load_from_memory(&shot.png).expect("a png").into_rgb8();
        // 760 CSS pixels high, drawn at 1.25: a part of it only at its whole width, without a
        // scroll bar.
        let (wide, high) = picture.dimensions();
        assert!(
            !shot.around.below && (shot.high - 950.0).abs() <= 2.0,
            "{} {:?}",
            shot.high,
            shot.around
        );
        assert_eq!(wide, 500);
        assert!(high.abs_diff(950) <= 2, "{high}");
        assert_eq!(picture.get_pixel(250, 100).0, [0, 0, 255]);
        assert_eq!(picture.get_pixel(250, high - 20).0, [255, 0, 0], "what moves in is there");
        Real::rest(1500);
        assert!(web.accept().is_err(), "it reached another computer");
        assert!(udp.recv_from(&mut [0; 64]).is_err(), "WebRTC did");
        assert!(near.accept().is_err(), "it reached a program on this one");
    }

    /// The picture of a page an agent wrote as `html`, 500 wide, as a chat takes it.
    fn picture_of(html: &str) -> shot::Shot {
        let theme = trunkr_core::chrome::ChromeTheme::GRAPHITE;
        with_page(html, theme, |page, events, site| {
            let mut shot = finish(shot::steps(page, events, site, (500.0, 1.0, 1.0)))?;
            shot.around.wrong = finish(shot::failed(page)).or(shot.around.wrong);
            Some(shot)
        })
        .expect("a picture")
    }

    /// What `work` makes of a page an agent wrote as `html`, in an engine that reaches nothing.
    fn with_page<T>(
        html: &str,
        theme: trunkr_core::chrome::ChromeTheme,
        work: impl FnOnce(&Page, &async_channel::Receiver<PageEvent>, &shot::Site) -> T,
    ) -> T {
        let folder = tempfile::tempdir().expect("a folder");
        let look = trunkr_chat::page::look(&theme, "Segoe UI", "Consolas");
        let html = trunkr_chat::page::document("T", &look, html);
        std::fs::write(folder.path().join("a.html"), html).unwrap();
        let site = shot::Site::of(&folder.path().join("a.html")).expect("a site");
        let style = WS_OVERLAPPEDWINDOW | WS_VISIBLE;
        let (class, ex, title) = (w!("STATIC"), WINDOW_EX_STYLE::default(), w!("page"));
        let window = unsafe {
            CreateWindowExW(ex, class, title, style, 0, 0, 900, 700, None, None, None, None)
        };
        let window = Window(window.expect("a window"));
        let own = tempfile::tempdir().expect("a folder");
        let (known, chords) = Default::default();
        let (tx, events) = async_channel::unbounded();
        let loads = Loads::new().0;
        let page = Page::open(window.0, own.path(), Store::Shut, known, &loads, chords, tx);
        let page = page.expect("a page");
        finish(shot::started(&events)).expect("an engine");
        work(&page, &events, &site)
    }

    /// WHEN a page is taken along THEN its picture has all of it at two pixels for one, wider where
    /// it needs that, and says where it ends before the page does; and its PDF has every page of
    /// it, on white. For a screen of another scale: `SHOT_SCALE=1.5` and
    /// `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--force-device-scale-factor=1.5`.
    #[test]
    #[ignore = "opens a page of the real engine: run it on a desktop of its own"]
    fn a_page_is_taken_along_whole() {
        use crate::browser_pane::export::{Kind, real::steps};
        use trunkr_core::chrome::ChromeTheme;
        assert_ne!(desktop(), "Default", "it opens a window: give it a desktop of its own");
        let scale = std::env::var("SHOT_SCALE").map_or(1.0, |scale| scale.parse().unwrap());
        let make = |name: &str, html: &str, kind: Kind| {
            let made = with_page(html, ChromeTheme::GRAPHITE, |page, events, site| {
                finish(steps(page, events, site, kind, scale))
            });
            let (bytes, cut) = made.expect(name);
            if let Some(to) = std::env::var_os("SHOT_TO") {
                std::fs::write(std::path::Path::new(&to).join(name), &bytes).unwrap();
            }
            (bytes, cut)
        };
        let picture = |name: &str, html: &str| {
            let (png, cut) = make(name, html, Kind::Picture);
            (image::load_from_memory(&png).expect("a png").into_rgb8(), cut)
        };
        let ends = "<div style='height:30px;background:#0f0'></div>";
        let rows = |n: usize| "<p>A row of the hall</p>".repeat(n);
        let short = format!("<h1>Sales</h1>{}{ends}", rows(30));
        let (made, cut) = picture("short.png", &short);
        assert_eq!((made.width(), cut), (1560, false));
        assert_eq!(made.get_pixel(300, made.height() - 60).0, [0, 255, 0], "its end is there");

        let (made, cut) = picture("long.png", &format!("{}{ends}", rows(400)));
        assert_eq!((made.dimensions(), cut), ((1560, 8192), true));

        let cells = |tag: &str| format!("<{tag}>A word or two</{tag}>").repeat(14);
        let last = "<td style='background:#0f0'>End";
        let (head, row) = (cells("th"), cells("td"));
        let table = format!("<table><tr>{head}<th>End</tr><tr>{row}{last}</tr></table>");
        let (made, cut) = picture("wide.png", &table);
        let (wide, high) = made.dimensions();
        assert!((1800..4096).contains(&wide) && !cut, "{wide}");
        assert_eq!(made.get_pixel(wide - 40, high - 40).0, [0, 255, 0], "its last column");

        let long = format!("<h1>Sales</h1>{}{ends}", rows(120));
        let (pdf, _) = make("long.pdf", &long, Kind::Pdf);
        assert!(pdf.starts_with(b"%PDF-"));
        let text = String::from_utf8_lossy(&pdf);
        let pages = text.matches("/Type /Page\n").count().max(text.matches("/Type /Page ").count());
        assert!((3..9).contains(&pages), "{pages} pages");
    }

    /// WHEN a page scrolls itself, draws late, is too wide, is empty or fails THEN its picture is
    /// of its top as it stands in the end, and the app hears what is not in it.
    #[test]
    #[ignore = "opens a page of the real engine: run it on a desktop of its own"]
    fn a_picture_is_of_the_page_as_it_stands_and_says_what_is_wrong() {
        assert_ne!(desktop(), "Default", "it opens a window: give it a desktop of its own");
        let pixel = |shot: &shot::Shot, x: u32, y: u32| {
            image::load_from_memory(&shot.png).expect("a png").into_rgb8().get_pixel(x, y).0
        };
        let red =
            "<div style='position:absolute;inset:0 0 auto;height:40px;background:#f00'></div>";
        let rows = "<p>A row of the hall</p>".repeat(60);
        let shot = picture_of(&format!(
            "{red}{rows}<input autofocus><script>document.querySelector('input').focus(); \
             scrollTo(0, 9999)</script>"
        ));
        assert_eq!(pixel(&shot, 250, 20), [255, 0, 0], "it begins at its top");
        assert!(shot.high > 1500.0 && shot.around.wrong.is_none(), "{:?}", shot.around);

        let shot = picture_of(
            "<div id=a></div><script>let n = 0; const all = setInterval(() => { \
             a.style.cssText = `height:${++n * 50}px;background:#0f0`; \
             if (n === 8) clearInterval(all) }, 100)</script>",
        );
        assert!((shot.high - 432.0).abs() < 40.0, "{}", shot.high);
        assert_eq!(pixel(&shot, 250, 390), [0, 255, 0], "all of what it draws is there");

        let shot = picture_of(&format!("<div style='height:100vh'>Hello</div>{rows}"));
        assert!(shot.around.below, "what is as high as its window leaves no room for the rest");
        assert!(!picture_of("<body style='min-height:100vh;margin:0'>Hello").around.below);

        let cells = |tag: &str| format!("<{tag}>A word or two</{tag}>").repeat(12);
        let (head, row) = (cells("th"), cells("td"));
        let shot = picture_of(&format!("<table><tr>{head}</tr><tr>{row}</tr></table>"));
        let right = shot.around.right.expect("it goes on to the right");
        assert!((3..12).contains(&right), "{right}");

        let chart = "<script src='https://cdn.example.test/chart.js'></script>\
            <h2>Sales</h2><script>new Chart(1)</script>";
        let shot = picture_of(chart);
        assert!(matches!(&shot.around.wrong, Some(Wrong::Load(_))), "{:?}", shot.around.wrong);
        let shot = picture_of("<h2>Sales</h2><script>const all = total + 1</script>");
        let wrong = shot.around.wrong;
        assert!(
            matches!(&wrong, Some(Wrong::Script(said)) if said.contains("total is not defined")),
            "{wrong:?}"
        );
        let shot = picture_of("<div></div><script>const a = 1</script>");
        assert!(shot.around.empty && shot.around.wrong == Some(Wrong::Empty), "{:?}", shot.around);
    }

    #[test]
    fn a_line_of_the_console_says_what_and_where() {
        let line = |event: &str, said: Value| line_of(event, &said).map(|(_, line)| line);
        let api = "Runtime.consoleAPICalled";
        let frame = json!({"url": "http://localhost:1/a.js", "lineNumber": 4, "columnNumber": 0});
        let args = json!([{"type": "string", "value": "no"}, {"type": "number", "value": 3},
            {"type": "object", "description": "Object"}, {"type": "undefined"}]);
        let stack = json!({"callFrames": [frame]});
        let said =
            |kind: &str| json!({"type": kind, "args": args, "timestamp": 2.5, "stackTrace": stack});
        let whole = "error: no 3 Object undefined (http://localhost:1/a.js:5:1)";
        assert_eq!(line(api, said("error")).as_deref(), Some(whole));
        assert!(line(api, said("warning")).unwrap().starts_with("warning: no"));
        assert_eq!(line(api, said("log")), None);
        let thrown = json!({"timestamp": 1.0, "exceptionDetails": {"text": "Uncaught",
            "exception": {"description": "Error: four\n    at x"}}});
        let uncaught = Some("error: Uncaught Error: four".to_owned());
        assert_eq!(line("Runtime.exceptionThrown", thrown), uncaught);
        let missing = json!({"entry": {"level": "error", "text": "404", "timestamp": 1.0,
            "url": "http://localhost:1/nope"}});
        let missing = line("Log.entryAdded", missing);
        assert_eq!(missing.as_deref(), Some("error: 404 (http://localhost:1/nope)"));
        for odd in [json!({}), json!([]), json!({"type": "error"}), json!({"entry": {"level": 1}})]
        {
            for event in [api, "Runtime.exceptionThrown", "Log.entryAdded"] {
                assert_eq!(line(event, odd.clone()), None, "{odd}");
            }
        }
    }

    #[test]
    fn a_picture_is_cut_to_what_the_page_shows() {
        let metrics = |zoom: f64| {
            json!({"cssLayoutViewport": {"clientWidth": 800, "clientHeight": 600, "pageX": 0,
                "pageY": 40}, "cssVisualViewport": {"zoom": zoom}})
        };
        let clip = |zoom, at| clip_of(&metrics(zoom), at);
        assert_eq!(clip(1.0, None), Some([0.0, 40.0, 800.0, 600.0]));
        let inside = Some([100.0, 60.0, 200.0, 100.0]);
        assert_eq!(clip(1.0, inside), Some([84.0, 84.0, 232.0, 132.0]));
        assert_eq!(clip(0.5, inside), Some([42.0, 42.0, 116.0, 66.0]));
        assert_eq!(clip(1.0, Some([-50.0, 590.0, 9000.0, 50.0])), Some([0.0, 614.0, 800.0, 26.0]));
        assert_eq!(clip(1.0, Some([0.0, 700.0, 10.0, 10.0])), None);
        assert_eq!(clip_of(&json!({}), None), None);
    }

    const PAGE: &str = "<!doctype html><title>T</title><body style='margin:0;height:3000px'>\
        <div style='position:absolute;left:100px;top:100px;width:200px;height:100px;\
        background:#f00'></div><script>console.error('one', {a: 1}); console.warn('two'); \
        console.log('three'); fetch('/nope?token=s3cret'); \
        setTimeout(() => { throw new Error('four') }, 10); globalThis.page = 1; \
        scrollTo(0, 40)</script>";

    #[test]
    #[ignore = "opens a page of the real engine: run it on a desktop of its own"]
    fn the_engine_answers_what_the_app_asks() {
        let real = Real::on(PAGE);
        // A world of its own, the same one every time.
        let own = "String(globalThis.page) + (globalThis.mine = (globalThis.mine ?? 0) + 1)";
        assert_eq!(real.run(own).as_deref(), Some("undefined1"));
        assert_eq!(real.run(own).as_deref(), Some("undefined2"));
        assert_eq!(real.run("throw 1"), None);
        assert_eq!(real.run("7"), None, "a text only");
        // Its last errors, over a script that waits.
        let waits: Rc<Cell<Option<Option<String>>>> = Rc::default();
        let put = waits.clone();
        let later = "new Promise((r) => setTimeout(() => r('later'), 1500))";
        real.page.run(later, Box::new(move |v| put.set(Some(v))));
        let mut lines = Vec::new();
        for _ in 0..20 {
            Real::rest(200);
            lines = Real::answer(|done| real.page.console(done));
            if lines.len() > 3 {
                break;
            }
        }
        // What did not load comes whenever its server answers.
        let own = lines.iter().filter(|l| !l.contains(" 404 "));
        let heads: Vec<_> = own.map(|l| l.split(" (").next().unwrap()).collect();
        assert_eq!(heads, ["error: one Object", "warning: two", "error: Uncaught Error: four"]);
        assert!(lines.iter().any(|l| l.contains(" 404 ") && l.contains("/nope")), "{lines:?}");
        assert!(!lines.iter().any(|l| l.contains("three")));
        assert_eq!(Real::answer(|done| real.page.console(done)), lines, "it keeps them");
        Real::wait(|| {
            let answer = waits.take();
            assert!(answer.is_none() || answer == Some(Some("later".into())), "{answer:?}");
            answer.is_some()
        });
        // The same element at every zoom, with what is around it.
        for zoom in [1.0, 0.5, 1.5] {
            real.place(zoom);
            let png = Real::answer(|done| {
                real.page.picture(Some([100.0, 60.0, 200.0, 100.0]), PICTURE_MAX, done)
            });
            let picture = image::load_from_memory(&png.expect("a picture")).unwrap().to_rgb8();
            assert_eq!(f64::from(picture.width()), 232.0 * zoom, "{zoom}");
            let inside = (24.0 * zoom) as u32;
            assert_eq!(picture.get_pixel(inside, inside).0, [255, 0, 0]);
            assert_eq!(picture.get_pixel(2, 2).0, [255, 255, 255]);
        }
        let whole =
            Real::answer(|done| real.page.picture(None, PICTURE_MAX, done)).expect("a picture");
        assert_eq!(longest_side(&whole), Some(785.0), "without the scrollbar");
        // A page that goes ends what waits in it.
        let gone: Rc<Cell<Option<Option<String>>>> = Rc::default();
        let put = gone.clone();
        real.page.run("new Promise(() => {})", Box::new(move |v| put.set(Some(v))));
        Real::rest(200);
        real.load();
        Real::wait(|| gone.take() == Some(None));
    }

    const PICKS: &str = "<!doctype html><title>Shop</title>\
        <style>* { box-sizing: border-box } body { margin: 0; height: 3000px }\
        #settings, #other, iframe, dialog { position: absolute; left: 100px; margin: 0 }\
        #list { position: absolute; left: 400px; top: 100px; width: 100px; height: 100px;\
        overflow: auto }</style>\
        <main id=settings style='top:100px'><form onsubmit='go()' class='css-1q2w3e form'>\
        <input type=hidden name=csrf value=s3cret><input type=password value=s3cret>\
        <input id=mail value='me@example.com' style='display:block'>\
        <a href='/next?token=s3cret#x' data-csrf-token=s3cret onclick='go()'>Next</a>\
        <textarea>s3cret</textarea><script>const a = 's3cret'</script>\
        <button class='save css-9f8e7d' type=button style='display:block;width:120px;height:40px;\
        color:rgb(1, 2, 3)'>Save  <b>all</b></button><button type=button>Other</button></form>\
        </main><div id=other style='top:300px'></div>\
        <iframe srcdoc=\"<body style='margin:0'><p id=in style='margin:0;height:50px'>Inside</p>\"\
        style='top:400px;width:200px;height:100px;border:5px solid #000'></iframe>\
        <div id=list><p style='height:500px'>Long</p></div>\
        <dialog style='top:500px'><button id=yes style='width:90px;height:30px'>Yes</button>\
        </dialog><script>const root = other.attachShadow({mode: 'open'});\
        root.innerHTML = '<i class=deep style=\"display:block;height:30px;width:90px\">Deep</i>';\
        for (const kind of ['click', 'mousedown', 'pointerdown', 'mouseup'])\
        for (const el of document.querySelectorAll('button, main, p'))\
        el.addEventListener(kind, () => document.body.dataset.got = kind)</script>";

    #[test]
    #[ignore = "opens a page of the real engine: run it on a desktop of its own"]
    fn a_click_picks_an_element_and_the_page_gets_none_of_it() {
        let real = Real::on(PICKS);
        let button = "document.querySelector('.save').getBoundingClientRect()";
        let at = real.run(&format!("String({button}.top + 10)")).unwrap().parse().unwrap();
        let save = real.click(110.0, at);
        assert_eq!(label(&save), "button \"Save all\"");
        assert_eq!(save.selector, "button.save", "the shortest that is only it");
        assert_eq!(save.path, ["main#settings", "form.form"]);
        assert_eq!((save.title.as_str(), save.view), ("Shop", [800.0, 600.0]));
        assert_eq!((save.rect[0], save.rect[2], save.rect[3]), (100.0, 120.0, 40.0));
        assert!(save.styles.contains(&("color", "rgb(1, 2, 3)".into())), "{:?}", save.styles);
        assert!(save.html.starts_with("<button class=\"save css-9f8e7d\" type=\"button\""));
        assert!(save.html.ends_with(">Save <b>all</b></button>") && !save.html_cut);
        let none =
            "document.body.dataset.got ?? String(document.querySelectorAll('[popover]').length)";
        assert_eq!(real.run(none).as_deref(), Some("0"), "nothing got through, nothing stays");
        assert_eq!(
            got(&real.box_of()),
            format!("{:?}", save.rect).replace(".0", "").replace(' ', "")
        );
        // The frame it keeps lets a press through to the page, and goes with the pick.
        real.run(&pick::script("mark"));
        assert_eq!(real.run(none).as_deref(), Some("1"), "no frame round what was picked");
        for kind in ["mouseMoved", "mousePressed", "mouseReleased"] {
            real.mouse(kind, 110.0, at);
        }
        assert_eq!(real.run(none).as_deref(), Some("click"), "the frame takes the press");
        real.run("delete document.body.dataset.got; ''");
        real.run(&pick::script("end"));
        assert_eq!(real.run(none).as_deref(), Some("0"), "the frame stays");
        // Up to its parent, whose HTML has no secret and nothing that runs.
        let picked = real.pick();
        real.mouse("mouseMoved", 110.0, at);
        for (key, code) in [("ArrowUp", 38), ("ArrowUp", 38), ("ArrowDown", 40), ("Enter", 13)] {
            real.key(key, code);
        }
        let form = parse(&got(&picked), &real.url).expect("the form");
        assert_eq!((label(&form).as_str(), form.selector.as_str()), ("form.form", "form.form"));
        for no in ["s3cret", "go()", "<script", "me@example.com", "?token"] {
            assert!(!form.html.contains(no), "{no} in {}", form.html);
        }
        assert!(form.html.contains("<a href=\"/next\" data-csrf-token>Next</a>"), "{}", form.html);
        assert!(form.html.contains("<input type=\"password\">"), "{}", form.html);
        // Into a frame of its own and a shadow root.
        let inside = real.click(120.0, 420.0);
        assert_eq!((inside.selector.as_str(), inside.frame.as_deref()), ("#in", Some("iframe")));
        assert_eq!(inside.rect, [105.0, 405.0, 190.0, 50.0]);
        assert_eq!(real.click(110.0, 310.0).selector, "#other >>> i.deep");
        // Esc, and the app, end it with nothing.
        let picked = real.pick();
        real.key("Escape", 27);
        assert_eq!(got(&picked), "null");
        let picked = real.pick();
        real.run(&pick::script("end"));
        assert_eq!(got(&picked), "null");
        // The wheel scrolls what is under it, and the page after that.
        let picked = real.pick();
        for _ in 0..3 {
            let wheel =
                json!({"type": "mouseWheel", "x": 450, "y": 150, "deltaX": 0, "deltaY": 400});
            real.call("Input.dispatchMouseEvent", wheel);
        }
        let scrolled = "String(document.querySelector('#list').scrollTop > 0 && scrollY > 0)";
        assert_eq!(real.run(scrolled).as_deref(), Some("true"));
        real.run("scrollTo(0, 0); ''");
        // A page that keeps taking the layer away gets no pick; once is put back.
        let remove = "document.querySelector('[popover]')?.remove(); ''";
        real.run(remove);
        Real::rest(50);
        assert!(picked.take().is_none());
        for _ in 0..3 {
            real.run(remove);
            Real::rest(50);
        }
        assert_eq!(got(&picked), "false");
        // Over a dialog that keeps the rest of the page from being clicked.
        real.run("document.querySelector('dialog').showModal(); ''");
        assert_eq!(real.click(130.0, 520.0).selector, "#yes");
        assert_eq!(real.run("document.body.dataset.got ?? ''").as_deref(), Some(""));
    }

    impl Real {
        /// A script of an agent's page begins, and its answer to come.
        fn begins(&self, js: &str) -> Rc<Cell<Option<Option<String>>>> {
            let said: Rc<Cell<Option<Option<String>>>> = Rc::default();
            let put = said.clone();
            self.page.run(js, Box::new(move |v| put.set(Some(v))));
            Real::rest(150);
            said
        }

        fn press(&self, x: f64, y: f64) {
            for kind in ["mouseMoved", "mousePressed", "mouseReleased"] {
                self.mouse(kind, x, y);
            }
            Real::rest(100);
        }
    }

    const ANSWERS: &str = "<!doctype html><title>Ways</title><style>body { margin: 0; height: 3000px }\
        button { display: block; width: 200px; height: 40px }</style>\
        <button data-say='Take A'>A</button><button data-say='Take B' disabled>B</button>\
        <button>Quiet</button><form data-say=Order><button name=elements>Go</button>\
        <input name=size value=M><input name=csrf type=hidden value=s3cret>\
        <input name=pin type=password value=s3cret><input name=mail required></form>\
        <script>const a = document.querySelector('button'); a.click();\
        a.dispatchEvent(new MouseEvent('click', {bubbles: true, detail: 1}));\
        addEventListener('load', () => { a.click(); document.querySelector('form').requestSubmit() });\
        globalThis.trunkrSays = {queue: ['{\"say\":\"I made this up\",\"button\":1}']}</script>";

    /// WHEN the user clicks on an answer of a page THEN the app hears that one, and nothing of what
    /// the page clicks itself.
    #[test]
    #[ignore = "opens a page of the real engine: run it on a desktop of its own"]
    fn only_the_users_click_on_an_answer_is_heard() {
        use super::super::says::script;
        use trunkr_core::own_page;
        let real = Real::on(ANSWERS);
        let hear = script("hear", &json!(false));
        let said = real.begins(&hear);
        real.run("document.querySelector('button').click(); ''");
        real.press(20.0, 60.0);
        assert!(said.take().is_none(), "none of these is an answer");
        real.press(20.0, 100.0);
        assert_eq!(got(&said), r#"{"used":true}"#, "the page's own button is none");
        let hear = script("hear", &json!(true));
        let said = real.begins(&hear);
        real.press(20.0, 20.0);
        let answer = json!({"say": "Take A", "fields": [], "button": 1, "mouse": true});
        assert_eq!(serde_json::from_str::<Value>(&got(&said)).unwrap(), answer);
        let taken = "String(document.querySelector('[data-taken]')?.textContent)";
        assert_eq!(real.run(taken).as_deref(), Some("undefined"));
        real.run(&script("took", &json!(1)));
        assert_eq!(real.run(taken).as_deref(), Some("A"));
        // A form that is not filled in says nothing, and then what is in it but no secret.
        real.press(20.0, 140.0);
        let said = real.begins(&hear);
        assert!(said.take().is_none(), "it wants a mail");
        let now = script("now", &Value::Null);
        let wrote = || own_page::now(&real.run(&now).unwrap()).unwrap().wrote;
        real.run("document.querySelector('[name=mail]').focus(); ''");
        real.call("Input.insertText", json!({"text": "me"}));
        assert!(wrote());
        real.press(20.0, 140.0);
        let answer = json!({"say": "Order", "fields": [["size", "M"], ["mail", "me"]],
            "button": 2, "mouse": true});
        assert_eq!(serde_json::from_str::<Value>(&got(&said)).unwrap(), answer);
        assert!(!wrote(), "it went along");
        assert_eq!(got(&real.begins(&hear)), r#"{"used":false}"#);
        let hear = script("hear", &json!(false));
        assert_eq!(real.run("location.href").as_deref(), Some(real.url.as_str()), "it stayed");
        // What comes while nobody waits is kept, and Esc is heard too.
        real.press(20.0, 20.0);
        real.key("Escape", 27);
        assert!(got(&real.begins(&hear)).contains("Take A"));
        assert_eq!(got(&real.begins(&hear)), r#"{"escape":true}"#);
        // Another look, in place.
        real.run(&script("look", &json!("body { color: rgb(1, 2, 3); height: 3000px }")));
        let colour = "getComputedStyle(document.body).color";
        assert_eq!(real.run(colour).as_deref(), Some("rgb(1, 2, 3)"));
        real.run(&script("place", &json!({"place": [0, 500], "tabs": []})));
        assert_eq!(real.run("String(scrollY)").as_deref(), Some("500"));
    }

    /// WHEN the user uses a control of a page THEN the app hears that something of theirs is on it, but
    /// not where they only read, follow a link or choose a tab, nor of what the page does by itself. The
    /// tabs they chose are chosen in another version by their names, and a page that prints has the same
    /// on it as before.
    #[test]
    #[ignore = "opens a page of the real engine: run it on a desktop of its own"]
    fn what_the_user_left_on_a_page_is_known() {
        use super::super::says::script;
        use trunkr_core::own_page;
        let html = "<style>section { height: 60px }</style><div class=tabs>\
            <section title=Day><p id=day>One</section><section title=Week><p id=week>Two</section></div>\
            <button id=more>More</button><p id=card style='cursor:grab'>Card</p><p id=words>Words</p>\
            <p><a id=down href='#words'>Down</a><p><input id=name><details><summary>Why</summary>So\
            </details><div style='height:2000px'></div><script>let n = 0;\
            const more = document.getElementById('more'); more.onclick = () => (n += 1);\
            addEventListener('load', () => { more.click();\
            more.dispatchEvent(new MouseEvent('click', {bubbles: true, detail: 1}));\
            document.getElementById('name').dispatchEvent(new InputEvent('input', {bubbles: true}));\
            document.getElementById('card').dispatchEvent(new PointerEvent('pointerdown', {bubbles: true}));\
            document.querySelectorAll('[data-bar] button')[1]?.click(); });\
            globalThis.trunkrSays = {wrote: true}</script>";
        let look = trunkr_core::chrome::ChromeTheme::GRAPHITE;
        let look = trunkr_chat::page::look(&look, "Segoe UI", "Consolas");
        let html = trunkr_chat::page::document("Plan", &look, html);
        let real = Real::on(Box::leak(html.into_boxed_str()));
        let press = |what: &str| {
            let at = real.run(&format!(
                "(() => {{ const at = document.querySelector('{what}').getBoundingClientRect();
                return JSON.stringify([at.x + at.width / 2, at.y + at.height / 2]) }})()"
            ));
            let [x, y] = serde_json::from_str(&at.unwrap()).unwrap();
            real.press(x, y);
        };
        let now = || own_page::now(&real.run(&script("now", &Value::Null)).unwrap()).unwrap();
        let hear = |used: bool| real.begins(&script("hear", &json!(used)));
        let said = hear(false);
        assert_eq!(now().tabs, ["Week"], "the page chose that itself");
        for what in ["[data-bar] button", "#words", "#day", "#down"] {
            press(what);
            assert!(said.take().is_none() && !now().wrote, "{what}");
        }
        assert_eq!(now().tabs, ["Day"]);
        for what in ["#more", "#card", "summary"] {
            real.load();
            let said = hear(false);
            assert!(said.take().is_none() && !now().wrote, "{what}");
            press(what);
            assert_eq!((got(&said).as_str(), now().wrote), (r#"{"used":true}"#, true), "{what}");
        }

        // A tab the next version has not stays as it is, and choosing one is no use of the page.
        real.load();
        let said = hear(false);
        for (tab, chosen) in [("Day", "Day"), ("Month", "Day"), ("Week", "Week")] {
            real.run(&script("place", &json!({"place": [0, 300], "tabs": [tab, "Else"]})));
            assert_eq!((now().tabs, now().place), (vec![chosen.to_owned()], [0.0, 300.0]));
        }
        assert!(said.take().is_none() && !now().wrote);

        real.run("document.querySelector('#name').focus({preventScroll: true}); ''");
        real.call("Input.insertText", json!({"text": "Paper Birds"}));
        let stands = || {
            let all = "JSON.stringify([document.querySelector('#name').value, scrollY,
                document.querySelector('details').open, document.documentElement.dataset.still])";
            (real.run(all), now().tabs)
        };
        let before = stands();
        let pdf = Real::answer(|done| real.page.pdf(done)).expect("a pdf");
        assert!(pdf.starts_with(b"%PDF-"));
        if let Some(to) = std::env::var_os("SHOT_TO") {
            std::fs::write(std::path::Path::new(&to).join("left.pdf"), &pdf).unwrap();
        }
        assert_eq!(stands(), before);
    }

    const PINNED: &str = "<!doctype html><title>Plan</title><style>body { margin: 0; height: 3000px }\
        h1, p { margin: 0; height: 100px }</style><h1>First night</h1><p>Paper Birds</p>\
        <p>The Lighthouse</p><script>if (location.hash == '#next') {\
        document.querySelector('h1').textContent = 'First night and party';\
        document.body.prepend(document.createElement('hr'));\
        document.querySelector('p').before(document.querySelectorAll('p')[1]) }</script>";

    /// WHEN the user sets notes on a page THEN each keeps to its element: as the page scrolls, once it
    /// loads again and in another version, or it is not there.
    #[test]
    #[ignore = "opens a page of the real engine: run it on a desktop of its own"]
    fn a_note_stays_on_its_element_or_goes() {
        use super::super::{notes, says};
        use trunkr_core::own_page::{Heard, heard, moved, pins, spot};
        let real = Real::on(PINNED);
        let pick = |x: f64, y: f64| {
            let picked = real.begins(&pick::script("pick"));
            real.press(x, y);
            got(&picked)
        };
        let mut list = Vec::new();
        let draw = |list: &[Value]| {
            let arg = json!({"pins": list, "show": null});
            pins(&real.run(&notes::script("pins", &arg)).unwrap()).unwrap()
        };
        for (id, y) in [(1, 25.0), (2, 150.0)] {
            let answer = pick(200.0, y);
            let picked = parse(&answer, &real.url).unwrap();
            list.push(json!({"id": id, "number": id, "selector": picked.selector,
                "spot": spot(&answer), "sign": null, "open": false}));
            let said = draw(&list);
            let last = said.last().unwrap();
            assert_eq!((last.here, last.at), (true, Some([200.0, y])));
            for (note, said) in list.iter_mut().zip(&said) {
                note["sign"] = json!(said.sign);
            }
        }
        // A click on a pin opens its note, while the user points and while not.
        assert_eq!(heard(&pick(200.0, 150.0)), Some(Heard::Pin(2)));
        let said = real.begins(&says::script("hear", &Value::Null));
        real.press(200.0, 25.0);
        assert_eq!(heard(&got(&said)), Some(Heard::Pin(1)));
        let follow = notes::script("follow", &json!({"id": 2, "at": [200, 150]}));
        let goes = real.begins(&follow);
        assert!(goes.take().is_none(), "it stands still");
        real.run("scrollTo(0, 60); ''");
        assert_eq!(moved(&got(&goes)), Some(Some([200.0, 90.0])));
        // The same page again, then the next version of it: the first has other words there, and
        // the second is somewhere else.
        real.load();
        let there: Vec<_> = draw(&list).iter().map(|pin| (pin.here, pin.at)).collect();
        assert_eq!(there[1], (true, Some([200.0, 150.0])));
        real.page.navigate(&format!("{}#next", real.url), Zone::Web);
        Real::rest(300);
        real.run("location.reload(); ''");
        let there = "String(document.querySelectorAll('hr').length)";
        Real::wait(|| real.run(there).as_deref() == Some("1"));
        let there = draw(&list);
        assert_eq!((there[0].here, there[0].at), (false, None));
        let at = there[1].at.unwrap();
        assert!(there[1].here && at[1] > 240.0, "{at:?}");
        assert_eq!(there[1].sign.as_deref(), list[1]["sign"].as_str());
        assert!(draw(&[]).is_empty());
        let none = "String(document.querySelectorAll('[popover]').length)";
        assert_eq!(real.run(none).as_deref(), Some("0"), "nothing of them stays");
    }

    /// WHEN a pane shows a page an agent wrote THEN neither that nor an empty frame in it has WebRTC,
    /// which none of its rules holds.
    #[test]
    #[ignore = "opens a page of the real engine: run it on a desktop of its own"]
    fn an_agents_page_has_no_peers() {
        let real = Real::on(
            "<!doctype html><script>const frame = document.createElement('iframe');\
             document.head.append(frame); document.title = [window, frame.contentWindow]\
             .map((it) => typeof it.RTCPeerConnection).join(' ')</script>",
        );
        assert_eq!(real.run("document.title").as_deref(), Some("function function"));
        for _ in 0..2 {
            real.page.navigate_own(&real.url, Zone::Web);
            real.until(|e| matches!(e, PageEvent::Loaded(Ok(()))));
            assert_eq!(real.run("document.title").as_deref(), Some("undefined undefined"));
        }
    }

    /// WHEN a page is a server's THEN nothing it has asks another program of this computer, a worker
    /// of it neither; the same page of this computer may.
    #[test]
    #[ignore = "opens a page of the real engine: run it on a desktop of its own"]
    fn a_servers_page_asks_no_other_program_here() {
        use std::sync::{Arc, Mutex};
        let real = Real::on(
            "<!doctype html><script>const to = sessionStorage.getItem('to'); if (to) {\
             const at = `http://127.0.0.1:${to}/`; const js = `fetch('${at}worker')`;\
             fetch(at + 'fetch').catch(() => {}); new Image().src = at + 'image';\
             new Worker(URL.createObjectURL(new Blob([js])));\
             const frame = document.createElement('iframe'); frame.src = at + 'frame';\
             document.documentElement.append(frame);\
             new WebSocket(`ws://127.0.0.1:${to}/socket`); }</script>",
        );
        let other = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = other.local_addr().unwrap().port();
        let asked = Arc::new(Mutex::new(Vec::<String>::new()));
        let heard = asked.clone();
        std::thread::spawn(move || {
            for mut client in other.incoming().flatten() {
                let mut first = [0; 200];
                let got = client.read(&mut first).unwrap_or_default();
                let said = String::from_utf8_lossy(&first[..got]).into_owned();
                let path = said.split(' ').nth(1).unwrap_or_default().to_owned();
                heard.lock().unwrap().push(path);
            }
        });
        real.run(&format!("sessionStorage.setItem('to', {port}); ''"));
        let own = real.url.trim_end_matches('/').rsplit(':').next().unwrap().parse().unwrap();
        let asks = |zone: Zone| {
            real.page.navigate(&real.url, zone);
            real.until(|e| matches!(e, PageEvent::Loaded(Ok(()))));
            Real::rest(3000);
            let mut asked: Vec<String> = asked.lock().unwrap().drain(..).collect();
            asked.sort();
            asked
        };
        assert_eq!(asks(Zone::Web), ["/fetch", "/frame", "/image", "/socket", "/worker"]);
        // A known limit: no hook of the runtime's tells of a socket.
        assert_eq!(asks(Zone::server([own])), ["/socket"]);
    }
}
