//! What can be done with a page an agent wrote, as the rows of a menu: the same ones wherever it
//! shows, in an answer, beside the chat and among all pages. Who shows them sends the [`PageWay`] of
//! the one that was clicked to `Workspace::open_page_way`.

use std::path::Path;

use gpui::App;
use trunkr_core::flags::Flags;
use trunkr_ui::MenuItem;

use crate::browser_pane::shot;
use crate::icons;
use crate::page_files_out::SaveAs;
use crate::page_store::known;
use crate::pane::PageWay;
use crate::workspace::PAGES;

pub(crate) struct PageRow {
    pub label: &'static str,
    pub icon: &'static [u8],
    pub way: PageWay,
    pub tip: Option<&'static str>,
    /// Another kind of rows begins with it.
    pub apart: bool,
    /// What there is to choose from: the row opens it beside the menu, and does nothing itself.
    pub within: Vec<PageRow>,
}

impl PageRow {
    fn new(label: &'static str, icon: &'static [u8], way: PageWay) -> PageRow {
        PageRow { label, icon, way, tip: None, apart: false, within: Vec::new() }
    }

    fn tip(self, tip: &'static str) -> PageRow {
        PageRow { tip: Some(tip), ..self }
    }

    fn apart(self) -> PageRow {
        PageRow { apart: true, ..self }
    }
}

/// `rows` as a menu: `item` makes one's entry, which gets what the row says on hover.
pub(crate) fn menu(rows: Vec<PageRow>, item: impl Fn(&PageRow) -> MenuItem) -> Vec<MenuItem> {
    let one = |row: &PageRow| match row.tip {
        Some(tip) => item(row).tip(tip),
        None => item(row),
    };
    let entry = |row: PageRow| {
        let item = match row.within.as_slice() {
            [] => one(&row),
            rows => MenuItem::submenu(row.label, rows.iter().map(one).collect()).icon(row.icon),
        };
        row.apart.then_some(MenuItem::Separator).into_iter().chain([item])
    };
    rows.into_iter().flat_map(entry).collect()
}

/// The rows for the page in `file` as conversation `talk` has it, as far as that is known; it may be
/// a file of the user's an agent named.
pub(crate) fn of(file: &Path, talk: Option<&str>, cx: &App) -> Vec<PageRow> {
    let beside = Flags::this_build().browser_pane;
    let beside = beside.then(|| PageRow::new("Open beside", icons::SPLIT, PageWay::Beside));
    let others = [
        PageRow::new("Open in browser", icons::OUTSIDE, PageWay::Browser),
        PageRow::new("Show in folder", icons::FOLDER, PageWay::Folder),
    ];
    // Only of what is in the list.
    let name = file.file_name().and_then(|name| name.to_str());
    let page = known(cx).zip(name).and_then(|(store, name)| store.pages().with_file(name, talk));
    let listed =
        page.map(|page| [keep(page.kept), PageRow::new(PAGES, icons::PAGES, PageWay::All)]);
    let ways = beside.into_iter().chain(others).chain(along());
    ways.chain(listed.into_iter().flatten()).collect()
}

/// The rows that take a page along. Without pictures of pages there is only its own file.
fn along() -> Vec<PageRow> {
    let html = |label| PageRow::new(label, icons::PAGES, PageWay::Save(SaveAs::Html));
    if !shot::TAKES {
        let html = PageRow { icon: icons::DOWN, ..html("Save as\u{2026}") };
        return vec![html.apart()];
    }
    let within = vec![
        html("Web page (HTML)\u{2026}").tip("The page itself, for every browser"),
        PageRow::new("Picture (PNG)\u{2026}", icons::IMAGE, PageWay::Save(SaveAs::Png))
            .tip("All of it, in the colours it has now"),
        PageRow::new("Document (PDF)\u{2026}", icons::FILE, PageWay::Save(SaveAs::Pdf))
            .tip("On white, to print or to send"),
    ];
    let save =
        PageRow { within, ..PageRow::new("Save as", icons::DOWN, PageWay::Save(SaveAs::Html)) };
    vec![save.apart(), PageRow::new("Copy as picture", icons::COPY, PageWay::Copy)]
}

/// The row that keeps a page for good, or lets it go again.
pub(crate) fn keep(kept: bool) -> PageRow {
    let row = match kept {
        true => PageRow::new("Do not keep", icons::PINNED, PageWay::Keep(false)),
        false => PageRow::new("Keep", icons::PIN, PageWay::Keep(true)),
    };
    row.tip("Others go 30 days after they were last shown").apart()
}
