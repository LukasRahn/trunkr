//! What can be done with a page an agent wrote, as the rows of a menu: the same ones wherever it
//! shows, in an answer, beside the chat and among all pages. Who shows them sends the [`PageWay`] of
//! the one that was clicked to `Workspace::open_page_way`.

use std::path::Path;

use gpui::App;
use trunkr_core::flags::Flags;

use crate::icons;
use crate::pane::PageWay;

pub(crate) struct PageRow {
    pub label: &'static str,
    pub icon: &'static [u8],
    pub way: PageWay,
}

/// The rows for the page in `file`; it may be a file of the user's an agent named.
pub(crate) fn of(_file: &Path, _cx: &App) -> Vec<PageRow> {
    let row = |label, icon, way| PageRow { label, icon, way };
    let beside = Flags::this_build().browser_pane;
    let beside = beside.then(|| row("Open beside", icons::SPLIT, PageWay::Beside));
    let others = [
        row("Open in browser", icons::OUTSIDE, PageWay::Browser),
        row("Show in folder", icons::FOLDER, PageWay::Folder),
    ];
    beside.into_iter().chain(others).collect()
}
