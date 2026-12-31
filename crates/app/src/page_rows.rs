//! What can be done with a page an agent wrote, as the rows of a menu: the same ones wherever it
//! shows, in an answer, beside the chat and among all pages. Who shows them sends the [`PageWay`] of
//! the one that was clicked to `Workspace::open_page_way`.

use std::path::Path;

use gpui::App;
use trunkr_core::flags::Flags;
use trunkr_ui::MenuItem;

use crate::icons;
use crate::page_store::known;
use crate::pane::PageWay;
use crate::workspace::PAGES;

pub(crate) struct PageRow {
    pub label: &'static str,
    pub icon: &'static [u8],
    pub way: PageWay,
    pub tip: Option<&'static str>,
}

impl PageRow {
    fn new(label: &'static str, icon: &'static [u8], way: PageWay) -> PageRow {
        PageRow { label, icon, way, tip: None }
    }

    /// `item`, which is made of this row, with what it says on hover.
    pub fn said(&self, item: MenuItem) -> MenuItem {
        match self.tip {
            Some(tip) => item.tip(tip),
            None => item,
        }
    }
}

/// The rows for the page in `file`; it may be a file of the user's an agent named.
pub(crate) fn of(file: &Path, cx: &App) -> Vec<PageRow> {
    let beside = Flags::this_build().browser_pane;
    let beside = beside.then(|| PageRow::new("Open beside", icons::SPLIT, PageWay::Beside));
    let others = [
        PageRow::new("Open in browser", icons::OUTSIDE, PageWay::Browser),
        PageRow::new("Show in folder", icons::FOLDER, PageWay::Folder),
    ];
    // Only of what is in the list.
    let name = file.file_name().and_then(|name| name.to_str());
    let page = known(cx).zip(name).and_then(|(store, name)| store.pages().with_file(name, None));
    let listed =
        page.map(|page| [keep(page.kept), PageRow::new(PAGES, icons::PAGES, PageWay::All)]);
    beside.into_iter().chain(others).chain(listed.into_iter().flatten()).collect()
}

/// The row that keeps a page for good, or lets it go again.
pub(crate) fn keep(kept: bool) -> PageRow {
    let row = match kept {
        true => PageRow::new("Do not keep", icons::PINNED, PageWay::Keep(false)),
        false => PageRow::new("Keep", icons::PIN, PageWay::Keep(true)),
    };
    PageRow { tip: Some("Others go 30 days after they were last shown"), ..row }
}
