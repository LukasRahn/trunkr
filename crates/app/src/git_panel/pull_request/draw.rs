//! What the part "Pull request" looks like: one line and a button where there is none and none can be
//! made, the form for a new one, and the one there is with its checks.

use super::*;
use crate::workspace::projects::shown_folder_on;

/// A line in the middle, and the button that helps.
struct Say {
    /// `None`: the button says it all.
    line: Option<String>,
    /// On the line, else on the button.
    tip: Option<String>,
    help: Option<Help>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Help {
    TryAgain,
    GetGh,
    /// The command that signs in, or puts the project on GitHub: the user runs it.
    Copy(String),
    Publish,
}

/// Makes a project's repository on GitHub, for nobody else to see, and pushes what is committed.
const CREATE: &str = "gh repo create --source=. --private --push";

impl Help {
    fn label(&self) -> &'static str {
        match self {
            Help::TryAgain => "Try again",
            Help::GetGh => "Get gh",
            Help::Copy(_) => "Copy command",
            Help::Publish => "Publish branch",
        }
    }
}

fn say(line: impl Into<String>, help: Option<Help>) -> Say {
    Say { line: Some(line.into()), tip: None, help }
}

/// Why nothing was found out. `server`: what the one gh runs on is called.
fn say_trouble(trouble: &Trouble, server: Option<&str>) -> Say {
    let line = trouble.line();
    match trouble {
        Trouble::NoGh => match server {
            Some(server) => say(format!("Pull requests need gh on {server}"), Some(Help::TryAgain)),
            None => say(line, Some(Help::GetGh)),
        },
        Trouble::SignedOut(host) => {
            let command = format!("gh auth login --hostname {host}");
            let tip = server.map_or_else(|| command.clone(), |on| format!("On {on}: {command}"));
            Say { tip: Some(tip), ..say(line, Some(Help::Copy(command))) }
        }
        Trouble::Limited(until) => say(limited(*until), None),
        Trouble::Offline | Trouble::Failed(_) | Trouble::Cancelled => {
            say(line, Some(Help::TryAgain))
        }
        Trouble::NoAccess(_) => say(line, Some(Help::TryAgain)),
    }
}

/// Without any remote there is a way to GitHub. `no_gh`: it begins with getting gh.
fn say_no_github(here: &Here, no_gh: bool) -> Say {
    let line = "This project is not on GitHub";
    if here.standing.has_remote() || no_gh {
        let help = (!here.standing.has_remote()).then_some(Help::GetGh);
        return Say { tip: Some("Pull requests show here once it is".into()), ..say(line, help) };
    }
    // In a worktree, or a folder of the project, gh finds no repository.
    let (at, common) = (&here.at, &here.at.common_dir);
    let main = common.parent().filter(|_| common.ends_with(".git"));
    let folder = main.map_or(at.root.as_str().into(), |main| main.to_string_lossy());
    let on = here.server.as_ref().map(|on| format!("On {on}, in ")).unwrap_or("In ".into());
    let tip = Some(format!("{on}{}: {CREATE}", shown_folder_on(&at.disk, &folder)));
    Say { tip, ..say(line, Some(Help::Copy(CREATE.into()))) }
}

fn limited(until: u64) -> String {
    let at = clock_label(i64::try_from(until).unwrap_or_default());
    format!("GitHub limits requests. Next try {at}")
}

impl PullRequests {
    /// The one line that stands for all, while there is no pull request and no form.
    fn say(&self) -> Option<Say> {
        let here = self.here.as_ref()?;
        if here.head.is_none() {
            return Some(say("No commits yet", None));
        }
        if here.branch.is_none() {
            return Some(say("No branch here", None));
        }
        let kept = self.now()?;
        match (self.found(), &kept.trouble) {
            (None, None) => None,
            (None, Some(trouble)) => Some(say_trouble(trouble, here.server.as_deref())),
            (Some(Found::NoGitHub), _) => Some(say_no_github(here, self.no_gh)),
            (Some(Found::Default), _) => Some(say("Pull requests start on another branch", None)),
            (Some(Found::Unpublished), _) if here.standing.fresh => {
                Some(say("No commits on this branch yet", None))
            }
            (Some(Found::Unpublished), _) => {
                let tip = Some("A pull request needs the branch on GitHub".into());
                Some(Say { line: None, tip, help: Some(Help::Publish) })
            }
            (Some(Found::None(_) | Found::Pull(_)), _) => None,
        }
    }

    fn render_say(&self, say: Say, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let alone = say.line.is_none();
        let copies = matches!(say.help, Some(Help::Copy(_)));
        let on_button = say.tip.clone().filter(|_| alone || copies);
        let on_line = say.tip.filter(|_| !alone);
        let line = say.line.map(|line| match on_line {
            Some(tip) => Tip::new("pull-say", tip, line),
            None => cut_text("pull-say", line),
        });
        let line = line.map(|line| line.max_w_full().text_color(hsla(t.text_faint)));
        let button = say.help.map(|help| {
            let look = if alone { ButtonVariant::Primary } else { ButtonVariant::Standard };
            let button = Button::new("pull-help", help.label()).variant(look).size(Size::Compact);
            button.on_press(cx.listener(move |this, _: &Pressed, window, cx| match &help {
                Help::TryAgain => this.refresh(cx),
                Help::GetGh => open_link(GET_GH, cx),
                Help::Copy(command) => {
                    cx.write_to_clipboard(ClipboardItem::new_string(command.clone()));
                    flash(window, cx, "Copied");
                }
                Help::Publish => cx.emit(PullOut::Push),
            }))
        });
        let button = button.map(|button| match on_button {
            Some(tip) => Tip::new("pull-help-tip", tip, button).into_any_element(),
            None => button.into_any_element(),
        });
        middle().children(line).children(button)
    }

    /// Why what is on screen is not the newest.
    fn render_stale(&self, kept: &Kept, t: &ChromeTheme) -> Option<Div> {
        let line = match kept.trouble.as_ref()? {
            Trouble::Limited(until) => limited(*until),
            trouble => format!("Not up to date: {}", trouble.line()),
        };
        let line = cut_text("pull-stale", line).text_color(hsla(t.warning));
        Some(div().flex().text_size(px(tokens::UI_FONT_XS)).child(line))
    }

    fn render_form(
        &self,
        here: &Here,
        kept: &Kept,
        blank: &Blank,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let new = &kept.form.as_ref()?.new;
        let base = visible_name(&new.base);
        let into = div()
            .id("pull-base")
            .debug_selector(|| "pull-base".into())
            .flex()
            .items_center()
            .min_w(px(0.0))
            .gap(px(tokens::SPACE_XS))
            .h(px(tokens::ROW_H))
            .px(px(tokens::SPACE_SM))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
            .hover(|s| s.bg(hsla(t.hover)))
            .child(cut_text("pull-base-name", format!("Into {base}")))
            .child(icon(icons::CHEVRON, 12.0).flex_none().text_color(hsla(t.text_faint)))
            .child(menu_anchor(Align::Left));
        let bases = cx.listener(|this, _: &Pressed, window, cx| {
            this.base_menu(window.mouse_position(), window, cx)
        });
        let into = pressable("pull-base", into, tokens::RADIUS_XS, bases);
        let draft = Checkbox::new("pull-draft", new.draft).title("Draft").dense().on_toggle(
            cx.listener(|this, draft: &bool, _, cx| {
                if let Some(form) = this.form() {
                    form.new.draft = *draft;
                    cx.notify();
                }
            }),
        );
        let nothing = blank.proposal.commits == Some(0) && here.to_push() == 0;
        let label = match kept.does {
            Some(Does::Push) => "Pushing\u{2026}",
            Some(_) => "Creating\u{2026}",
            None if here.to_push() > 0 => "Push and create",
            None => "Create pull request",
        };
        let create = Button::new("pull-create", label)
            .variant(ButtonVariant::Primary)
            .size(Size::Compact)
            .busy(kept.does.is_some())
            .disabled(nothing)
            .on_press(cx.listener(|this, _: &Pressed, window, cx| this.create(window, cx)));
        let note = nothing.then(|| {
            let line = format!("{base} has all of its commits");
            cut_text("pull-nothing", line).max_w_full().text_color(hsla(t.text_faint))
        });
        let field = |label: &'static str, field: AnyElement| {
            let label = div().text_size(px(tokens::UI_FONT_XS)).child(label);
            let label = label.text_color(hsla(t.text_dim));
            div().flex().flex_col().gap(px(tokens::SPACE_XS)).child(label).child(field)
        };
        let title = div().debug_selector(|| "pull-title".into()).child(self.title.clone());
        // The field is as high with the button as without.
        let write = self.render_write(here, blank, t, cx);
        let foot = if write.is_some() { (FOOT, ROWS - 1) } else { (NO_FOOT, ROWS) };
        self.text.update(cx, |area, _| area.set_foot(foot.0, foot.1));
        let write = write.map(|write| {
            crate::git_panel::keeps_keys(div())
                .absolute()
                .right(px(6.0))
                .bottom(px(6.0))
                .child(write)
        });
        let text = div().relative().debug_selector(|| "pull-text-field".into());
        let text = text.child(self.text.clone()).children(write);
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(tokens::SPACE_SM))
                .px(px(tokens::SPACE_MD))
                .child(field("Title", title.into_any_element()))
                .child(field("Description", text.into_any_element()))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(tokens::SPACE_SM))
                        // The words stand under the fields, their ground beside them.
                        .ml(px(-tokens::SPACE_SM))
                        .child(into)
                        .child(div().flex_none().child(draft)),
                )
                .children(note)
                .child(div().flex().child(create))
                .children(self.render_stale(kept, t)),
        )
    }

    fn base_menu(&mut self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        /// More are not chosen from a menu.
        const MOST: usize = 30;
        let Some(kept) = self.now() else { return };
        let (Some(blank), Some(form)) = (kept.blank(), &kept.form) else { return };
        let this = cx.weak_entity();
        let item = |name: &String| {
            let (this, base) = (this.clone(), name.clone());
            let item = MenuItem::item(visible_name(name), move |_, cx| {
                let _ = this.update(cx, |this, cx| this.choose_base(base.clone(), cx));
            });
            item.icon(icons::BRANCH).current(*name == form.new.base)
        };
        let items = blank.bases.iter().take(MOST).map(item).collect();
        open_dropdown(window, cx, MenuFamily::Floating, at, items);
    }

    fn render_pull(
        &self,
        here: &Here,
        kept: &Kept,
        shown: &Shown,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let pull = &shown.pull;
        let open = pull.stage == Stage::Open;
        let url = pull.url();
        let page = nav_button("pull-open", icons::OUTSIDE, t).debug_selector(|| "pull-open".into());
        let show = move |_: &Pressed, _: &mut Window, cx: &mut App| open_link(&url, cx);
        let page = pressable("pull-open", page, tokens::RADIUS_XS, show);
        let title = div()
            .flex()
            .items_start()
            .gap(px(tokens::SPACE_XS))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .pt(px(3.0))
                    .line_clamp(3)
                    .font_weight(FontWeight::MEDIUM)
                    .child(format!("#{} {}", pull.number, visible_name(&pull.title))),
            )
            .child(Tip::new("pull-open-tip", "Open on GitHub", page).flex_none());
        let (word, colour) = match pull.stage {
            Stage::Open if pull.draft => ("Draft", t.text_dim),
            Stage::Open => ("Open", t.text),
            Stage::Merged => ("Merged", t.text),
            Stage::Closed => ("Closed", t.text),
        };
        let way = format!("{} \u{2192} {}", visible_name(&pull.branch), visible_name(&pull.base));
        let state = div()
            .flex()
            .gap(px(tokens::SPACE_SM))
            .child(div().flex_none().text_color(hsla(colour)).child(word))
            .child(cut_text("pull-way", way));
        let review = pull.review.filter(|_| open).map(|review| {
            let bad = review == "Changes requested";
            div().text_color(hsla(if bad { t.warning } else { t.text_dim })).child(review)
        });
        let about = div()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .pt(px(tokens::SPACE_XS))
            .pb(px(tokens::SPACE_SM))
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text_dim))
            .child(state)
            .children(review)
            .children(self.render_stale(kept, t));
        let head = div().px(px(tokens::SPACE_MD)).child(title).child(about);
        let steps = match pull.stage {
            Stage::Open => Some(self.render_steps(here, kept, shown, t, cx)),
            Stage::Merged => self.render_finish(here, pull, cx),
            Stage::Closed => None,
        };
        div()
            .flex()
            .flex_col()
            .child(head)
            .children(self.render_text(kept, t, cx))
            .children(self.render_all_of(t, cx).filter(|_| open))
            .child(self.render_checks(pull, kept, t, cx))
            .children(steps)
            .children(self.render_talk(kept, t, cx))
    }

    /// The way to all that the branch changed.
    fn render_all_of(&self, t: &ChromeTheme, cx: &App) -> Option<Div> {
        let panel = self.panel.upgrade()?;
        let row = panel.read(cx).render_all_of("pull-all-of-branch", self.panel.clone(), t, cx)?;
        // Its sign stands under the title, its ground beside it.
        Some(div().px(px(tokens::SPACE_XS)).child(row))
    }

    /// "Update from main", where that is what it waits for.
    fn render_update(&self, shown: &Shown, cx: &mut Context<Self>) -> Option<AnyElement> {
        let from = shown.from.clone().filter(|_| shown.pull.is_behind())?;
        let base = visible_name(&shown.pull.base);
        let running = self.panel.upgrade().is_some_and(|panel| panel.read(cx).job().is_some());
        let button = Button::new("pull-update", format!("Update from {base}"))
            .variant(ButtonVariant::Primary)
            .size(Size::Compact)
            .disabled(running)
            .on_press(cx.listener(move |_, _: &Pressed, _, cx| {
                cx.emit(PullOut::Update(from.clone()));
            }));
        let tip = format!("Merges {base} into this branch and pushes it");
        Some(Tip::new("pull-update-tip", tip, button).into_any_element())
    }

    /// What is left to do here for a pull request that was merged.
    fn render_finish(
        &self,
        here: &Here,
        pull: &PullRequest,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let workspace = self.panel.upgrade()?.read(cx).workspace.upgrade()?;
        let (disk, root) = (&here.at.disk, &here.at.root);
        let tip = workspace.read(cx).finish_tip(disk, root, &pull.base)?;
        let busy = workspace.read(cx).is_finishing(disk, root);
        let (key, pull) = (here.key()?, RowPull::from(pull));
        let button = Button::new("pull-done", "Finish")
            .variant(ButtonVariant::Primary)
            .size(Size::Compact)
            .busy(busy)
            .on_press(cx.listener(move |_, _: &Pressed, _, cx| {
                cx.emit(PullOut::Finish(key.clone(), pull.clone()))
            }));
        let button = Tip::new("pull-done-tip", tip, button);
        Some(div().flex().px(px(tokens::SPACE_MD)).pt(px(tokens::SPACE_SM)).child(button))
    }

    fn render_checks(
        &self,
        pull: &PullRequest,
        kept: &Kept,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let tally = Tally::of(&pull.checks);
        let colour = if tally.failed > 0 { t.text } else { t.text_dim };
        // Those that need nobody are listed on a press.
        let over = |check: &&Check| matches!(check.state, State::Passed | State::Skipped);
        let (rest, now): (Vec<_>, Vec<_>) =
            pull.checks.iter().enumerate().partition(|(_, check)| over(check));
        let alone = now.is_empty();
        let mut rows: Vec<AnyElement> =
            now.into_iter().map(|(at, check)| self.render_check(at, check, kept, t, cx)).collect();
        let over = Tally { passed: tally.passed, skipped: tally.skipped, ..Tally::default() };
        let unfolds = |row: gpui::Stateful<Div>, cx: &mut Context<Self>| {
            let unfold = cx.listener(|this, _: &Pressed, _, cx| {
                this.all = !this.all;
                cx.notify();
            });
            pressable("pull-passed", row, tokens::RADIUS_XS, unfold).into_any_element()
        };
        let over_row = || row("pull-passed".into(), t);
        let line = cut_text("pull-tally", tally.line());
        let head = div().text_color(hsla(colour));
        let head = if alone && !rest.is_empty() {
            let glyph = if self.all { icons::CHEVRON } else { icons::RIGHT };
            let glyph = icon(glyph, SIGN).flex_none().text_color(hsla(t.text_faint));
            head.child(unfolds(over_row().child(glyph).child(line), cx))
        } else {
            head.flex().items_center().h(px(tokens::ROW_H)).px(px(tokens::SPACE_MD)).child(line)
        };
        if !alone && !rest.is_empty() {
            let word = if self.all { "Hide" } else { "Show" };
            // Under the names, not under the signs before them.
            let line = div().pl(px(SIGN + tokens::SPACE_SM)).text_color(hsla(t.text_dim));
            let line = line.child(format!("{word} {}", over.line()));
            rows.push(unfolds(over_row().child(line), cx));
        }
        if self.all {
            let check = |(at, check)| self.render_check(at, check, kept, t, cx);
            rows.extend(rest.into_iter().map(check));
        }
        div().flex().flex_col().child(head).children(rows)
    }

    fn render_check(
        &self,
        at: usize,
        check: &Check,
        kept: &Kept,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = SharedString::from(format!("pull-check-{at}"));
        let (glyph, colour) = match check.state {
            State::Failed => (icons::CLOSE, t.danger),
            State::Running => (icons::RUNS, t.warning),
            State::Cancelled => (icons::OFF, t.text_faint),
            State::Passed => (icons::CHECK, t.added),
            State::Skipped => (icons::MINUS, t.text_faint),
        };
        let again = check.job.filter(|_| check.state == State::Failed);
        let runs = again.is_some_and(|job| kept.does == Some(Does::Again(job.run)));
        let mut end = Vec::new();
        end.extend(check.workflow.as_deref().map(visible_name));
        end.extend(check.took.map(duration));
        let end = div()
            .flex()
            .flex_none()
            .max_w(px(MOST_BESIDE))
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text_faint))
            .child(end.join(" \u{b7} "));
        let end = match again {
            Some(_) if runs => {
                let ring = motion::spinner(
                    SharedString::from(format!("{id}-runs")),
                    14.0,
                    hsla(t.text_dim),
                    cx,
                );
                div().flex_none().child(ring).into_any_element()
            }
            Some(job) => {
                let press = SharedString::from(format!("{id}-again"));
                let selector = press.clone();
                let button = row_button(press.clone(), icons::RELOAD, t)
                    .debug_selector(move || selector.to_string())
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        let shown = this.now().and_then(Kept::shown);
                        if let Some(pull) = shown.map(|shown| shown.pull.clone()) {
                            this.again(&pull, job, cx);
                        }
                    }));
                let tip = SharedString::from(format!("{press}-tip"));
                swap(BUTTON, end, Tip::new(tip, AGAIN, button)).into_any_element()
            }
            None => end.into_any_element(),
        };
        let name = visible_name(&check.name);
        let tip = match (&check.note, check.state) {
            (Some(note), _) => format!("{name} \u{b7} {note}"),
            (None, State::Running) => format!("{name} \u{b7} running"),
            (None, _) => name.clone(),
        };
        let name = div().overflow_hidden().whitespace_nowrap().text_ellipsis().child(name);
        let name = Tip::new(SharedString::from(format!("{id}-name")), tip, name);
        // With a word of its own it is told, else only a name that is cut.
        let name = if check.note.is_some() { name } else { name.when_cut() };
        let (own, menu, by_key) = (check.clone(), check.clone(), check.clone());
        let row = row(id.clone(), t)
            .child(icon(glyph, SIGN).flex_none().text_color(hsla(colour)))
            .child(name.flex_1().min_w(px(0.0)))
            .child(end)
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    this.check_menu(menu.clone(), e.position, window, cx)
                }),
            );
        // It has nothing to open.
        if check.page.is_none() {
            return row.cursor_default().into_any_element();
        }
        let drawn = Rc::default();
        let row = row.child(probe(&drawn)).on_key_down(cx.listener(
            move |this, e: &KeyDownEvent, window, cx| {
                if asks_for_menu(e) {
                    this.check_menu(by_key.clone(), off_row(&drawn), window, cx);
                    cx.stop_propagation();
                }
            },
        ));
        let open =
            cx.listener(move |this, _: &Pressed, window, cx| this.open_check(&own, window, cx));
        pressable(id, row, tokens::RADIUS_XS, open).into_any_element()
    }

    /// What can be done with an open one, and why it cannot be merged.
    fn render_steps(
        &self,
        here: &Here,
        kept: &Kept,
        shown: &Shown,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let pull = &shown.pull;
        let busy = kept.does;
        let failed = !pull.failed().is_empty();
        let agents = self.panel.upgrade().filter(|_| failed);
        let tell = agents.map(|panel| {
            let all = panel.read(cx).agents(cx);
            let agents = all.len();
            let button = Button::new("pull-tell", "Send failures to the agent")
                .menu(agents > 1)
                .size(Size::Compact)
                .busy(busy == Some(Does::Logs))
                .disabled(agents == 0)
                .on_press(cx.listener(|this, _: &Pressed, _, cx| {
                    if this.does().is_none() {
                        cx.emit(PullOut::Agent);
                    }
                }));
            let button = div()
                .relative()
                .child(probe(&self.tell_at))
                .child(button)
                .children(notes::anchor(agents));
            let tip = notes::tip_of(&all, "Their names and the ends of their logs");
            Tip::new("pull-tell-tip", tip, button)
        });
        let press = |id: &'static str, label: SharedString, does: Does| {
            Button::new(id, label).size(Size::Compact).busy(busy == Some(does))
        };
        let to_push = here.to_push();
        // What GitHub said is about the commits before, and asked again already.
        let checks = kept.moved && to_push == 0 && !pull.draft;
        let merge = match checks {
            true => Merge::Not(STILL_CHECKING.into()),
            false => pull.merge(&shown.rules, to_push),
        };
        let (merge, why) = match merge {
            Merge::Draft => {
                let button = press("pull-finish", "Ready for review".into(), Does::Finish);
                let button = button
                    .on_press(cx.listener(|this, _: &Pressed, _, cx| this.finish(cx)))
                    .into_any_element();
                (Some(button), None)
            }
            Merge::Now => {
                let sure = pull.doubts().is_none();
                (Some(self.merge_button(&shown.rules.ways, sure, busy, cx)), None)
            }
            Merge::Not(why) => {
                // What the user can do about it stands there in its place.
                let push = (to_push > 0).then(|| {
                    press("pull-push", format!("Push {to_push}").into(), Does::Push)
                        .on_press(cx.listener(|_, _: &Pressed, _, cx| cx.emit(PullOut::Push)))
                        .into_any_element()
                });
                let update = || self.render_update(shown, cx).filter(|_| !checks);
                (push.or_else(update), Some(why))
            }
        };
        let why = why.map(|why| {
            div()
                .flex()
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.text_dim))
                .child(cut_text("pull-why-not", why))
        });
        div()
            .flex()
            .flex_col()
            .gap(px(tokens::SPACE_SM))
            .px(px(tokens::SPACE_MD))
            .pt(px(tokens::SPACE_SM))
            .children(why)
            .child(
                div().flex().flex_wrap().gap(px(tokens::SPACE_SM)).children(tell).children(merge),
            )
    }

    /// The one way the repository allows, or the menu of several. `sure`: nothing speaks against it.
    fn merge_button(
        &self,
        ways: &[Way],
        sure: bool,
        busy: Option<Does>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let button = |label: SharedString| {
            Button::new("pull-merge", label)
                .variant(if sure { ButtonVariant::Primary } else { ButtonVariant::Standard })
                .size(Size::Compact)
                .busy(busy == Some(Does::Merge))
        };
        if let &[way] = ways {
            let button = button(way_name(way).into()).on_press(
                cx.listener(move |this, _: &Pressed, window, cx| this.ask_merge(way, window, cx)),
            );
            return button.into_any_element();
        }
        let button = button("Merge".into()).menu(true).on_press(cx.listener(
            |this, _: &Pressed, window, cx| this.merge_menu(window.mouse_position(), window, cx),
        ));
        div().relative().child(button).child(menu_anchor(Align::Left)).into_any_element()
    }
}

/// What the workflow and the time take of a check's row at most: the name comes first.
const MOST_BESIDE: f32 = 120.0;
/// The size of the sign in front of a row.
pub(super) const SIGN: f32 = 14.0;

pub(super) fn row(id: SharedString, t: &ChromeTheme) -> gpui::Stateful<Div> {
    let selector = id.clone();
    div()
        .id(id)
        .debug_selector(move || selector.to_string())
        .group(ROW)
        .flex()
        .items_center()
        .gap(px(tokens::SPACE_SM))
        .h(px(tokens::ROW_H))
        .mx(px(tokens::SPACE_XS))
        .px(px(tokens::SPACE_SM))
        .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
        .cursor_pointer()
        .hover(|s| s.bg(hsla(t.hover)))
}

impl Render for PullRequests {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        // What the texts on screen say of their links, they say as they are drawn.
        self.texts.borrow_mut().begin();
        let kept = self.now();
        let content = match (self.say(), kept, &self.here) {
            (Some(say), ..) => self.render_say(say, &t, cx),
            (None, Some(kept), Some(here)) => {
                let content = match &kept.found {
                    Some(Found::Pull(shown)) => Some(self.render_pull(here, kept, shown, &t, cx)),
                    Some(Found::None(blank)) => {
                        let form = self.render_form(here, kept, blank, &t, cx);
                        let all =
                            self.render_all_of(&t, cx).map(|all| all.pb(px(tokens::SPACE_SM)));
                        form.map(|form| div().flex().flex_col().children(all).child(form))
                    }
                    _ => None,
                };
                match content {
                    Some(content) => div().flex_1().min_h(px(0.0)).child(
                        ScrollArea::new("pull-scroll", &self.scroll)
                            .stable_gutter()
                            .padding(0.0, tokens::SPACE_MD)
                            .child(content),
                    ),
                    None => {
                        let wait = || running("pull-reading", "Reading\u{2026}", &t, cx);
                        middle().children(self.slow.then(wait))
                    }
                }
            }
            (None, ..) => middle(),
        };
        div()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .on_action(cx.listener(Self::create_by_key))
            .on_action(cx.listener(Self::leave))
            .child(content)
    }
}

#[cfg(test)]
impl PullRequests {
    /// What it shows, line by line: the one line and its button, else the form or the pull request.
    pub(in crate::git_panel) fn says(&self) -> Vec<String> {
        if let Some(say) = self.say() {
            let help = say.help.map(|help| help.label().to_owned());
            return say.line.into_iter().chain(help).collect();
        }
        let Some((here, kept)) = self.here.as_ref().zip(self.now()) else { return Vec::new() };
        let stale = kept.trouble.as_ref().map(|trouble| trouble.line());
        let mut lines = match &kept.found {
            Some(Found::None(_)) => {
                let new = &kept.form.as_ref().unwrap().new;
                vec!["New".into(), new.title.clone(), new.text.clone(), new.base.clone()]
            }
            Some(Found::Pull(shown)) => {
                let pull = &shown.pull;
                let mut lines = vec![format!("#{} {:?}", pull.number, pull.stage)];
                lines.push(Tally::of(&pull.checks).line());
                lines.push(format!("{:?}", pull.merge(&shown.rules, here.to_push())));
                lines
            }
            _ => vec!["Reading".into()],
        };
        lines.extend(stale);
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WHEN a project has no remote THEN the command to copy makes a private repository and says where
    /// it is to be run, also for a worktree, where gh refuses it. Without gh that comes first, and a
    /// project that is somewhere else is offered nothing.
    #[test]
    fn a_project_that_is_nowhere_is_shown_the_way_to_github() {
        let here = |root: &str, server: Option<&str>, remotes: &[&str]| Here {
            at: RepoAt {
                root: root.into(),
                git_dir: "/code/shop/.git/worktrees/pay".into(),
                common_dir: "/code/shop/.git".into(),
                disk: server.map_or(Disk::Here, |id| Disk::Server(id.into())),
            },
            server: server.map(str::to_owned),
            branch: Some("main".into()),
            head: Some("a".repeat(40)),
            standing: Standing {
                remotes: remotes.iter().map(|name| name.to_string()).collect(),
                ..Standing::default()
            },
        };
        let said = |here: &Here, no_gh| {
            let say = say_no_github(here, no_gh);
            assert_eq!(say.line.as_deref(), Some("This project is not on GitHub"));
            (say.tip.unwrap(), say.help)
        };
        let command = "gh repo create --source=. --private --push";
        let copy = Some(Help::Copy(command.into()));
        let way = format!("In {}: {command}", shown_folder_on(&Disk::Here, "/code/shop"));
        assert_eq!(said(&here("/code/shop", None, &[]), false), (way.clone(), copy.clone()));
        assert_eq!(said(&here("/code/pay", None, &[]), false), (way, copy.clone()));
        let there = shown_folder_on(&Disk::Server("box".into()), "/code/shop");
        let there = format!("On box, in {there}: {command}");
        assert_eq!(said(&here("/code/shop", Some("box"), &[]), false), (there, copy));
        assert_eq!(said(&here("/code/shop", None, &[]), true).1, Some(Help::GetGh));
        assert_eq!(said(&here("/code/shop", None, &["lab"]), false).1, None);
    }
}
