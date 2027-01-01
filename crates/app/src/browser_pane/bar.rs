//! A browser pane's bar: one quiet row. Back, Forward, Reload, the address with its tag, Pick an
//! element, the preview's size and More. What the row has no room for goes into More, in
//! [`bar_fit`]'s order. Over a pop-up it says whose page that is, and closes it.

use gpui::{Animation, AnimationExt, KeyBinding, actions};
use trunkr_core::browser_pane::{BarFit, Tag, ZOOM_KEY, bar_fit, with_zoom, zoom_of, zoom_step};
use trunkr_core::chrome::Rgba;
use trunkr_core::keybindings::{PaneModifier, keystroke_of};
use trunkr_core::page_keys::{PageKey, kept_from_page};
use trunkr_ui::motion;

use super::*;

actions!(
    browser,
    [
        FocusAddress,
        FindOnPage,
        ReloadPage,
        HardReload,
        ZoomIn,
        ZoomOut,
        ActualSize,
        DevTools,
        PickElement,
        GoBack,
        GoForward,
    ]
);

/// The key context of a browser pane, its page's keys included.
pub const CONTEXT: &str = "BrowserPane";

/// The bar's measures: a button, the gap between two, the room at its sides, the address's least.
pub(super) const BUTTON: f32 = 28.0;
pub(super) const GAP: f32 = 2.0;
pub(super) const PAD: f32 = 6.0;
const ADDRESS_LEAST: f32 = 90.0;
/// Under this the address has no room for what stands beside it, but for a warning.
const ADDRESS_ROOMY: f32 = 170.0;
/// The most a server's name takes of it.
const TAG_MAX: f32 = 120.0;
/// Under this the rows under the address take the bar's whole width.
const ROWS_BESIDE: f32 = 480.0;
/// The bar's height: the address field with 4 px over and under it.
pub(super) const BAR_H: f32 = tokens::CTL_H_SM + 8.0;

/// What a row of the More menu is made with: its words, the key that does the same, what it does.
pub(super) type MakeRow<'a> = &'a dyn Fn(&'static str, Option<PageKey>, Act) -> MenuItem;

/// The browser's own keys and those a page never gets, as the keyboard's settings have them.
pub struct PageKeys {
    pane: PaneModifier,
    #[cfg(page)]
    pub(super) chords: super::guard::Chords,
}

impl gpui::Global for PageKeys {}

const MAC: bool = cfg!(target_os = "macos");

/// Binds the browser's keys, and keeps them and `app`, the chords that work from any pane, from
/// the pages: again whenever the keyboard's settings change.
pub fn bind_keys<'a>(app: impl IntoIterator<Item = &'a str>, pane: PaneModifier, cx: &mut App) {
    let context = gpui::KeyBindingContextPredicate::parse(CONTEXT).ok().map(Rc::new);
    let folds = cfg!(windows);
    for key in PageKey::ALL {
        for chord in key.chords(MAC, pane) {
            let Some(stroke) = keystroke_of(chord, folds) else { continue };
            let (action, context) = (action_of(key), context.clone());
            let mapper = &gpui::DummyKeyboardMapper;
            match KeyBinding::load(&stroke, action, context, false, None, mapper) {
                Ok(binding) => cx.bind_keys([binding]),
                Err(e) => log::error!("browser pane: {chord}: {e}"),
            }
        }
    }
    let kept = kept_from_page(app, MAC, pane, folds);
    // Every page there is looks into this set.
    #[cfg(page)]
    {
        let chords = cx.try_global::<PageKeys>().map(|k| k.chords.clone()).unwrap_or_default();
        *chords.borrow_mut() = kept;
        cx.set_global(PageKeys { pane, chords });
    }
    #[cfg(not(page))]
    {
        let _ = kept;
        cx.set_global(PageKeys { pane });
    }
}

fn action_of(key: PageKey) -> Box<dyn gpui::Action> {
    match key {
        PageKey::Address => Box::new(FocusAddress),
        PageKey::Find => Box::new(FindOnPage),
        PageKey::Reload => Box::new(ReloadPage),
        PageKey::HardReload => Box::new(HardReload),
        PageKey::ZoomIn => Box::new(ZoomIn),
        PageKey::ZoomOut => Box::new(ZoomOut),
        PageKey::ActualSize => Box::new(ActualSize),
        PageKey::DevTools => Box::new(DevTools),
        PageKey::Pick => Box::new(PickElement),
        PageKey::Back => Box::new(GoBack),
        PageKey::Forward => Box::new(GoForward),
    }
}

/// The chord a menu or a tooltip shows for `key`, if it has one.
pub(super) fn chord_of(key: PageKey, cx: &App) -> Option<&'static str> {
    let pane = cx.try_global::<PageKeys>()?.pane;
    key.chords(MAC, pane).first().copied()
}

/// `label` with its key, for a tooltip.
pub(super) fn with_key(label: &str, key: PageKey, cx: &App) -> SharedString {
    match chord_of(key, cx) {
        Some(chord) => format!("{label} ({chord})").into(),
        None => label.to_owned().into(),
    }
}

/// A button of the bar that gives way into the More menu.
struct BarAct {
    id: &'static str,
    glyph: &'static [u8],
    label: &'static str,
    key: Option<PageKey>,
    enabled: bool,
    run: Act,
}

pub(super) type Act = fn(&mut BrowserPane, &mut Window, &mut Context<BrowserPane>);

impl BrowserPane {
    fn back_act(&self) -> BarAct {
        BarAct {
            id: "bp-back",
            glyph: icons::BACK,
            label: "Back",
            key: Some(PageKey::Back),
            enabled: self.ready() && self.can_go_back(),
            run: |this, window, cx| this.go_back(window, cx),
        }
    }

    fn forward_act(&self) -> BarAct {
        BarAct {
            id: "bp-forward",
            glyph: icons::FORWARD,
            label: "Forward",
            key: Some(PageKey::Forward),
            enabled: self.ready() && self.shown.can_forward,
            run: |this, _, cx| this.go_forward(cx),
        }
    }

    /// Reload, or Stop while a page loads.
    fn reload_act(&self) -> BarAct {
        if self.ready() && self.shown.loading {
            return BarAct {
                id: "bp-stop",
                glyph: icons::CLOSE,
                label: "Stop",
                key: None,
                enabled: true,
                run: |this, _, cx| this.stop(cx),
            };
        }
        BarAct {
            id: "bp-reload",
            glyph: icons::RELOAD,
            label: "Reload",
            key: Some(PageKey::Reload),
            enabled: (self.ready() && !self.is_empty()) || matches!(self.made, Made::Gone),
            run: |this, window, cx| this.reload_by_user(window, cx),
        }
    }

    fn pick_act(&self) -> BarAct {
        BarAct {
            id: "bp-pick",
            glyph: icons::PICK,
            label: "Pick an element",
            key: Some(PageKey::Pick),
            enabled: self.can_pick(),
            run: |this, window, cx| this.toggle_pick(window, cx),
        }
    }

    /// The bar's box. Its row is made once the box's width is known, as that decides what is in it.
    pub(super) fn render_bar(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let (this, theme) = (cx.entity(), *t);
        let row = container_query(move |room, window, cx| {
            this.update(cx, |this, cx| this.bar_row(room.width.into(), &theme, window, cx))
        });
        // A page of an agent's is there at once.
        let own = self.own.is_some() && self.popup.is_none();
        let loading = self.ready() && self.front_shown().loading && !own;
        div()
            .relative()
            .flex_none()
            .h(px(BAR_H))
            .bg(hsla(t.bg))
            .child(row)
            .children(loading.then(|| loading_line(t, cx)))
    }

    /// What is left and right of the address in a bar `width` wide, for the rows under it.
    pub(super) fn beside_address(width: f32) -> (f32, f32) {
        let fit = bar_fit(width - 2.0 * PAD, BUTTON, GAP, ADDRESS_LEAST, picks());
        let beside = |shown: &[bool]| {
            let buttons = shown.iter().filter(|shown| **shown).count();
            PAD + GAP + buttons as f32 * (BUTTON + GAP)
        };
        match width >= ROWS_BESIDE {
            true => (
                beside(&[fit.back, fit.forward, fit.reload]),
                beside(&[fit.pick, fit.preview, true]),
            ),
            false => (PAD, PAD),
        }
    }

    /// The bar's row in a bar `width` wide.
    fn bar_row(
        &self,
        width: f32,
        t: &ChromeTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let inner = (width - 2.0 * PAD).max(0.0);
        if self.popup.is_some() {
            return self.popup_row(inner, t, cx);
        }
        if self.own.is_some() {
            return self.own_row(inner, t, cx);
        }
        let fit = bar_fit(inner, BUTTON, GAP, ADDRESS_LEAST, picks());
        let acts = [
            fit.back.then(|| self.back_act()),
            fit.forward.then(|| self.forward_act()),
            fit.reload.then(|| self.reload_act()),
        ];
        let nav: Vec<_> = acts
            .into_iter()
            .flatten()
            .map(|act| {
                let tip = act.key.map_or(act.label.into(), |key| with_key(act.label, key, cx));
                let run = act.run;
                let press = cx.listener(move |this, _: &Pressed, window, cx| {
                    run(this, window, cx);
                    this.keys_to_page(window, cx);
                });
                bar_button(act.id, act.glyph, tip, act.enabled, t.text_dim, t, press)
            })
            .collect();
        let beside = nav.len() + usize::from(fit.pick) + usize::from(fit.preview) + 1;
        let address = inner - beside as f32 * (BUTTON + GAP);
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_end()
            .gap(px(GAP))
            .px(px(PAD))
            .children(nav)
            .child(self.render_address(fit.address.then_some(address), t, window, cx))
            .children(fit.pick.then(|| self.pick_button(t, cx)))
            .children(fit.preview.then(|| self.preview_button(t, cx)))
            .child(self.more_button(fit, t, cx))
    }

    /// The bar over a pop-up: its address, which nobody types into, and its close. The user is to
    /// see whose page takes the password.
    fn popup_row(&self, inner: f32, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let close = cx.listener(|this, _: &Pressed, window, cx| this.close_popup(window, cx));
        let room = inner - BUTTON - GAP;
        let tag = self.tag(self.front_url(), cx).filter(|tag| room >= ADDRESS_ROOMY || tag.warns);
        div()
            .size_full()
            .flex()
            .items_center()
            .gap(px(GAP))
            .px(px(PAD))
            .child(
                div()
                    .debug_selector(|| "bp-popup-address".into())
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .items_center()
                    .gap(px(tokens::SPACE_SM))
                    .px(px(tokens::SPACE_SM))
                    .font_family(ui_font())
                    .text_size(px(tokens::CTL_FONT_SM))
                    .text_color(hsla(t.text))
                    .children(tag.map(|tag| tag_text(tag, t)))
                    .child(self.address_text(self.front_url(), t)),
            )
            .child(bar_button(
                "bp-popup-close",
                icons::CLOSE,
                "Close".into(),
                true,
                t.text_dim,
                t,
                close,
            ))
    }

    /// The address: a box with its text and what is worth knowing about it, or the field while it
    /// has the keys. `None` for no room: out of sight, but there for the keys it may hold.
    fn render_address(
        &self,
        room: Option<f32>,
        t: &ChromeTheme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let field = div().debug_selector(|| "bp-address".into()).map(|d| match room {
            // The gap is the buttons' own room around their icons, and a little more here.
            Some(_) => d.flex_1().min_w(px(0.0)).mx(px(GAP)),
            None => d.absolute().w(px(0.0)).h(px(0.0)).overflow_hidden(),
        });
        // A pane that will have no page takes nothing.
        if self.made.without_page() {
            let off = cut_text("bp-address-off", "Address or search");
            let off = off.text_size(px(tokens::CTL_FONT_SM)).text_color(hsla(t.text_faint));
            return field.opacity(0.5).px(px(tokens::SPACE_SM)).child(off);
        }
        let in_use = self.field.read(cx).is_focused(window) || room.is_none();
        let line = if in_use { t.field_focus() } else { t.field_line() };
        let roomy = room.is_some_and(|w| w >= ADDRESS_ROOMY);
        let shown = !in_use && !self.bar_url().is_empty();
        let tag = shown.then(|| self.tag(self.bar_url(), cx)).flatten();
        let tag = tag.filter(|tag| roomy || tag.warns);
        let text = match shown {
            true => self.address_text(self.bar_url(), t).into_any_element(),
            false => div().flex_1().min_w(px(0.0)).child(self.field.clone()).into_any_element(),
        };
        let inside = div()
            .id("bp-address-box")
            .debug_selector(|| "bp-address-box".into())
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .h(px(tokens::CTL_H_SM))
            .px(px(tokens::SPACE_SM))
            .bg(hsla(t.bg_elev))
            .border_1()
            .border_color(hsla(line))
            .rounded(trunkr_ui::rpx(tokens::CTL_RADIUS_SM))
            .font_family(ui_font())
            .text_size(px(tokens::CTL_FONT_SM))
            .line_height(relative(tokens::LINE_HEIGHT))
            .text_color(hsla(t.text))
            .cursor(CursorStyle::IBeam)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, window, cx| {
                    // The pane's own box would take the keys.
                    window.prevent_default();
                    this.focus_address(window, cx);
                }),
            )
            .children(tag.map(|tag| tag_text(tag, t)))
            .child(text)
            .when(shown && roomy, |d| d.children(self.address_chips(t, cx)));
        field
            .capture_action(cx.listener(|this, _: &Down, _, cx| this.step_row(true, cx)))
            .capture_action(cx.listener(|this, _: &Up, _, cx| this.step_row(false, cx)))
            .capture_action(cx.listener(|this, _: &Delete, _, cx| this.forget_row(cx)))
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                if e.keystroke.key == "escape" {
                    this.escape(window, cx);
                }
            }))
            .child(inside)
    }

    /// The address without the keys: the host stands out, so nobody takes one site for another.
    /// Where it does not fit, what follows the host goes first; the host then loses its beginning,
    /// as its end says whose site it is. A click gives the field the keys with the whole address
    /// selected.
    fn address_text(&self, url: &str, t: &ChromeTheme) -> Tip {
        let (before, host, rest) = shown_address(url);
        let text = SharedString::from(format!("{before}{host}{rest}"));
        let part = |text: String| div().min_w(px(0.0)).overflow_hidden().child(text);
        let faint = |text: String| part(text).text_color(hsla(t.text_faint));
        let shown = div()
            .flex()
            .children((!before.is_empty()).then(|| faint(before).flex_none()))
            .child(part(host).text_ellipsis_start())
            .children(
                (!rest.is_empty()).then(|| faint(rest).flex_shrink(10_000.0).text_ellipsis()),
            );
        Tip::new("bp-address-text", text, shown)
            .when_cut()
            .flex_1()
            .min_w(px(0.0))
            .overflow_hidden()
            .whitespace_nowrap()
    }

    /// What stands before the address `url` of the page in front.
    pub(super) fn tag(&self, url: &str, cx: &App) -> Option<Sign> {
        #[cfg(page)]
        let unchecked =
            self.page.as_ref().is_some_and(|page| super::trust::is_unchecked(page.store(), url));
        #[cfg(not(page))]
        let unchecked = false;
        // Past an error, the page of the address is not there to judge.
        let tag = Tag::of(url, unchecked && self.front_shown().error.is_none())?;
        let server = self.server_of(url).filter(|_| tag == Tag::Local);
        let named = server.map(|on| crate::port_forward::page::name(&on.ssh, cx));
        Some(match named {
            Some(name) => {
                let tip = format!("A page of {name}").into();
                Sign { word: name.into(), tip, warns: false }
            }
            None => Sign { word: tag.label().into(), tip: tag.tip().into(), warns: tag.warns() },
        })
    }

    /// At the address's end: that the page is silent, and its zoom while it is not whole.
    fn address_chips(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Vec<Stateful<Div>> {
        let loaded = self.ready() && !self.shown.url.is_empty();
        let chip = |id: &'static str| {
            div()
                .id(id)
                .debug_selector(move || id.into())
                .flex_none()
                .flex()
                .items_center()
                .h(px(20.0))
                .px(px(tokens::SPACE_XS))
                .rounded(trunkr_ui::rpx(4.0))
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.text_dim))
                .cursor_pointer()
                .hover(|s| s.bg(hsla(t.hover_step())))
                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                })
        };
        let muted = (loaded && self.muted).then(|| {
            let glyph = icon(icons::SOUND_OFF, 14.0).text_color(hsla(t.text_dim));
            chip("bp-muted")
                .child(Tip::new("bp-muted-tip", "Muted. Click for its sound", glyph))
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.toggle_mute(cx);
                    this.keys_to_page(window, cx);
                }))
        });
        let zoom = self.zoom(cx);
        let zoomed = (loaded && zoom != 1.0).then(|| {
            let tip = with_key("Click for 100%", PageKey::ActualSize, cx);
            chip("bp-zoom").child(Tip::new("bp-zoom-tip", tip, percent(zoom))).on_click(
                cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.set_zoom(1.0, cx);
                    this.keys_to_page(window, cx);
                }),
            )
        });
        muted.into_iter().chain(zoomed).collect()
    }

    /// Lit while the page waits for the click.
    pub(super) fn pick_button(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        let act = self.pick_act();
        let points = self.own.as_ref().is_some_and(|own| own.notes.points());
        let colour = if self.pick.waits() || points { t.accent } else { t.text_dim };
        let label = if self.takes_notes() { "Point at what should change" } else { act.label };
        let tip = with_key(label, PageKey::Pick, cx);
        let press = cx.listener(|this, _: &Pressed, window, cx| this.toggle_pick(window, cx));
        bar_button(act.id, act.glyph, tip, act.enabled, colour, t, press)
    }

    pub(super) fn preview_button(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        let device = self.state.device.unwrap_or(Device::Fit);
        let (tip, colour) = match device {
            Device::Fit => ("Preview size".into(), t.text_dim),
            _ => (format!("Preview size: {}", device.label()).into(), t.text),
        };
        let open = cx.listener(|this, _: &Pressed, window, cx| {
            let (at, items) = (window.mouse_position(), this.preview_items(cx));
            open_dropdown(window, cx, MenuFamily::Floating, at, items);
        });
        menu_button("bp-device", icons::DEVICES, tip, true, colour, t, open)
    }

    pub(super) fn preview_items(&self, cx: &Context<Self>) -> Vec<MenuItem> {
        let current = self.state.device.unwrap_or(Device::Fit);
        let rotated = self.state.rotated;
        let set = |device: Device, rotated: bool| {
            let this = cx.entity().downgrade();
            move |_: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |p, cx| p.set_preview(device, rotated, cx));
            }
        };
        let mut items: Vec<MenuItem> = Device::ALL
            .into_iter()
            .map(|device| {
                let item = MenuItem::item(device.label(), set(device, rotated));
                let (w, h) = device.size();
                let item = match device {
                    Device::Fit => item,
                    _ => item.right(format!("{w}\u{d7}{h}")),
                };
                // ✓ on the current one (#583), which a click leaves as it is.
                if device == current { item.current(true).inert() } else { item.current(false) }
            })
            .collect();
        items.push(MenuItem::Separator);
        let rotate = MenuItem::item("Rotate", set(current, !rotated)).current(rotated);
        items.push(if current == Device::Fit { rotate.disabled() } else { rotate });
        items
    }

    /// The bar's last button: everything without a button of its own, after those the row had no
    /// room for. With one of those that can act in it, it opens without a page too.
    fn more_button(&self, fit: BarFit, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        let opens = self.ready() || self.gave_way(fit).iter().any(|act| act.enabled);
        let open = cx.listener(move |this, _: &Pressed, window, cx| {
            let (at, items) = (window.mouse_position(), this.more_items(fit, cx));
            if !items.is_empty() {
                open_dropdown(window, cx, MenuFamily::Floating, at, items);
            }
        });
        menu_button("bp-more", icons::MORE, "More".into(), opens, t.text_dim, t, open)
    }

    /// The buttons that have no room beside the address.
    fn gave_way(&self, fit: BarFit) -> Vec<BarAct> {
        let back = (!fit.back).then(|| self.back_act());
        let forward = (!fit.forward).then(|| self.forward_act());
        let reload = (!fit.reload).then(|| self.reload_act());
        let pick = (picks() && !fit.pick).then(|| self.pick_act());
        back.into_iter().chain(forward).chain(reload).chain(pick).collect()
    }

    /// The More menu.
    pub(super) fn more_items(&self, fit: BarFit, cx: &Context<Self>) -> Vec<MenuItem> {
        let this = cx.entity().downgrade();
        let act = |label: &'static str, key: Option<PageKey>, f: Act| {
            let this = this.clone();
            let item = MenuItem::item(label, move |window, cx| {
                let _ = this.update(cx, |pane, cx| f(pane, window, cx));
            });
            match key.and_then(|key| chord_of(key, cx)) {
                Some(chord) => item.right(chord),
                None => item,
            }
        };
        let mut groups: Vec<Vec<MenuItem>> = Vec::new();
        let gave_way = self.gave_way(fit).into_iter().map(|button| {
            let item = act(button.label, button.key, button.run).icon(button.glyph);
            if button.enabled { item } else { item.disabled() }
        });
        let mut first: Vec<MenuItem> = gave_way.collect();
        if !fit.preview {
            let now = self.state.device.unwrap_or(Device::Fit).label();
            let sizes = MenuItem::submenu("Preview size", self.preview_items(cx));
            first.push(sizes.icon(icons::DEVICES).right(now));
        }
        groups.push(first);
        // A page that is gone has only those: Reload brings it back.
        if self.ready() {
            if !self.shown.url.is_empty() {
                groups.push(self.view_items(&act, cx));
            }
            groups.push(self.page_items(&act));
            groups.push(self.browser_items(&act, cx));
        }
        let mut items = Vec::new();
        for group in groups.into_iter().filter(|group| !group.is_empty()) {
            if !items.is_empty() {
                items.push(MenuItem::Separator);
            }
            items.extend(group);
        }
        items
    }

    /// How the page is seen and heard.
    pub(super) fn view_items(&self, act: MakeRow, cx: &App) -> Vec<MenuItem> {
        let zoom = self.zoom(cx);
        let mut items = vec![
            act("Find on page", Some(PageKey::Find), |p, window, cx| p.open_find(window, cx))
                .icon(icons::SEARCH),
            act("Zoom in", Some(PageKey::ZoomIn), |p, _, cx| p.step_zoom(true, cx))
                .icon(icons::ZOOM_IN),
            act("Zoom out", Some(PageKey::ZoomOut), |p, _, cx| p.step_zoom(false, cx))
                .icon(icons::ZOOM_OUT),
        ];
        if zoom != 1.0 {
            let whole = act("Actual size", None, |p, _, cx| p.set_zoom(1.0, cx));
            items.push(whole.icon(icons::ZOOM_NONE).right(percent(zoom)));
        }
        let mute = act("Mute", None, |p, _, cx| p.toggle_mute(cx));
        items.push(mute.icon(icons::SOUND_OFF).current(self.muted));
        items
    }

    /// What the user does with the page, and with the address the bar shows: one that failed too.
    fn page_items(&self, act: MakeRow) -> Vec<MenuItem> {
        let mut items = Vec::new();
        let url = self.bar_url().to_owned();
        if !url.is_empty() {
            let copy = act("Copy address", None, |p, window, cx| {
                let url = p.bar_url().to_owned();
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(url));
                trunkr_ui::flash(window, cx, "Copied");
            });
            items.push(copy.icon(icons::COPY));
        }
        // Not for a file's page (#691): `open_link` hands over an http(s) address only.
        if !url.is_empty() && !url.starts_with("file:") {
            let open = move |_: &mut Window, cx: &mut App| crate::pane::open_link(&url, cx);
            items.push(MenuItem::item("Open in your browser", open).icon(icons::OUTSIDE));
        }
        if !self.shown.url.is_empty() || self.front_shown().error.is_some() {
            let hard = Some(PageKey::HardReload);
            let hard = act("Hard reload", hard, |p, window, cx| p.hard_reload(window, cx));
            items.push(hard.icon(icons::RELOAD));
        }
        if DEV_TOOLS && !self.shown.url.is_empty() {
            let tools = act("Developer tools", Some(PageKey::DevTools), |p, _, _| p.dev_tools());
            items.push(tools.icon(icons::CODE));
        }
        items
    }

    /// What holds for every browser pane.
    fn browser_items(&self, act: MakeRow, cx: &App) -> Vec<MenuItem> {
        let engine = history::engine(cx);
        let engines = Engine::ALL.into_iter().map(|e| {
            let item = MenuItem::item(e.label(), move |_, cx| history::set_engine(e, cx));
            item.current(e == engine)
        });
        let engines = MenuItem::submenu("Search with", engines.collect());
        let mut items = vec![engines.icon(icons::GLOBE).right(engine.label())];
        if is_feed_url(self.page_url()) {
            let follow = crate::config::setting(cx, FOLLOW_AGENT, true);
            let switch = MenuItem::item("Stop feeds with the agent", move |_, cx| {
                crate::config::set_setting(cx, FOLLOW_AGENT, (!follow).into());
                cx.refresh_windows();
            });
            let tip = "A feed stops when the agents in its tab finish, and plays on when one \
                       works again.";
            items.push(switch.icon(icons::PAUSE).current(follow).tip(tip));
        }
        items.extend(self.data_items(act));
        items
    }

    /// The page's zoom, which its site keeps on this device.
    pub(super) fn zoom(&self, cx: &App) -> f64 {
        zoom_of(crate::config::setting_value(cx, ZOOM_KEY), self.zoomed_url())
    }

    /// The page in front, whose zoom is the site's.
    fn zoomed_url(&self) -> &str {
        if self.popup.is_some() { self.front_url() } else { self.page_url() }
    }

    pub(super) fn set_zoom(&mut self, zoom: f64, cx: &mut Context<Self>) {
        let kept = with_zoom(crate::config::setting_value(cx, ZOOM_KEY), self.zoomed_url(), zoom);
        crate::config::set_setting(cx, ZOOM_KEY, kept);
        // Every pane on this site, in every window.
        cx.refresh_windows();
    }

    fn step_zoom(&mut self, up: bool, cx: &mut Context<Self>) {
        if !self.shown.url.is_empty() {
            self.set_zoom(zoom_step(self.zoom(cx), up), cx);
        }
    }

    fn toggle_mute(&mut self, cx: &mut Context<Self>) {
        self.muted = !self.muted;
        self.sound();
        cx.notify();
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        #[cfg(page)]
        self.with_page(|p| p.stop());
        self.no_to_all(cx);
        self.shown.loading = false;
        cx.notify();
    }

    /// The keys to the address, all of it selected; a page that has them gives them back.
    pub(super) fn focus_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.made.without_page() && self.popup.is_none() && self.own.is_none() {
            self.release_keys();
            window.focus(&self.field.focus_handle(cx), cx);
        }
    }

    /// The browser's keys, wherever in the pane the keyboard is.
    pub(super) fn listen_to_keys(&self, pane: Div, cx: &mut Context<Self>) -> Div {
        pane.key_context(CONTEXT)
            .on_action(cx.listener(|this, _: &FocusAddress, window, cx| {
                this.focus_address(window, cx);
            }))
            .on_action(cx.listener(|this, _: &FindOnPage, window, cx| this.open_find(window, cx)))
            .on_action(cx.listener(|this, _: &ReloadPage, window, cx| {
                this.reload_by_user(window, cx);
            }))
            .on_action(cx.listener(|this, _: &HardReload, window, cx| this.hard_reload(window, cx)))
            .on_action(cx.listener(|this, _: &ZoomIn, _, cx| this.step_zoom(true, cx)))
            .on_action(cx.listener(|this, _: &ZoomOut, _, cx| this.step_zoom(false, cx)))
            .on_action(cx.listener(|this, _: &ActualSize, _, cx| {
                if !this.shown.url.is_empty() {
                    this.set_zoom(1.0, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &DevTools, _, _| {
                if DEV_TOOLS && !this.shown.url.is_empty() {
                    this.dev_tools();
                }
            }))
            .on_action(cx.listener(|this, _: &PickElement, window, cx| {
                this.toggle_pick(window, cx);
            }))
            .on_action(cx.listener(|this, _: &GoBack, window, cx| {
                // Of an agent's page they lead through its versions.
                if this.popup.is_none() && this.own.is_some() {
                    this.step_version(-1, window, cx);
                } else if this.popup.is_none() && this.can_go_back() {
                    this.go_back(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &GoForward, window, cx| {
                if this.popup.is_none() && this.own.is_some() {
                    this.step_version(1, window, cx);
                } else if this.popup.is_none() && this.shown.can_forward {
                    this.go_forward(cx);
                }
            }))
    }

    /// A key the page has given back ([`PageKeys`]): the browser's or the app's to act on. The
    /// page keeps the keyboard unless what the key does takes it.
    #[cfg(page)]
    pub(super) fn key_from_page(
        &self,
        stroke: &str,
        held: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Ok(key) = gpui::Keystroke::parse(stroke) else { return };
        let press = KeyDownEvent { keystroke: key, is_held: held, prefer_character_input: false };
        // It was let go in the page, which nobody here heard of.
        if !held {
            trunkr_ui::forget_keys(cx);
        }
        window.focus(&self.focus, cx);
        let this = cx.entity().downgrade();
        // Its action may be this pane's, which is in use until this event is done.
        window.defer(cx, move |window, cx| {
            window.dispatch_event(gpui::PlatformInput::KeyDown(press), cx);
            let _ = this.update(cx, |this, _| {
                if !this.focus.is_focused(window) {
                    this.release_keys();
                }
            });
        });
    }
}

fn percent(zoom: f64) -> SharedString {
    format!("{}%", (zoom * 100.0).round() as i64).into()
}

/// What stands before an address: a word, what it means, and whether it warns.
pub(super) struct Sign {
    pub(super) word: SharedString,
    tip: SharedString,
    warns: bool,
}

fn tag_text(tag: Sign, t: &ChromeTheme) -> Tip {
    let colour = if tag.warns { t.warning } else { t.text_faint };
    let text = div()
        .debug_selector(|| "bp-tag".into())
        .text_size(px(tokens::UI_FONT_XS))
        .text_color(hsla(colour))
        .max_w(px(TAG_MAX))
        .truncate()
        .child(tag.word);
    Tip::new("bp-tag-tip", tag.tip, text).flex_none()
}

/// The line along the bar's foot while a page loads: a part of it runs, or it is whole and still
/// where nothing moves.
fn loading_line(t: &ChromeTheme, cx: &App) -> Div {
    const PART: f32 = 0.3;
    let line = div().absolute().bottom_0().h(px(2.0)).bg(hsla(t.text_dim));
    let all = div().absolute().left_0().right_0().bottom_0().h(px(2.0)).overflow_hidden();
    let all = all.debug_selector(|| "bp-loading".into());
    if !motion::moving(cx) {
        return all.child(line.left_0().right_0());
    }
    let runs: Animation = motion::animation(cx, 1200, trunkr_core::motion::Curve::LINEAR).repeat();
    all.child(line.w(relative(PART)).with_animation("bp-loading-line", runs, |line, d| {
        line.left(relative((1.0 + PART) * d - PART))
    }))
}

/// A button of the bar or a strip: faint, and no Tab stop, while it cannot act.
pub(super) fn bar_button(
    id: &'static str,
    glyph: &'static [u8],
    tip: SharedString,
    enabled: bool,
    colour: Rgba,
    t: &ChromeTheme,
    on_press: impl Fn(&Pressed, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let button = button_box(id, glyph, tip, colour);
    pressed_if(enabled, id, button, t, on_press)
}

/// [`bar_button`] for one that opens a menu, which hangs off it.
pub(super) fn menu_button(
    id: &'static str,
    glyph: &'static [u8],
    tip: SharedString,
    enabled: bool,
    colour: Rgba,
    t: &ChromeTheme,
    on_press: impl Fn(&Pressed, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let anchor = trunkr_ui::menu_anchor(trunkr_ui::Align::Right);
    let button = button_box(id, glyph, tip, colour).relative().child(anchor);
    pressed_if(enabled, id, button, t, on_press)
}

fn button_box(
    id: &'static str,
    glyph: &'static [u8],
    tip: SharedString,
    colour: Rgba,
) -> Stateful<Div> {
    let glyph = icon(glyph, tokens::ICON).text_color(hsla(colour));
    let button = div()
        .flex()
        .items_center()
        .justify_center()
        .size_full()
        .child(glyph.debug_selector(move || format!("{id}-icon")));
    let button = Tip::new((id, 1usize), tip, button).size_full();
    div()
        .id(id)
        .debug_selector(move || id.into())
        .flex_none()
        .size(px(BUTTON))
        .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
        // The keys stay where they are.
        .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
        .child(button)
}

fn pressed_if(
    enabled: bool,
    id: &'static str,
    button: Stateful<Div>,
    t: &ChromeTheme,
    on_press: impl Fn(&Pressed, &mut Window, &mut App) + 'static,
) -> AnyElement {
    if !enabled {
        return button.opacity(0.4).into_any_element();
    }
    let button = button.hover(|s| s.bg(hsla(t.hover)));
    pressable(id, button, tokens::RADIUS_XS, on_press).into_any_element()
}
