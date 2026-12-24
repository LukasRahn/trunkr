//! `--gallery`: every building block in every state on the window's background, to look at them in
//! a screenshot. The states a mouse or keyboard would show are drawn forced, and the open ones
//! (menus, dialogs, …) come through `--actions "gallery::…"`.

use gpui::{
    AnyElement, Context, Entity, FocusHandle, Focusable, ScrollHandle, SharedString, Window,
    actions, div, prelude::*, px,
};
use trunkr_core::chrome::tokens;
use trunkr_ui::{
    Button, ButtonVariant, Checkbox, Choice, ChoiceKind, DialogOptions, ForcedState, IconButton,
    IconKind, ListRow, MenuFamily, MenuItem, OverlayHost, PickerRow, Problem, ScrollArea, Select,
    SelectEvent, Size, Switch, TextArea, TextField, TextFieldEvent, TextFieldOptions, Tip, chrome,
    confirm, flash, flash_refused, hsla, info_tip, open_dialog, open_menu, prompt, toast, ui_font,
};

actions!(
    gallery,
    [
        FocusField,
        FocusArea,
        ScrollListToEnd,
        ShowToast,
        ShowLongToast,
        ShowFlash,
        FocusInfo,
        OpenContextMenu,
        OpenFloatingMenu,
        OpenLongMenu,
        OpenGrammarMenu,
        OpenGrammarSubmenu,
        FocusSelect,
        OpenSelect,
        OpenConfirm,
        OpenPrompt,
        OpenStacked,
        OpenVanishing,
        OpenFormSelect,
        OpenFormInfo,
        OpenPremiumCard,
    ]
);

/// A dialog's content with a select and an ⓘ: its open list and its tooltip must be drawn over
/// the dialog (`--actions gallery::OpenFormSelect --keys space`, `gallery::OpenFormInfo --keys
/// tab,shift-tab`).
struct FormContent {
    select: Entity<Select>,
    info: FocusHandle,
}

impl Render for FormContent {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .mb(px(18.0))
            .child(
                div().flex().items_center().text_size(px(tokens::UI_FONT_MD)).child("Theme").child(
                    info_tip("form-info", "Applies to every window.").focus_handle(&self.info),
                ),
            )
            .child(self.select.clone())
    }
}

pub struct Gallery {
    focus: FocusHandle,
    checks: [bool; 4],
    switches: [bool; 2],
    /// The last thing pressed or toggled, so a `--keys` run shows its effect in the screenshot.
    status: SharedString,
    fields: Vec<Entity<TextField>>,
    area: Entity<TextArea>,
    list: ScrollHandle,
    overlay: Entity<OverlayHost>,
    info_focus: FocusHandle,
    selects: Vec<Entity<Select>>,
    problem: Problem,
}

impl Gallery {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let field = |size, placeholder: &str, initial: &str, masked| TextFieldOptions {
            size,
            placeholder: placeholder.to_owned().into(),
            initial: initial.to_owned().into(),
            masked,
        };
        let fields: Vec<_> = [
            field(Size::Regular, "Workspace name", "", false),
            field(Size::Regular, "", "D:\\Projects\\one", false),
            field(Size::Compact, "Host", "", false),
            field(Size::Compact, "", "secret", true),
            field(Size::Regular, "", "invalid", false),
        ]
        .into_iter()
        .map(|opts| cx.new(|cx| TextField::new(opts, cx)))
        .collect();
        fields[4].update(cx, |f, cx| f.set_invalid(true, cx));
        for f in &fields {
            cx.subscribe(f, |this, field, event: &TextFieldEvent, cx| {
                let text = field.read(cx).text(cx);
                this.set_status(format!("{event:?}: {text}"), cx);
            })
            .detach();
        }
        let long = "cd apps/web\nnpm run dev -- --port 5173 --host 0.0.0.0 --open --strictPort";
        let area = cx.new(|cx| TextArea::new(4, long, cx));
        let shells = ["system", "pwsh", "powershell", "cmd", "wsl", "zsh", "bash", "sh", "fish"];
        let themes = [
            "Graphite",
            "Light",
            "Ocean",
            "Amber",
            "Nord",
            "Dracula",
            "Gruvbox",
            "Tokyo",
            "Catppuccin",
            "Solarized Light",
        ];
        let options =
            |names: &[&str]| names.iter().map(|n| SharedString::from(n.to_string())).collect();
        let selects = vec![
            cx.new(|cx| Select::new(Size::Compact, options(&shells), 1, cx)),
            cx.new(|cx| Select::new(Size::Regular, options(&themes), 0, cx)),
        ];
        for select in &selects {
            cx.subscribe(select, |this, select, SelectEvent::Changed(i), cx| {
                this.set_status(format!("Selected: {i} ({})", select.read(cx).selected()), cx);
            })
            .detach();
        }
        let mut problem = Problem::default();
        problem.set(PROBLEM);
        let gallery = Gallery {
            focus,
            checks: [false, true, false, true],
            switches: [true, false],
            status: "–".into(),
            fields,
            area,
            list: ScrollHandle::new(),
            overlay: OverlayHost::install(window, cx),
            info_focus: cx.focus_handle().tab_stop(true),
            selects,
            problem,
        };
        let root = gallery.focus.clone();
        gallery.overlay.update(cx, |h, _| h.set_root_focus(root));
        gallery
    }

    fn focus_field(&mut self, _: &FocusField, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.fields[0].focus_handle(cx), cx);
    }

    fn show_toast(&mut self, _: &ShowToast, window: &mut Window, cx: &mut Context<Self>) {
        toast(window, cx, "Copied 12 chars");
    }

    fn show_flash(&mut self, _: &ShowFlash, window: &mut Window, cx: &mut Context<Self>) {
        flash_refused(window, cx, "No room for another pane here");
    }

    fn show_long_toast(&mut self, _: &ShowLongToast, window: &mut Window, cx: &mut Context<Self>) {
        toast(
            window,
            cx,
            "Workspace “trunkr” saved. Its panes start in the same folder with the same \
             command the next time it opens.",
        );
    }

    fn open_context_menu(
        &mut self,
        _: &OpenContextMenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let this = cx.entity().downgrade();
        let pick = move |label: &'static str| {
            let this = this.clone();
            move |_: &mut Window, cx: &mut gpui::App| {
                let _ = this.update(cx, |g, cx| g.set_status(format!("Menu: {label}"), cx));
            }
        };
        let items = vec![
            MenuItem::item("Copy", pick("Copy")),
            MenuItem::item("Paste", pick("Paste")),
            MenuItem::item("Rename…", pick("Rename")).dot(chrome(cx).accent),
            MenuItem::item("Unavailable", pick("x")).disabled(),
            MenuItem::Separator,
            MenuItem::item("Close pane", pick("Close pane")).danger(),
        ];
        open_menu(window, cx, MenuFamily::Context, gpui::point(px(560.0), px(470.0)), items);
    }

    fn open_floating_menu(
        &mut self,
        _: &OpenFloatingMenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let items = vec![
            MenuItem::Head("Model".into()),
            MenuItem::item("Opus", |_, _| {}).current(true),
            MenuItem::item("Sonnet", |_, _| {}),
            MenuItem::Separator,
            MenuItem::Caption("Account".into()),
            MenuItem::item("a-very-long-account-name@an-even-longer-example.com", |_, _| {})
                .meta("work"),
            MenuItem::Separator,
            MenuItem::Note("Applies to new panes".into()),
        ];
        open_menu(window, cx, MenuFamily::Floating, gpui::point(px(1040.0), px(120.0)), items);
    }

    /// Every row kind of the menu grammar (#575): choices with ✓, a shortcut, submenus (one
    /// ready, one that loads, one that fails), a red row.
    fn grammar_menu(window: &mut Window, cx: &mut Context<Self>) {
        let later = |answer: Result<&'static [&'static str], &'static str>| {
            move |sub: trunkr_ui::SubmenuHandle, window: &mut Window, cx: &mut gpui::App| {
                window
                    .spawn(cx, async move |cx| {
                        cx.background_executor().timer(std::time::Duration::from_millis(600)).await;
                        cx.update(|window, cx| match answer {
                            Ok(names) => {
                                let rows = names
                                    .iter()
                                    .enumerate()
                                    .map(|(n, b)| MenuItem::item(*b, |_, _| {}).current(n == 0))
                                    .collect();
                                sub.ready(rows, window, cx);
                            }
                            Err(text) => sub.failed(text, window, cx),
                        })
                        .ok();
                    })
                    .detach();
            }
        };
        let items = vec![
            MenuItem::Caption("Model".into()),
            MenuItem::item("Opus", |_, _| {}).current(true),
            MenuItem::item("Sonnet", |_, _| {}).current(false),
            MenuItem::item("Haiku", |_, _| {}).current(false),
            MenuItem::Separator,
            MenuItem::item("Split right", |_, _| {}).right("Alt+S"),
            MenuItem::submenu(
                "Hand off",
                vec![
                    MenuItem::item("System", |_, _| {}).current(false),
                    MenuItem::item("Work", |_, _| {}).current(true),
                    MenuItem::item("Personal", |_, _| {}).current(false),
                ],
            ),
            MenuItem::submenu_lazy("Switch branch", later(Ok(&["main", "feature/menus"])))
                .right("main"),
            MenuItem::submenu_lazy("Broken list", later(Err("git: not a repository"))),
            MenuItem::item("run the tests and fix what fails", |_, _| {})
                .inert()
                .removable(|_, _| {}),
            MenuItem::Separator,
            MenuItem::item("Remove…", |_, _| {}).danger(),
        ];
        open_menu(window, cx, MenuFamily::Floating, gpui::point(px(760.0), px(120.0)), items);
    }

    fn open_grammar_menu(
        &mut self,
        _: &OpenGrammarMenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        Self::grammar_menu(window, cx);
    }

    /// The grammar menu with its "Hand off" list open, for a picture of a submenu.
    fn open_grammar_submenu(
        &mut self,
        _: &OpenGrammarSubmenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        Self::grammar_menu(window, cx);
        if let Some(host) = trunkr_ui::OverlayHost::for_window(window, cx) {
            // Row 6 is "Hand off".
            host.update(cx, |h, cx| h.open_submenu(6, window, cx));
        }
    }

    fn open_long_menu(&mut self, _: &OpenLongMenu, window: &mut Window, cx: &mut Context<Self>) {
        let items = (1..=40).map(|i| MenuItem::item(format!("Item {i}"), |_, _| {})).collect();
        open_menu(window, cx, MenuFamily::Context, gpui::point(px(300.0), px(60.0)), items);
    }

    fn report(&self, cx: &mut Context<Self>) -> impl Fn(String, &mut gpui::App) + 'static {
        let this = cx.entity().downgrade();
        move |text, cx| {
            let _ = this.update(cx, |g, cx| g.set_status(text, cx));
        }
    }

    fn open_confirm(&mut self, _: &OpenConfirm, window: &mut Window, cx: &mut Context<Self>) {
        let report = self.report(cx);
        confirm(
            window,
            cx,
            "Close pane?",
            "This pane has a running session that will be terminated.",
            "Close pane",
            "Cancel",
            move |yes, _, cx| report(format!("Confirm: {yes}"), cx),
        );
    }

    fn open_prompt(&mut self, _: &OpenPrompt, window: &mut Window, cx: &mut Context<Self>) {
        let report = self.report(cx);
        let validate: trunkr_ui::CheckText = std::rc::Rc::new(|text: &str| {
            if text.trim().is_empty() { Err("A name is required".into()) } else { Ok(()) }
        });
        let opts = trunkr_ui::PromptOptions {
            title: "Rename workspace".into(),
            initial: "trunkr".into(),
            placeholder: SharedString::default(),
            ok_label: "OK".into(),
            cancel_label: "Cancel".into(),
            validate: Some(validate),
        };
        prompt(window, cx, opts, move |text, _, cx| report(format!("Prompt: {text:?}"), cx));
    }

    fn open_stacked(&mut self, _: &OpenStacked, window: &mut Window, cx: &mut Context<Self>) {
        let first = self.report(cx);
        let second = self.report(cx);
        confirm(window, cx, "First dialog", "Lies below.", "Close", "Cancel", move |yes, _, cx| {
            first(format!("below: {yes}"), cx)
        });
        confirm(
            window,
            cx,
            "Second dialog",
            "Lies on top.",
            "Close",
            "Cancel",
            move |yes, _, cx| second(format!("above: {yes}"), cx),
        );
    }

    /// The element that had the focus is gone when the dialog closes: the focus falls back to the
    /// gallery (its root).
    fn open_vanishing(&mut self, _: &OpenVanishing, window: &mut Window, cx: &mut Context<Self>) {
        let gone = cx.focus_handle();
        window.focus(&gone, cx);
        let report = self.report(cx);
        confirm(
            window,
            cx,
            "Focus test",
            "The opener is gone.",
            "Close",
            "Cancel",
            move |yes, _, cx| report(format!("vanishing: {yes}"), cx),
        );
        drop(gone);
    }

    fn open_form(&mut self, focus_info: bool, window: &mut Window, cx: &mut Context<Self>) {
        let names = ["Graphite", "Light", "Ocean", "Amber", "Nord", "Dracula", "Gruvbox", "Tokyo"];
        let options = names.iter().map(|n| SharedString::from(*n)).collect();
        let select = cx.new(|cx| Select::new(Size::Regular, options, 0, cx));
        let info = cx.focus_handle().tab_stop(true);
        let first = if focus_info { info.clone() } else { select.focus_handle(cx) };
        let content = cx.new(|_| FormContent { select, info });
        let mut opts = DialogOptions::new(
            "Appearance",
            vec![
                Choice::new("Cancel", ChoiceKind::Normal, false),
                Choice::new("Save", ChoiceKind::Primary, true),
            ],
        );
        opts.content = Some(content.into());
        opts.focus = 1;
        opts.focus_view = Some(first);
        let report = self.report(cx);
        open_dialog(window, cx, opts, move |saved, _, cx| report(format!("Form: {saved}"), cx));
    }

    /// `--gallery --actions workspace::SetTheme={"id":"light"}`: the building blocks in another
    /// theme.
    fn set_theme(
        &mut self,
        action: &crate::workspace::SetTheme,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match trunkr_core::palette::ThemeId::from_id(&action.id) {
            Some(theme) => {
                crate::theme::activate(trunkr_core::theme_file::Palette::builtin(theme), None, cx)
            }
            None => log::error!("workspace::SetTheme: there is no theme {:?}", action.id),
        }
    }

    fn open_form_select(
        &mut self,
        _: &OpenFormSelect,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_form(false, window, cx);
    }

    fn open_form_info(&mut self, _: &OpenFormInfo, window: &mut Window, cx: &mut Context<Self>) {
        self.open_form(true, window, cx);
    }

    /// `--gallery --actions gallery::OpenPremiumCard`: "You're Premium now" (#695), as an alpha
    /// account whose address is not confirmed gets it.
    fn open_premium_card(
        &mut self,
        _: &OpenPremiumCard,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let premium = trunkr_account::state::Premium {
            active: true,
            until: None,
            source: Some("alpha".into()),
            confirm_to_keep: true,
            read_only_until: None,
            vault_removed: false,
        };
        crate::account_dialogs::premium_card(&premium, window, cx);
    }

    /// The account's avatar (#695): plain, with the Premium ring in the sidebar's size and in
    /// the account settings', and the label beside the name there.
    fn premium(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = *chrome(cx);
        let avatar =
            |ring, size, font| crate::account::avatar(Some("A".into()), ring, size, font, &t);
        div()
            .flex()
            .items_center()
            .gap(px(18.0))
            .child(avatar(None, 26.0, tokens::UI_FONT_SM))
            .child(avatar(Some("gallery-ring"), 26.0, tokens::UI_FONT_SM))
            .child(avatar(Some("gallery-ring-large"), 32.0, tokens::UI_FONT_MD))
            .child(crate::account::premium_label(&t))
            .into_any_element()
    }

    fn focus_select(&mut self, _: &FocusSelect, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.selects[0].focus_handle(cx), cx);
    }

    fn open_select(&mut self, _: &OpenSelect, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.selects[0].focus_handle(cx), cx);
        window.dispatch_action(Box::new(trunkr_ui::select_actions::Open), cx);
    }

    fn focus_info(&mut self, _: &FocusInfo, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.info_focus, cx);
    }

    fn scroll_list_to_end(&mut self, _: &ScrollListToEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.list.scroll_to_bottom();
        cx.notify();
    }

    fn list(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = *chrome(cx);
        let rows = (0..200usize).map(|i| {
            ListRow::new(("row", i), format!("Account {i}"))
                .meta(format!("acc-{i:03}"))
                .first(i == 0)
        });
        div()
            .flex()
            .gap(px(10.0))
            .child(
                div()
                    .w(px(240.0))
                    .h(px(200.0))
                    .bg(hsla(t.bg))
                    .border_1()
                    .border_color(hsla(t.border))
                    .rounded(trunkr_ui::rpx(tokens::RADIUS_MD))
                    .overflow_hidden()
                    .child(ScrollArea::new("list", &self.list).children(rows)),
            )
            .child(
                div()
                    .w(px(200.0))
                    .p(px(4.0))
                    .bg(hsla(t.bg_elev))
                    .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
                    .child(
                        PickerRow::new("p1", "trunkr")
                            .path("C:\\Users\\alex\\trunkr")
                            .selected(true),
                    )
                    .child(PickerRow::new("p2", "Trunkr").path("C:\\Users\\alex\\Trunkr")),
            )
            .into_any_element()
    }

    fn focus_area(&mut self, _: &FocusArea, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.area.focus_handle(cx), cx);
    }

    fn set_status(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.status = text.into();
        cx.notify();
    }

    fn buttons(&self, cx: &mut Context<Self>) -> AnyElement {
        let states = [
            (ForcedState::None, false, "normal"),
            (ForcedState::Hover, false, "hover"),
            (ForcedState::Focus, false, "focus"),
            (ForcedState::None, true, "disabled"),
        ];
        let variants = [
            (ButtonVariant::Standard, "Cancel"),
            (ButtonVariant::Primary, "Save"),
            (ButtonVariant::Danger, "Close pane"),
            (ButtonVariant::Ghost, "Edit"),
        ];
        let mut rows = div().flex().flex_col().gap(px(10.0));
        for size in [Size::Regular, Size::Compact] {
            for (variant, label) in variants {
                let mut row = div().flex().items_center().gap(px(10.0));
                for (force, disabled, state) in states {
                    let id = SharedString::from(format!("btn-{size:?}-{variant:?}-{state}"));
                    let name = SharedString::from(format!("{label} ({state})"));
                    row = row.child(
                        Button::new(id, label)
                            .variant(variant)
                            .size(size)
                            .force(force)
                            .disabled(disabled)
                            .on_press(cx.listener(move |this, _, _, cx| {
                                this.set_status(format!("pressed: {name}"), cx)
                            })),
                    );
                }
                rows = rows.child(row);
            }
        }
        rows.into_any_element()
    }

    /// The sign-in card's provider buttons (#694): each with its logo, then one under the mouse,
    /// one with the focus and one disabled.
    fn providers(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = *chrome(cx);
        let plain = trunkr_account::oauth::PROVIDERS.map(|(id, _)| (id, ForcedState::None, false));
        let states = [
            ("google", ForcedState::Hover, false),
            ("github", ForcedState::Focus, false),
            ("apple", ForcedState::None, true),
        ];
        let buttons = plain.into_iter().chain(states).enumerate().map(|(i, (id, force, off))| {
            let label = trunkr_account::copy::continue_with(id).unwrap_or_default();
            Button::new(("provider", i), label.clone())
                .variant(ButtonVariant::Provider)
                .leading(crate::icons::provider_logo(id, &t))
                .force(force)
                .disabled(off)
                .on_press(cx.listener(move |this, _, _, cx| {
                    this.set_status(format!("pressed: {label}"), cx)
                }))
        });
        // Narrower than the card's 340 px, so the column fits beside the others at 1280.
        div().w(px(256.0)).flex().flex_col().gap(px(6.0)).children(buttons).into_any_element()
    }

    fn icon_buttons(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut row = div().flex().items_center().gap(px(10.0));
        for (kind, glyph) in [(IconKind::Close, "✕"), (IconKind::Nav, "+")] {
            for (force, state) in [
                (ForcedState::None, "normal"),
                (ForcedState::Hover, "hover"),
                (ForcedState::Focus, "focus"),
            ] {
                let id = SharedString::from(format!("icon-{kind:?}-{state}"));
                row =
                    row.child(IconButton::new(id, kind, glyph).force(force).on_press(cx.listener(
                        move |this, _, _, cx| this.set_status(format!("pressed: {kind:?}"), cx),
                    )));
            }
        }
        // The ✕ of a dialog names its key on hover.
        row.child(Tip::new(
            "tip-close",
            "Close (Esc)",
            IconButton::new("icon-tip", IconKind::Close, "✕"),
        ))
        .into_any_element()
    }

    fn checkboxes(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = *chrome(cx);
        let rows: [(&str, Option<&str>, bool, ForcedState); 4] = [
            ("Auto-copy on select & right-click paste", None, true, ForcedState::None),
            ("Confirm multi-line paste", Some("Asks before pasting."), false, ForcedState::None),
            ("Shortcut hints while holding a modifier", None, true, ForcedState::Focus),
            ("Pulse", Some("Status per pane."), false, ForcedState::Hover),
        ];
        let mut card = div()
            .w(px(420.0))
            .flex()
            .flex_col()
            .bg(hsla(t.bg))
            .border_1()
            .border_color(hsla(t.border))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_MD));
        for (i, (title, sub, with_info, force)) in rows.into_iter().enumerate() {
            let checked = self.checks[i];
            let mut cb = Checkbox::new(("chk", i), checked).title(title).force(force).on_toggle(
                cx.listener(move |this, on: &bool, _, cx| {
                    this.checks[i] = *on;
                    this.set_status(format!("{title}: {}", if *on { "on" } else { "off" }), cx);
                }),
            );
            if let Some(sub) = sub {
                cb = cb.subline(sub);
            }
            if with_info && i == 0 {
                cb = cb.info(
                    info_tip(
                        "info-auto-copy",
                        "Copies the mouse selection and pastes on right-click.",
                    )
                    .focus_handle(&self.info_focus),
                );
            }
            card = card.child(
                div().when(i > 0, |d| d.border_t_1().border_color(hsla(t.border))).child(cb),
            );
        }
        card.into_any_element()
    }
}

/// What the gallery's problem line says.
const PROBLEM: &str = "Could not reach the server. Check the connection and try again.";

impl Gallery {
    /// What a click is answered with, and what a dialog and a panel say when a try failed.
    fn answers(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = *chrome(cx);
        let close = cx.listener(|this, _: &_, _, cx| {
            this.problem.clear();
            cx.notify();
        });
        let fail = cx.listener(|this, _: &_, _, cx| {
            this.problem.set(PROBLEM);
            cx.notify();
        });
        let button =
            |id: &'static str, label: &'static str| Button::new(id, label).size(Size::Compact);
        let buttons = div()
            .flex()
            .gap(px(10.0))
            .child(button("flash", "Flash").on_press(|_, window, cx| flash(window, cx, "Copied")))
            .child(button("flash-refused", "Refused").on_press(|_, window, cx| {
                flash_refused(window, cx, "That pane is closed");
            }))
            .child(button("fail", "Fail").on_press(fail));
        div()
            .w(px(420.0))
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(buttons)
            .child(self.problem.line(&t))
            .children(self.problem.row("problem", &t, close))
            .into_any_element()
    }

    /// The states' marks in the order of their words: working, needs you, done.
    fn marks(&self, cx: &mut Context<Self>) -> AnyElement {
        use trunkr_pulse::state::AgentState;
        let t = *chrome(cx);
        let row = |size: f32| {
            let marks = [AgentState::Working, AgentState::NeedsYou, AgentState::Done]
                .map(|state| crate::workspace::state_mark(state, t.ground, size, &t));
            div().flex().items_center().gap(px(12.0)).children(marks)
        };
        div().flex().flex_col().gap(px(10.0)).child(row(7.0)).child(row(12.0)).into_any_element()
    }

    /// The switch (#580): on, off, focused, and greyed out under a switch that is off.
    fn switches(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut row = div().flex().items_center().gap(px(18.0));
        for (i, on) in self.switches.into_iter().enumerate() {
            row = row.child(Switch::new(("switch", i), on).on_toggle(cx.listener(
                move |this, on: &bool, _, cx| {
                    this.switches[i] = *on;
                    this.set_status(format!("Switch {i}: {}", if *on { "on" } else { "off" }), cx);
                },
            )));
        }
        row.child(Switch::new("switch-focus", true).force(ForcedState::Focus))
            .child(Switch::new("switch-off", true).disabled(true))
            .into_any_element()
    }
}

/// A group heading.
fn section(title: &'static str, body: AnyElement, cx: &mut Context<Gallery>) -> AnyElement {
    let t = *chrome(cx);
    div()
        .flex()
        .flex_col()
        .child(
            div()
                .mb(px(8.0))
                .mx(px(2.0))
                .text_size(px(12.0))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(hsla(t.text_faint))
                .child(title),
        )
        .child(body)
        .into_any_element()
}

impl Render for Gallery {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let buttons = self.buttons(cx);
        let icons = self.icon_buttons(cx);
        let checks = self.checkboxes(cx);
        let switches = self.switches(cx);
        let marks = self.marks(cx);
        let answers = self.answers(cx);
        let premium = self.premium(cx);
        let providers = self.providers(cx);
        let list = self.list(cx);
        let selects = div()
            .w(px(420.0))
            .flex()
            .flex_col()
            .gap(px(10.0))
            .children(self.selects.iter().cloned())
            .into_any_element();
        let fields = div()
            .w(px(420.0))
            .flex()
            .flex_col()
            .gap(px(10.0))
            .children(self.fields.iter().cloned())
            .child(self.area.clone())
            .into_any_element();
        let content = trunkr_ui::tabbing(div().id("gallery"))
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::focus_field))
            .on_action(cx.listener(Self::focus_area))
            .on_action(cx.listener(Self::scroll_list_to_end))
            .on_action(cx.listener(Self::show_toast))
            .on_action(cx.listener(Self::show_long_toast))
            .on_action(cx.listener(Self::show_flash))
            .on_action(cx.listener(Self::focus_info))
            .on_action(cx.listener(Self::open_context_menu))
            .on_action(cx.listener(Self::open_floating_menu))
            .on_action(cx.listener(Self::open_long_menu))
            .on_action(cx.listener(Self::open_grammar_menu))
            .on_action(cx.listener(Self::open_grammar_submenu))
            .on_action(cx.listener(Self::focus_select))
            .on_action(cx.listener(Self::open_select))
            .on_action(cx.listener(Self::open_confirm))
            .on_action(cx.listener(Self::open_prompt))
            .on_action(cx.listener(Self::open_stacked))
            .on_action(cx.listener(Self::open_vanishing))
            .on_action(cx.listener(Self::open_form_select))
            .on_action(cx.listener(Self::open_form_info))
            .on_action(cx.listener(Self::open_premium_card))
            .on_action(cx.listener(Self::set_theme))
            .size_full()
            .overflow_y_scroll()
            .bg(hsla(t.ground))
            .text_color(hsla(t.text))
            .font_family(ui_font())
            .line_height(gpui::relative(tokens::LINE_HEIGHT))
            .p(px(24.0))
            .flex()
            .flex_col()
            .gap(px(26.0))
            .child(div().text_size(px(tokens::UI_FONT_SM)).text_color(hsla(t.text_dim)).child(
                format!(
                    "{}{}",
                    self.status,
                    if self.focus.is_focused(window) { "  ·  Focus: gallery" } else { "" }
                ),
            ))
            .child(
                div()
                    .flex()
                    .gap(px(20.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(26.0))
                            .child(section("BUTTONS", buttons, cx))
                            .child(section("ICON-BUTTONS", icons, cx))
                            .child(section("LISTS", list, cx))
                            .child(section("STATE MARKS", marks, cx))
                            .child(section("FLASHES AND PROBLEMS", answers, cx)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(26.0))
                            .child(section("PREMIUM", premium, cx))
                            .child(section("SELECTS", selects, cx))
                            .child(section("TEXT FIELDS", fields, cx))
                            .child(section("CHECKBOXES", checks, cx))
                            .child(section("SWITCHES", switches, cx)),
                    )
                    .child(section("SIGN-IN", providers, cx)),
            );
        trunkr_ui::window_root(content, &self.overlay)
    }
}
