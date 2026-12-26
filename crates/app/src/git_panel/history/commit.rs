//! What the picked commit says and changed, under the list: its message, who wrote it and when, the
//! commits it goes back to, and its files.

use super::*;

impl History {
    /// What the picked commit says and changed.
    pub(super) fn render_details(
        &self,
        pick: &Pick,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let commit = &pick.commit;
        let small = || div().text_size(px(tokens::UI_FONT_XS)).text_color(hsla(t.text_dim));
        let close = nav_button("git-history-close", icons::CLOSE, t)
            .debug_selector(|| "git-history-close".into())
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.unpick(cx)));
        let head = div()
            .flex()
            .flex_none()
            .items_start()
            .gap(px(tokens::SPACE_XS))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .line_clamp(4)
                    .font_weight(FontWeight::MEDIUM)
                    .child(subject(commit)),
            )
            .child(Tip::new("git-history-close-tip", "Close (Esc)", close).flex_none());
        let rest = pick.found.as_ref().and_then(|found| found.rest.clone());
        let rest = rest.map(|rest| {
            // The gap is the text's own: it goes with it when the text gives way.
            div().flex().flex_col().min_h(px(0.0)).text_color(hsla(t.text_dim)).child(rest)
        });
        let id = commit.id;
        let hash = div()
            .id("git-history-copy")
            .debug_selector(|| "git-history-copy".into())
            .cursor_pointer()
            .hover(|s| s.text_color(hsla(t.text)))
            .child(id.short())
            .on_click(move |_, window, cx| copy(id.to_string(), window, cx));
        let hash = Tip::new("git-history-copy-tip", format!("{id}\nCopy"), hash).flex_none();
        let parents = self.render_parents(commit, t, cx);
        let names = self.listed.read.as_ref().and_then(|read| read.names(id));
        let names = names.map(|names| small().flex().child(cut_text("git-history-names", names)));
        let about = small()
            .flex()
            .flex_none()
            .flex_wrap()
            .gap_x(px(tokens::SPACE_MD))
            .child(cut_text("git-history-who", who_and_when(commit)))
            .child(div().flex().gap(px(tokens::SPACE_MD)).child(hash).child(parents));
        let text = div()
            .flex()
            .flex_col()
            .min_h(px(0.0))
            .gap(px(tokens::SPACE_XS))
            .px(px(tokens::SPACE_MD))
            .pb(px(tokens::SPACE_XS))
            .child(head)
            .children(rest)
            .children(names)
            .child(about);
        let files = match (&pick.found, &pick.failed) {
            (Some(found), _) => self.render_files(pick, found, t, cx),
            (None, Some(why)) => {
                let line = cut_text("git-history-no-files", why.clone()).max_w_full();
                middle().child(line.text_color(hsla(t.text_faint))).into_any_element()
            }
            (None, None) if pick.slow => {
                let wait = running("git-history-files", "Reading\u{2026}", t, cx);
                middle().child(wait).into_any_element()
            }
            (None, None) => middle().into_any_element(),
        };
        div()
            .flex_none()
            .h(relative(self.share))
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .child(self.render_divider(t, cx))
            .child(text)
            .child(files)
    }

    fn render_parents(&self, commit: &Commit, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let word = match commit.parents.len() {
            0 => "first commit",
            1 => "parent",
            _ => "parents",
        };
        let ends = self.listed.read.as_ref().is_none_or(Read::at_end);
        let parents = commit.parents.iter().enumerate().map(|(at, &id)| {
            let listed = self.listed.read.as_ref().is_some_and(|read| read.row_of(id).is_some());
            let link = div()
                .id(("git-parent", at))
                .debug_selector(move || format!("git-parent-{id}"))
                .child(id.short());
            if !listed && ends {
                return Tip::new(("git-parent-tip", at), OLDER, link).into_any_element();
            }
            link.cursor_pointer()
                .text_color(hsla(t.text))
                .hover(|s| s.underline())
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    window.focus(&this.focus, cx);
                    this.go_to(id, cx)
                }))
                .into_any_element()
        });
        let parents: Vec<AnyElement> = parents.collect();
        let seeks = self.seek.is_some().then_some("Loading\u{2026}");
        div()
            .flex()
            .flex_wrap()
            .gap(px(tokens::SPACE_XS))
            .child(word)
            .children(parents)
            .children(seeks)
    }

    fn render_files(
        &self,
        pick: &Pick,
        found: &Found,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let files = &found.picked.files;
        if files.is_empty() {
            let line = div().text_color(hsla(t.text_faint)).child("No files changed");
            return middle().child(line).into_any_element();
        }
        let rows = cx.processor(|this, range: Range<usize>, _, cx| {
            let t = *chrome(cx);
            let found = this.listed.pick.as_ref().and_then(|pick| pick.found.as_ref());
            let Some(found) = found else { return Vec::new() };
            let picked = &found.picked;
            let row = |row: usize| match row.checked_sub(1) {
                None => files_head(found, &t),
                Some(at) => this.render_file(picked, at, &t, cx),
            };
            range.filter(|&at| at <= picked.files.len()).map(row).collect()
        });
        let list = UniformScroll::new("git-commit-files", &pick.files, files.len() + 1, rows);
        let half = f32::from(self.body_at.get().size.height) * self.share / 2.0;
        let least = (tokens::ROW_H * (1.0 + files.len() as f32)).min(half);
        div()
            .flex_1()
            // A long message leaves them half the room.
            .min_h(px(least))
            .flex()
            .flex_col()
            .pb(px(tokens::SPACE_XS))
            .child(div().flex_1().min_h(px(0.0)).child(list))
            .into_any_element()
    }

    fn render_file(
        &self,
        picked: &Arc<Picked>,
        at: usize,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let file = &picked.files[at];
        let open = self
            .open_file
            .as_ref()
            .is_some_and(|(id, path)| *id == picked.id && *path == file.entry.path);
        let id = SharedString::from(format!("git-commit-file-{}", file.entry.path));
        let tip = SharedString::from(format!("{id}-name"));
        let letter = SharedString::from(format!("{id}-letter"));
        let counts = lines(file.lines, t).flex_none().text_size(px(tokens::UI_FONT_XS));
        let picked = picked.clone();
        let row = row_box(id.clone(), open, t)
            .pl(px(tokens::SPACE_SM))
            .gap(px(tokens::SPACE_SM))
            .child(letter_mark(letter, &file.entry, Group::Staged, t))
            .child(name(tip, &file.entry, t))
            .child(counts.whitespace_nowrap());
        let show = cx.listener(move |_, _: &Pressed, _, cx| {
            cx.emit(HistoryOut::File(picked.clone(), at));
        });
        side(pressable(id, row, tokens::RADIUS_XS, show))
    }
}

/// How many files there are and how many lines, over them.
fn files_head(found: &Found, t: &ChromeTheme) -> AnyElement {
    let files = &found.picked.files;
    let said = match (found.more, files.len()) {
        (true, _) => format!("Showing {} files", grouped(files.len())),
        (false, 1) => "1 file".into(),
        (false, count) => format!("{} files", grouped(count)),
    };
    let (added, removed) = files
        .iter()
        .filter_map(|file| file.lines.flatten())
        .fold((0u32, 0u32), |(added, removed), (a, r)| {
            (added.saturating_add(a), removed.saturating_add(r))
        });
    let said = match found.picked.parent.filter(|_| found.merge) {
        Some(parent) => {
            let tip = format!("Compared with its first parent, {}", parent.short());
            Tip::new("git-history-merge", tip, said).into_any_element()
        }
        None if found.more => {
            let tip = format!("The list ends at {}", grouped(MAX_FILES));
            Tip::new("git-history-more", tip, said).into_any_element()
        }
        None => said.into_any_element(),
    };
    side(
        div()
            .flex()
            .items_center()
            .justify_between()
            .h(px(tokens::ROW_H))
            .px(px(tokens::SPACE_SM))
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text_faint))
            .child(said)
            .child(lines(Some(Some((added, removed))), t)),
    )
}
