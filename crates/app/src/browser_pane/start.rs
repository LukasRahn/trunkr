//! What a browser pane's stage shows besides a page: the rows while the address field is in use,
//! the start page, which has the same rows, and why a page did not load.

use super::*;

/// The heading over the servers that listen here.
const ON_THIS_PC: &str = if cfg!(windows) {
    "On this PC"
} else if cfg!(target_os = "macos") {
    "On this Mac"
} else {
    "On this computer"
};

/// The widest a row gets.
const ROWS_WIDTH: f32 = 640.0;
/// The longest search text a button shows, in characters.
const SEARCH_MAX: usize = 32;

/// The rows under the address field.
pub(super) struct Rows {
    pub list: Vec<Row>,
    /// The one Enter opens; without one Enter takes the text.
    pub at: Option<usize>,
    /// Why Enter does nothing with the text, in the first row's place.
    pub refusal: Option<&'static str>,
    /// They are the start page's: nothing is typed.
    pub start: bool,
}

impl Rows {
    /// Its place among what is drawn, for the scroll: under the headings, or the refusal.
    pub fn drawn_at(&self, at: usize) -> usize {
        let over = match self.start {
            true => (0..=at).filter(|ix| heading(&self.list, *ix).is_some()).count(),
            false => usize::from(self.refusal.is_some()),
        };
        at + over
    }

    /// The row Enter opens.
    pub fn picked(&self) -> Option<&Row> {
        self.list.get(self.at?)
    }
}

/// The heading over row `at` of the start page, where a group begins.
fn heading(list: &[Row], at: usize) -> Option<&'static str> {
    let server = |row: &Row| matches!(row.kind, RowKind::Server(_));
    let begins = at == 0 || server(&list[at]) != server(&list[at - 1]);
    begins.then(|| if server(&list[at]) { ON_THIS_PC } else { "Recent" })
}

/// A row's text and the faint one at its end.
fn row_texts(row: &Row, engine: Engine) -> (String, String) {
    let address = || {
        let (before, host, rest) = shown_address(&row.url);
        format!("{before}{host}{rest}")
    };
    let title = row.title.clone();
    match &row.kind {
        RowKind::Enter(Go::Search(_)) => (title, format!("Search with {}", engine.label())),
        RowKind::Enter(Go::File(path)) => {
            (title, path.parent().map(|folder| folder.display().to_string()).unwrap_or_default())
        }
        RowKind::Page if !title.is_empty() => (title, address()),
        _ => (address(), title),
    }
}

/// Why there is no page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Why {
    Load(LoadError),
    /// The leaf's HTML file may not be shown.
    File(Refusal),
    /// It is on a server that there is no way to ([`super::server`]).
    Away,
}

/// A load that brought no page, or a page that went away.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Failed {
    pub why: Why,
    /// The address that failed.
    pub url: String,
    /// What the user typed for it, where that was an address.
    pub typed: Option<String>,
}

/// What a button of the error page does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Remedy {
    /// Loads the address again: a new page where the old one is gone.
    Again,
    Back,
    /// Loads this one instead.
    Go(String),
    /// Past the certificate, on a server of this computer or its network.
    Trust,
    /// To the newest version of an agent's page.
    Newest,
    /// Asks for the way to the page's server.
    Connect,
}

impl Failed {
    /// The page itself went away: it is not under the error any more.
    pub fn page_died(&self) -> bool {
        matches!(
            self.why,
            Why::Load(LoadError::Crashed | LoadError::Hangs | LoadError::BrowserEnded)
        )
    }

    /// A server of this computer that does not answer yet: the pane asks until it does.
    pub fn waits(&self) -> bool {
        self.why == Why::Load(LoadError::Refused) && is_here(&self.url)
    }

    /// The title, and the faint line, which may be empty.
    pub fn says(&self) -> (&'static str, String) {
        let place = match self.url.starts_with("file:") {
            true => shown_address(&self.url).1,
            false => host_of(&self.url),
        };
        match &self.why {
            Why::Load(error) => {
                let (title, line) = error_text(error, &place);
                (title, if self.waits() { format!("{line}. Waiting for it") } else { line })
            }
            Why::File(refusal) => ("Can't load this page", refusal.text().to_owned()),
            Why::Away => ("Not connected to its server", place),
        }
    }

    /// Its buttons, two at most.
    pub fn remedies(&self, can_back: bool, engine: Engine) -> Vec<(String, Remedy)> {
        if self.page_died() {
            return vec![("Reload".into(), Remedy::Again)];
        }
        let mut buttons = vec![("Try again".into(), Remedy::Again)];
        let typed = self.typed.as_deref();
        let http = self.url.strip_prefix("https://").filter(|_| typed.is_some_and(scheme_guessed));
        match (&self.why, typed, http) {
            (Why::Load(LoadError::Certificate(_)), ..) => {
                if can_back {
                    buttons = vec![("Go back".into(), Remedy::Back)];
                }
                if MAY_TRUST && may_trust(&self.url).is_some() {
                    buttons.push(("Continue anyway".into(), Remedy::Trust));
                } else if can_back {
                    buttons.push(("Try again".into(), Remedy::Again));
                }
            }
            (Why::Load(LoadError::NoHost), Some(typed), _) => {
                let shown = match typed.char_indices().nth(SEARCH_MAX) {
                    Some((end, _)) => format!("{}\u{2026}", &typed[..end]),
                    None => typed.to_owned(),
                };
                let search = Remedy::Go(search_url(engine, typed));
                buttons.push((format!("Search for \"{shown}\""), search));
            }
            // The scheme was the app's guess: the site may have no https.
            (
                Why::Load(
                    LoadError::Refused
                    | LoadError::Timeout
                    | LoadError::Reset
                    | LoadError::Other(_),
                ),
                _,
                Some(rest),
            ) => buttons.push(("Try http".into(), Remedy::Go(format!("http://{rest}")))),
            _ => {}
        }
        buttons
    }
}

/// A faint line of the stage.
fn faint_line(text: impl Into<SharedString>, t: &ChromeTheme) -> Div {
    div()
        .text_size(px(tokens::UI_FONT_SM))
        .text_color(hsla(t.text_faint))
        .child(cut_text("bp-line", text))
}

impl BrowserPane {
    /// The rows while the address field is in use, else an empty pane's start page. Over a page
    /// that goes on showing they are a panel under the address; `width`: the pane's.
    pub(super) fn render_rows(
        &self,
        width: f32,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let start;
        let rows = match &self.rows {
            Some(rows) => rows,
            None if self.ready() && self.is_empty() => {
                let list = history::start_rows(&self.listening, cx);
                start = Rows { list, at: None, refusal: None, start: true };
                &start
            }
            None => return None,
        };
        let engine = history::engine(cx);
        let inset = || div().px(px(tokens::SPACE_SM));
        let title = |text: &'static str| {
            inset()
                .pt(px(tokens::SPACE_MD))
                .pb(px(tokens::SPACE_XS))
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.text_faint))
                .child(text)
                .into_any_element()
        };
        let mut drawn: Vec<AnyElement> = Vec::new();
        if let Some(why) = rows.refusal {
            let line = faint_line(why, t).debug_selector(|| "bp-refusal".into());
            drawn.push(inset().py(px(tokens::SPACE_XS)).child(line).into_any_element());
        }
        for (ix, row) in rows.list.iter().enumerate() {
            drawn.extend(heading(&rows.list, ix).filter(|_| rows.start).map(title));
            drawn.push(self.render_row(ix, row, rows.at == Some(ix), engine, t, cx));
        }
        if rows.start {
            if rows.list.is_empty() {
                let line = faint_line("Type an address or a search", t);
                drawn.push(inset().pt(px(tokens::SPACE_MD)).child(line).into_any_element());
            }
            drawn.push(title("Feeds"));
            drawn.push(self.render_feeds(t, cx).into_any_element());
        }
        if LIES_UNDER && self.shows_page() {
            let (left, right) = Self::beside_address(width);
            let rows = drawn.into_iter().map(|part| div().flex_none().w_full().child(part));
            let area = ScrollArea::new("bp-rows", &self.rows_scroll).fit();
            let panel = div()
                .debug_selector(|| "bp-rows-panel".into())
                .absolute()
                .top_0()
                .left(px(left))
                .right(px(right))
                .max_h_full()
                .flex()
                .flex_col()
                .p(px(tokens::SPACE_XS))
                .bg(hsla(t.bg_elev))
                .border_1()
                .border_color(hsla(t.border))
                .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
                .shadow(vec![trunkr_ui::shadow(tokens::SHADOW_POPOVER)])
                .occlude();
            return Some(panel.font_family(ui_font()).child(area.children(rows)));
        }
        let drawn = drawn
            .into_iter()
            .map(|part| div().flex_none().w_full().max_w(px(ROWS_WIDTH)).mx_auto().child(part));
        let area = ScrollArea::new("bp-rows", &self.rows_scroll).padding(0.0, tokens::SPACE_SM);
        let list = div().absolute().top_0().left_0().size_full().p(px(tokens::SPACE_SM));
        Some(list.font_family(ui_font()).child(area.children(drawn)))
    }

    fn render_row(
        &self,
        ix: usize,
        row: &Row,
        picked: bool,
        engine: Engine,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (text, faint) = row_texts(row, engine);
        let (id, hover, row) = (ElementId::from(("bp-row", ix)), hsla(t.hover), row.clone());
        let el = div()
            .id(id.clone())
            .debug_selector(move || format!("bp-row-{ix}"))
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_MD))
            .min_h(px(tokens::ROW_H))
            .px(px(tokens::SPACE_SM))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
            .cursor_pointer()
            .map(|d| match picked {
                true => d.bg(hsla(t.bg_active)),
                false => d.hover(move |s| s.bg(hover)),
            })
            .child(
                cut_text((id.clone(), "text"), text)
                    .flex_1()
                    .text_size(px(tokens::UI_FONT_SM))
                    .text_color(hsla(t.text)),
            )
            .child(
                cut_text((id.clone(), "faint"), faint)
                    .max_w(relative(0.5))
                    .text_size(px(tokens::UI_FONT_XS))
                    .text_color(hsla(t.text_faint)),
            )
            // The address field keeps the keys: without them the rows would go before the click.
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default());
        let open =
            cx.listener(move |this, _: &Pressed, window, cx| this.open_row(&row, window, cx));
        pressable(id, el, tokens::RADIUS_XS, open).into_any_element()
    }

    /// The short-video feeds, side by side.
    fn render_feeds(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let hover = hsla(t.hover);
        let feeds = FEEDS.iter().enumerate().map(|(ix, &(name, url))| {
            let el = div()
                .id(("bp-feed", ix))
                .debug_selector(move || format!("bp-feed-{ix}"))
                .flex()
                .items_center()
                .h(px(tokens::ROW_H))
                .px(px(tokens::SPACE_SM))
                .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(t.text))
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .child(name)
                .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default());
            let open = cx.listener(move |this, _: &Pressed, window, cx| {
                this.go(url.to_owned(), None, window, cx);
                this.leave_field(window, cx);
            });
            pressable(("bp-feed", ix), el, tokens::RADIUS_XS, open)
        });
        div().flex().flex_wrap().gap(px(tokens::SPACE_XS)).children(feeds)
    }

    /// Why the page is not there, and what to do about it.
    pub(super) fn render_error(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Option<Div> {
        let failed = self.front_shown().error.as_ref().filter(|_| self.rows.is_none())?;
        let gone = failed.why == Why::Load(LoadError::FileGone) && self.popup.is_none();
        let (title, line, remedies) = match self.own.as_ref().filter(|_| gone) {
            _ if failed.why == Why::Away => self.away(cx),
            Some(own) => {
                let (title, line, remedies) = own.gone();
                (title.into(), line, remedies)
            }
            None => {
                let (title, line) = failed.says();
                let back = self.popup.is_none() && self.can_go_back();
                (title.into(), line, failed.remedies(back, history::engine(cx)))
            }
        };
        let buttons = remedies.into_iter().enumerate().map(|(ix, (label, remedy))| {
            Button::new(("bp-remedy", ix), label).size(Size::Compact).on_press(cx.listener(
                move |this, _, window, cx| {
                    match &remedy {
                        Remedy::Again => this.reload_front(window, cx),
                        Remedy::Back => this.go_back(window, cx),
                        Remedy::Go(url) => this.go(url.clone(), None, window, cx),
                        Remedy::Trust => this.trust_and_reload(window, cx),
                        Remedy::Newest => this.show_newest(window, cx),
                        Remedy::Connect => this.connect(cx),
                    }
                    // The button goes, and the keys with it.
                    window.focus(&this.focus, cx);
                },
            ))
        });
        let line = (!line.is_empty()).then(|| faint_line(line, t).max_w_full());
        Some(
            div()
                .debug_selector(|| "bp-error".into())
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(tokens::SPACE_XS))
                .p(px(tokens::SPACE_MD))
                .font_family(ui_font())
                .child(
                    div()
                        .max_w_full()
                        .text_size(px(tokens::UI_FONT_LG))
                        .text_color(hsla(t.text))
                        .child(cut_text("bp-error-title", title)),
                )
                .children(line)
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .justify_center()
                        .gap(px(tokens::SPACE_SM))
                        .pt(px(tokens::SPACE_SM))
                        .children(buttons),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use trunkr_core::browser_pane::CertificateWhy;

    fn failed(error: LoadError, url: &str, typed: Option<&str>) -> Failed {
        Failed { why: Why::Load(error), url: url.into(), typed: typed.map(str::to_owned) }
    }

    fn labels(failed: &Failed, can_back: bool) -> Vec<String> {
        let buttons = failed.remedies(can_back, Engine::DuckDuckGo);
        buttons.into_iter().map(|(label, _)| label).collect()
    }

    #[test]
    fn an_error_offers_what_can_help() {
        let site = "https://example.com/a";
        let typed = Some("example.com/a");
        // Only a guessed scheme is tried the other way.
        let refused = failed(LoadError::Refused, site, typed);
        assert_eq!(labels(&refused, false), ["Try again", "Try http"]);
        let http = Remedy::Go("http://example.com/a".into());
        assert_eq!(refused.remedies(false, Engine::DuckDuckGo)[1].1, http);
        assert_eq!(labels(&failed(LoadError::Refused, site, Some(site)), true), ["Try again"]);
        assert_eq!(labels(&failed(LoadError::Timeout, site, None), true), ["Try again"]);
        assert_eq!(labels(&failed(LoadError::Offline, site, typed), true), ["Try again"]);

        let none = failed(LoadError::NoHost, "https://exmple.com/", Some("exmple.com"));
        assert_eq!(labels(&none, false), ["Try again", "Search for \"exmple.com\""]);
        let long = failed(LoadError::NoHost, site, Some(&"a".repeat(80)));
        assert_eq!(labels(&long, false)[1].chars().count(), "Search for \"\"".len() + 33);
        assert_eq!(labels(&failed(LoadError::NoHost, site, None), false), ["Try again"]);

        let expired = LoadError::Certificate(CertificateWhy::Expired);
        assert_eq!(labels(&failed(expired, site, typed), true), ["Go back", "Try again"]);
        assert_eq!(labels(&failed(expired, site, typed), false), ["Try again"]);
        // Past the certificate of a server that is near, never of a public one.
        let (near, past) = ("https://localhost:3000/", ["Go back", "Continue anyway"]);
        let past = if MAY_TRUST { past } else { ["Go back", "Try again"] };
        assert_eq!(labels(&failed(expired, near, Some(near)), true), past);
        assert_eq!(labels(&failed(LoadError::Crashed, site, typed), true), ["Reload"]);
    }

    /// Only a server of this computer is waited for, and the line says so.
    #[test]
    fn a_dev_server_that_is_down_is_waited_for() {
        let local = failed(LoadError::Refused, "http://localhost:5173/a", Some("localhost:5173/a"));
        let (title, line) = local.says();
        assert_eq!(title, "Nothing answers there");
        assert_eq!(line, "localhost:5173 refused the connection. Waiting for it");
        assert_eq!(labels(&local, false), ["Try again"]);
        assert!(!failed(LoadError::Refused, "http://nas:80/", None).waits());
        assert!(!failed(LoadError::Reset, "http://localhost:5173/", None).waits());
    }

    #[test]
    fn a_row_says_where_it_leads() {
        let texts = |row: Row| row_texts(&row, Engine::Google);
        let row = |kind, title: &str, url: &str| Row { kind, title: title.into(), url: url.into() };
        let page = "https://example.com/shop/";
        let is = |a: &str, b: &str| (a.to_owned(), b.to_owned());
        assert_eq!(texts(row(RowKind::Page, "Shop", page)), is("Shop", "example.com/shop"));
        assert_eq!(texts(row(RowKind::Page, "", page)), is("example.com/shop", ""));
        let enter = RowKind::Enter(Go::Page(page.into()));
        assert_eq!(texts(row(enter, "Shop", page)), is("example.com/shop", "Shop"));
        let search = RowKind::Enter(Go::Search("two words".into()));
        assert_eq!(texts(row(search, "two words", "")), is("two words", "Search with Google"));
        assert_eq!(texts(Row::server(5173)), is("localhost:5173", "Vite"));
    }

    /// The headings count for the scroll, so the picked row comes into view.
    #[test]
    fn the_start_pages_rows_are_grouped() {
        let page = |url: &str| Row { kind: RowKind::Page, title: String::new(), url: url.into() };
        let list = vec![Row::server(3000), Row::server(5173), page("https://a.example/")];
        let headings: Vec<_> = (0..3).map(|ix| heading(&list, ix)).collect();
        assert_eq!(headings, [Some(ON_THIS_PC), None, Some("Recent")]);
        let rows = Rows { list, at: Some(2), refusal: None, start: true };
        assert_eq!([0, 1, 2].map(|at| rows.drawn_at(at)), [1, 2, 4]);
        let typed = Rows { refusal: Some("Not an address"), start: false, ..rows };
        assert_eq!((typed.drawn_at(0), typed.drawn_at(2)), (1, 3));
    }
}
