//! The menu of a right-click in the page: the app's own, over the page. What the engine does by
//! itself (copy, undo, …) it is asked for; a link and a picture are the app's to hand on, and only
//! where the page itself may lead without a question.

use trunkr_core::browser_pane::allowed_url;
use trunkr_ui::open_menu;

use super::guard::{PageAct, PageMenu};
use super::*;

const MAC: bool = cfg!(target_os = "macos");

/// What a row says, and its keys.
pub(super) fn label(act: PageAct) -> (&'static str, &'static str) {
    let key = |mac: &'static str, other: &'static str| if MAC { mac } else { other };
    match act {
        PageAct::Back => ("Back", ""),
        PageAct::Forward => ("Forward", ""),
        PageAct::Reload => ("Reload", ""),
        PageAct::Undo => ("Undo", key("Cmd+Z", "Ctrl+Z")),
        PageAct::Redo => ("Redo", key("Shift+Cmd+Z", "Ctrl+Y")),
        PageAct::Cut => ("Cut", key("Cmd+X", "Ctrl+X")),
        PageAct::Copy => ("Copy", key("Cmd+C", "Ctrl+C")),
        PageAct::Paste => ("Paste", key("Cmd+V", "Ctrl+V")),
        PageAct::SelectAll => ("Select all", key("Cmd+A", "Ctrl+A")),
        PageAct::CopyPicture => ("Copy image", ""),
        PageAct::Inspect => ("Inspect", ""),
    }
}

fn glyph(act: PageAct) -> &'static [u8] {
    match act {
        PageAct::Back => icons::BACK,
        PageAct::Forward => icons::FORWARD,
        PageAct::Reload => icons::RELOAD,
        PageAct::Undo => icons::DISCARD,
        PageAct::Redo => icons::REDO,
        PageAct::Cut => icons::CUT,
        PageAct::Copy => icons::COPY,
        PageAct::Paste => icons::PASTE,
        PageAct::SelectAll => icons::SELECT_ALL,
        PageAct::CopyPicture => icons::IMAGE,
        PageAct::Inspect => icons::CODE,
    }
}

/// Puts `text` on the clipboard and says so.
fn copy(text: String, window: &Window, cx: &mut App) {
    cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
    trunkr_ui::flash(window, cx, "Copied");
}

impl BrowserPane {
    pub(super) fn open_page_menu(
        &mut self,
        menu: PageMenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let items = self.page_menu_items(&menu, cx);
        if items.is_empty() {
            return;
        }
        let scale = window.scale_factor();
        let from = self.page_at.get().origin;
        let at = |n: i32| px(n as f32 / scale);
        let at = point(from.x + at(menu.at.0), from.y + at(menu.at.1));
        // The page's keys come back once the menu is gone.
        window.focus(&self.focus, cx);
        // The engine's event is open as long as a row of this menu is there.
        open_menu(window, cx, MenuFamily::Floating, at, items);
    }

    fn page_menu_items(&self, menu: &PageMenu, cx: &Context<Self>) -> Vec<MenuItem> {
        let mut groups: Vec<Vec<MenuItem>> = Vec::new();
        if let Some(link) = &menu.link {
            groups.push(self.link_items(link, cx));
        }
        let engines = |acts: &[PageAct]| -> Vec<MenuItem> {
            let kept = menu.items.iter().filter(|(act, ..)| acts.contains(act));
            let row = |&(act, command, enabled): &(PageAct, i32, bool)| {
                // The engine offers Forward where there is nothing ahead.
                let enabled = match act {
                    PageAct::Back => self.popup.is_none() && self.shown.can_back,
                    PageAct::Forward => self.popup.is_none() && self.shown.can_forward,
                    _ => enabled,
                };
                let ((label, key), pick) = (label(act), menu.pick.clone());
                let item = MenuItem::item(label, move |_, _| pick(command)).icon(glyph(act));
                let item = if key.is_empty() { item } else { item.right(key) };
                if enabled { item } else { item.disabled() }
            };
            kept.map(row).collect()
        };
        let mut picture = engines(&[PageAct::CopyPicture]);
        if let Some(url) = menu.picture.as_deref().and_then(allowed_url) {
            let pick = move |window: &mut Window, cx: &mut App| copy(url.clone(), window, cx);
            picture.push(MenuItem::item("Copy image address", pick).icon(icons::COPY));
        }
        groups.push(picture);
        groups.push(engines(&[PageAct::Undo, PageAct::Redo]));
        let edit = [PageAct::Cut, PageAct::Copy, PageAct::Paste, PageAct::SelectAll];
        groups.push(engines(&edit));
        groups.push(engines(&[PageAct::Back, PageAct::Forward, PageAct::Reload]));
        groups.push(engines(&[PageAct::Inspect]));
        let mut items = Vec::new();
        for group in groups.into_iter().filter(|group| !group.is_empty()) {
            if !items.is_empty() {
                items.push(MenuItem::Separator);
            }
            items.extend(group);
        }
        items
    }

    fn link_items(&self, link: &str, cx: &Context<Self>) -> Vec<MenuItem> {
        let mut items = Vec::new();
        // Never inward from here: a click on the link itself asks.
        let leads = self.front_page().is_some_and(|page| page.leads_to(link));
        if let Some(url) = allowed_url(link).filter(|_| self.files.is_none()) {
            let (this, to) = (cx.entity().downgrade(), url.clone());
            let tab = MenuItem::item("Open link in new tab", move |_, cx| {
                let _ = this.update(cx, |this, cx| this.open_in_tab(&to, false, cx));
            })
            .icon(icons::TABS);
            let browser = MenuItem::item("Open link in your browser", move |_, cx| {
                crate::pane::open_link(&url, cx);
            })
            .icon(icons::OUTSIDE);
            for item in [tab, browser] {
                items.push(if leads { item } else { item.disabled() });
            }
        }
        let link = link.to_owned();
        let copy = move |window: &mut Window, cx: &mut App| copy(link.clone(), window, cx);
        items.push(MenuItem::item("Copy link", copy).icon(icons::COPY));
        items
    }
}
