//! What the picked commit says and changed, under the list: its message, who wrote it and when, its
//! number, and its files.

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
        let names = self.listed.read.as_ref().and_then(|read| read.names(id));
        let names = names.map(|names| small().flex().child(cut_text("git-history-names", names)));
        // A commit far below, asked for in the menu, is read down to.
        let seeks = self.seek.is_some().then_some("Loading\u{2026}");
        let about = small()
            .flex()
            .flex_none()
            .gap(px(tokens::SPACE_MD))
            .child(cut_text("git-history-who", who_and_when(commit)).min_w(px(0.0)))
            .children(seeks)
            .child(div().flex_1())
            .child(hash.text_color(hsla(t.text_faint)));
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
            .child(letter_mark(letter, &file.entry, t))
            .child(name(tip, &file.entry, t))
            .child(counts.whitespace_nowrap());
        let show = cx.listener(move |_, _: &Pressed, _, cx| {
            cx.emit(HistoryOut::File(picked.clone(), at));
        });
        side(pressable(id, row, tokens::RADIUS_XS, show))
    }
}

/// "1,234 files". `more`: than the list takes.
fn how_many(files: usize, more: bool) -> String {
    match files {
        _ if more => format!("Only the first {} files", grouped(files)),
        1 => "1 file".into(),
        _ => format!("{} files", grouped(files)),
    }
}

/// How many files there are and how many lines, over them.
fn files_head(found: &Found, t: &ChromeTheme) -> AnyElement {
    let files = &found.picked.files;
    let said = how_many(files.len(), found.more);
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
            let tip = "There are more. The list ends here";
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

#[cfg(test)]
mod tests {
    use super::*;

    /// In the words of the list of changes.
    #[test]
    fn a_list_of_files_that_is_cut_says_so() {
        let said = [(1, false), (2_000, false), (2_000, true)].map(|(n, more)| how_many(n, more));
        assert_eq!(said, ["1 file", "2,000 files", "Only the first 2,000 files"]);
    }
}
