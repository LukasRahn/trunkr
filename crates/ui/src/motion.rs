//! The motion setting (`trunkr_core::motion`, #192) as a gpui global: every animation of the
//! app takes its duration and curve here. While nothing may move (Off, or System while the OS
//! asks for reduced motion) gpui's `reduce_motion` is on: each `with_animation` draws its end
//! state at once (a repeating one its first) and asks for no frame, so nothing waits on one.

use std::sync::LazyLock;
use std::time::Duration;

use std::f32::consts::TAU;

use gpui::{
    Animation, AnimationElement, AnimationExt, App, ElementId, Global, Hsla, IntoElement, Styled,
    Transformation, px, radians, svg,
};
use trunkr_core::chrome::tokens;
pub use trunkr_core::motion::{Curve, MODE_KEY, Mode, Motion, SPEED_KEY, Side, Speed};

#[derive(Clone, Copy, Default)]
struct MotionState {
    motion: Motion,
    /// The OS asks for reduced motion (Windows: Animation effects off).
    os_reduced: bool,
}

impl Global for MotionState {}

fn state(cx: &App) -> MotionState {
    cx.try_global::<MotionState>().copied().unwrap_or_default()
}

fn apply(cx: &mut App, state: MotionState) {
    cx.set_global(state);
    cx.set_reduce_motion(!state.motion.moving(state.os_reduced));
}

/// At startup, before the first window: the setting, and the OS's wish.
pub fn start(cx: &mut App, motion: Motion) {
    set(cx, motion);
    refresh_os(cx);
}

/// The setting changed (Settings, a sync).
pub fn set(cx: &mut App, motion: Motion) {
    let state = MotionState { motion, ..state(cx) };
    apply(cx, state);
}

/// What the OS asks for, as `refresh_os` reads it; tests set it themselves.
pub fn set_os_reduced(cx: &mut App, os_reduced: bool) {
    let state = MotionState { os_reduced, ..state(cx) };
    apply(cx, state);
}

/// Reads the OS's wish again (at startup and whenever a window gets the focus): on Windows at
/// once, elsewhere a process on a background thread. Never under gpui's test scheduler: a test
/// sets the wish itself ([`set_os_reduced`]), whatever the machine it runs on asks for (#1138: a
/// CI machine with reduced motion stopped the motion the tests look for).
pub fn refresh_os(cx: &mut App) {
    if cx.is_test() {
        return;
    }
    #[cfg(windows)]
    take_os_reduced(cx, os_reduced());
    #[cfg(not(windows))]
    {
        let read = cx.background_executor().spawn(async { os_reduced() });
        cx.spawn(async move |cx| {
            let reduced = read.await;
            cx.update(|cx| take_os_reduced(cx, reduced));
        })
        .detach();
    }
}

fn take_os_reduced(cx: &mut App, reduced: bool) {
    if state(cx).os_reduced != reduced {
        set_os_reduced(cx, reduced);
    }
}

/// Whether anything moves.
pub fn moving(cx: &App) -> bool {
    !cx.reduce_motion()
}

/// `base_ms` at the set speed; 0 while nothing moves.
pub fn ms(cx: &App, base_ms: u64) -> u64 {
    if moving(cx) { state(cx).motion.speed.scale(base_ms) * slowed() } else { 0 }
}

/// How many times longer everything takes: a debug build's `TRUNKR_SLOW_MOTION`, for pictures of
/// what is on its way.
fn slowed() -> u64 {
    static SLOWED: LazyLock<Option<u64>> =
        LazyLock::new(|| std::env::var("TRUNKR_SLOW_MOTION").ok()?.parse().ok());
    if cfg!(debug_assertions) { SLOWED.unwrap_or(1) } else { 1 }
}

pub fn duration(cx: &App, base_ms: u64) -> Duration {
    Duration::from_millis(ms(cx, base_ms))
}

/// An animation of `base_ms` at the set speed, on `curve`.
pub fn animation(cx: &App, base_ms: u64, curve: Curve) -> Animation {
    // Never 0 long: gpui divides by it (and draws the end state anyway while nothing moves).
    Animation::new(Duration::from_millis(ms(cx, base_ms).max(1))).with_easing(move |t| curve.at(t))
}

/// Fades `el` in the first time it is drawn under `id`. The same `id` frame after frame keeps it
/// shown; a new one fades it in again. Wrap last: the result takes no more styles.
pub fn fade_in<E: Styled + IntoElement + 'static>(
    el: E,
    id: impl Into<ElementId>,
    cx: &App,
) -> AnimationElement<E> {
    el.with_animation(id, animation(cx, tokens::FADE_MS, Curve::EASE_OUT), |el, d| el.opacity(d))
}

/// A card's entrance (`settings-in`, `launcher-in`, `wiz-in`): it fades in over `base_ms` while
/// it comes 8 px in from `side`. For an element in the flow: the offset is its `top`.
pub fn card_in<E: Styled + IntoElement + 'static>(
    el: E,
    id: impl Into<ElementId>,
    base_ms: u64,
    side: Side,
    curve: Curve,
    cx: &App,
) -> AnimationElement<E> {
    el.with_animation(id, animation(cx, base_ms, curve), move |el, d| {
        el.opacity(d).top(px(side.offset(8.0, d)))
    })
}

/// A turning ring in `color`; still while nothing moves.
pub fn spinner(id: impl Into<ElementId>, size: f32, color: Hsla, cx: &App) -> impl IntoElement {
    svg().data(SPINNER).flex_none().size(px(size)).text_color(color).with_animation(
        id,
        animation(cx, SPIN_MS, Curve::LINEAR).repeat(),
        |ring, d| ring.with_transformation(Transformation::rotate(radians(d * TAU))),
    )
}

const SPIN_MS: u64 = 600;
/// Three quarters of a ring (`border-right-color: transparent`).
pub(crate) const SPINNER: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 12 12"><path d="M6 1.5a4.5 4.5 0 1 0 4.5 4.5" fill="none" stroke="black" stroke-width="2"/></svg>"#;

/// Windows' Animation effects (Settings › Accessibility › Visual effects), which Chromium's
/// `prefers-reduced-motion` follows.
#[cfg(windows)]
fn os_reduced() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW,
    };
    let mut on: i32 = 1;
    // SAFETY: this action writes one BOOL to the pointer and reads nothing else.
    let ok =
        unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&raw mut on).cast(), 0) };
    ok != 0 && on == 0
}

/// System Settings › Accessibility › Display › Reduce motion.
#[cfg(target_os = "macos")]
fn os_reduced() -> bool {
    answer("/usr/bin/defaults", &["read", "com.apple.universalaccess", "reduceMotion"]).as_deref()
        == Some("1")
}

/// GNOME's switch, which GTK and so Chromium's `prefers-reduced-motion` follow.
#[cfg(all(unix, not(target_os = "macos")))]
fn os_reduced() -> bool {
    // By name: its folder differs per distribution, and whoever sets PATH runs code already.
    answer("gsettings", &["get", "org.gnome.desktop.interface", "enable-animations"]).as_deref()
        == Some("false")
}

/// What `program` prints, trimmed, if it ran and succeeded.
#[cfg(unix)]
fn answer(program: &str, args: &[&str]) -> Option<String> {
    use std::process::{Command, Stdio};
    let out = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())?;
    Some(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}
