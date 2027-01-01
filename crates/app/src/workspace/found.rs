//! What Ctrl+K finds beside its own list, as the window has it: the folder in front and what is open
//! there, and the way to what was picked: a file, a document, a search in the files.

use gpui::{Action, App, Context, Window};
use schemars::JsonSchema;
use serde::Deserialize;
use trunkr_core::doc_tabs::DocKind;
use trunkr_core::picker::{Entry, Target};
use trunkr_core::projects;
use trunkr_core::sftp::visible_name;
use trunkr_core::text_find::few_words;
use trunkr_ui::flash_refused;

use super::Workspace;
use super::side_panel::{ShowSideTab, SideTab, SideTabView as _};
use crate::browser_pane::place_of;
use crate::picker::found::Places;

/// Opens a file of the folder in front. `folder`: that one's Files key, as it was when the file was
/// found; `path` goes on from there.
#[derive(Clone, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = workspace)]
pub struct OpenFile {
    pub folder: String,
    pub path: String,
    #[serde(default)]
    pub line: Option<u32>,
    #[serde(default)]
    pub col: Option<u32>,
}

/// Goes to an open document, in the checkout it was opened in.
#[derive(Clone, PartialEq, Action)]
#[action(namespace = workspace, no_json)]
pub struct ShowDocument {
    pub kind: DocKind,
}

/// The search in the files of the folder in front, on `text`; without one as it was left.
#[derive(Clone, Default, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = workspace)]
pub struct SearchFiles {
    #[serde(default)]
    pub text: String,
}

pub(crate) use super::earlier::SearchConversations;

impl Workspace {
    /// Where the picker finds more than its own list.
    pub(super) fn picker_places(&self, cx: &Context<Self>) -> Places {
        let mut open = self.page_entries(cx);
        open.extend(self.document_entries());
        let folder = self.side_context(SideTab::Files).files;
        let files = self.files.as_ref().zip(folder.as_deref());
        let open_file = files.and_then(|(files, folder)| files.read(cx).open_in(folder, cx));
        Places { folder, open_file, open, homes: self.conversation_homes(), ws: cx.weak_entity() }
    }

    /// The web pages that are open, in the order of their tabs.
    fn page_entries(&self, cx: &App) -> Vec<Entry> {
        let mut pages = Vec::new();
        for index in 0..self.tabs.count() {
            let place = match self.spot_of_tab(index) {
                Some(spot) => projects::label(&self.projects.built, spot),
                None => String::new(),
            };
            for id in self.panes_in_tab(index) {
                let address = self.page_address(id, cx);
                // A page an agent wrote is found among those.
                let own = self.tabs.leaf(id).is_some_and(crate::browser_pane::looks_own);
                if !self.is_browser(id) || own || address.is_empty() {
                    continue;
                }
                let (name, site) = (self.page_name(id, cx), place_of(&address));
                let parts = [Some(site.as_ref()).filter(|site| name != *site), Some(&place)];
                let parts = parts.into_iter().flatten().filter(|part| !part.is_empty());
                pages.push(Entry {
                    key: format!("web:{id}"),
                    label: visible_name(&name),
                    detail: parts.map(visible_name).collect::<Vec<_>>().join(" \u{b7} "),
                    target: Target::WebPage { id },
                });
            }
        }
        pages
    }

    /// The documents that are open, wherever they were opened: one of another checkout says which, as
    /// the one in front may have a file of the same name.
    fn document_entries(&self) -> Vec<Entry> {
        let front = self.chosen_spot();
        let entry = |row: trunkr_core::doc_tabs::DocRow| {
            let spot = self.side.place_of(row.kind).and_then(|place| self.spot_of_place(place));
            let place = spot.map(|spot| projects::label(&self.projects.built, spot));
            let place = place.unwrap_or_default();
            let elsewhere = Some(&place).filter(|place| spot != front && !place.is_empty());
            let parts = [Some(&row.info.tip).filter(|tip| !tip.is_empty()), elsewhere];
            Entry {
                key: format!("doc:{:?}", row.kind),
                label: row.info.title,
                detail: parts.into_iter().flatten().cloned().collect::<Vec<_>>().join(" \u{b7} "),
                target: Target::Document { kind: row.kind, place },
            }
        };
        self.side.docs().into_iter().map(entry).collect()
    }

    pub(super) fn show_document(
        &mut self,
        action: &ShowDocument,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.side.docs().iter().any(|row| row.kind == action.kind) {
            return flash_refused(window, cx, "It is closed");
        }
        let place = self.side.place_of(action.kind).cloned();
        let is_here = self.side.docs_in(self.chosen_place().as_ref());
        let is_here = is_here.iter().any(|row| row.kind == action.kind);
        if self.page.is_some() || !is_here {
            match place {
                Some(place) => self.go_to_place(place, window, cx),
                None => match self.last_pane_in(None) {
                    Some(pane) => self.select_tab_of(pane, window, cx),
                    None => return,
                },
            }
        }
        self.show_doc(action.kind, window, cx);
    }

    /// A file that was found: open over the panes, the panel beside them as it is.
    pub(super) fn open_file(
        &mut self,
        action: &OpenFile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(files) = self.files.clone() else { return };
        if self.page.is_some() {
            self.resume(window, cx);
        }
        let context = self.side_context(SideTab::Files);
        if context.files.as_ref() != Some(&action.folder) {
            return flash_refused(window, cx, "The folder changed: nothing done");
        }
        files.update(cx, |files, cx| {
            // It follows at once, not at the next frame: the file opens in it now.
            files.set_context(&context, window, cx);
            files.open_found(
                &action.folder,
                action.path.clone(),
                action.line,
                action.col,
                window,
                cx,
            );
        });
        cx.notify();
    }

    /// The search in Files, with the keyboard in it.
    pub(super) fn search_files(
        &mut self,
        action: &SearchFiles,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // What is marked in a document in front is looked for: the keyboard is still in it.
        let front =
            (self.side.front() == Some(DocKind::File)).then(|| window.focused(cx)).flatten();
        let text = match action.text.as_str() {
            "" => self.marked_in_pane(window, cx).unwrap_or_default(),
            text => text.to_owned(),
        };
        self.show_side_tab(&ShowSideTab { tab: SideTab::Files.id().into() }, window, cx);
        let Some(files) = self.files.clone().filter(|_| self.page.is_none()) else { return };
        if let Some(front) = front {
            window.focus(&front, cx);
        }
        let context = self.side_context(SideTab::Files);
        files.update(cx, |files, cx| {
            files.set_context(&context, window, cx);
            files.open_search(&text, window, cx);
        });
    }

    /// A few words that are marked in the terminal or the chat the user is in.
    fn marked_in_pane(&self, window: &Window, cx: &App) -> Option<String> {
        if !self.panes_in_front() || self.side.has_keys(window, cx) {
            return None;
        }
        let view = self.panes.get(&self.active_docked()?)?.view.read(cx);
        let marked = match view.chat() {
            Some(chat) => chat.read(cx).picked(),
            None => view.selection_text(),
        };
        few_words(marked?.trim()).map(str::to_owned)
    }
}

#[cfg(test)]
mod tests;
