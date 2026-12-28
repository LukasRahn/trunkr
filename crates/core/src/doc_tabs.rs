//! Document tabs: a file opened in the Files tab, a note opened in the Memory tab and a diff opened
//! in the Git tab show in the middle of the window, each as a tab that exists only while its document
//! is open. A document COVERS the panes; the tab underneath stays active and running, as under Home.
//! At most one document of each kind.
//!
//! This is which documents are open and which is in front. The document itself (its text, its
//! unsaved state, when it closes) stays with the panel that opened it.

/// What a document is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DocKind {
    File,
    Note,
    /// What changed in one file.
    Diff,
}

/// What a document's row says: its name, the tooltip that carries it whole, and whether it has
/// unsaved changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocInfo {
    pub title: String,
    pub tip: String,
    pub unsaved: bool,
}

/// An open document, as its chip in the tab strip shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocRow {
    pub kind: DocKind,
    pub info: DocInfo,
    pub active: bool,
}

/// What a change asks of the window, in this order: repaint (the rows, the cover), then give the
/// keyboard to the document `focus`, or back to what is in front now (`back`), the document under it
/// or the terminals, when the one in front closed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Effects {
    pub changed: bool,
    pub focus: Option<DocKind>,
    pub back: bool,
}

#[derive(Clone, Debug, Default)]
pub struct DocTabs {
    /// Oldest first, as the strip has them.
    open: Vec<(DocKind, DocInfo)>,
    front: Option<DocKind>,
    /// The documents the one in front came over, the last on top: when it closes, the user is back
    /// in the one they left for it.
    under: Vec<DocKind>,
}

impl DocTabs {
    /// The document in front of the panes; `None` while the panes are in front.
    pub fn front(&self) -> Option<DocKind> {
        self.front
    }

    pub fn has(&self, kind: DocKind) -> bool {
        self.open.iter().any(|(k, _)| *k == kind)
    }

    /// The open documents, oldest first, for the strip.
    pub fn rows(&self) -> Vec<DocRow> {
        let row = |(kind, info): &(DocKind, DocInfo)| DocRow {
            kind: *kind,
            info: info.clone(),
            active: self.front == Some(*kind),
        };
        self.open.iter().map(row).collect()
    }

    /// A panel reports its document: open as `doc` (again whenever its name changes), or closed
    /// (`None`). `front`: the user opened it, so it comes in front; a watcher's refresh never
    /// pulls a document over a terminal someone types in. An unchanged report costs nothing.
    pub fn report(&mut self, kind: DocKind, doc: Option<DocInfo>, front: bool) -> Effects {
        let Some(doc) = doc else { return self.closed(kind) };
        let mut fx = Effects::default();
        match self.open.iter_mut().find(|(k, _)| *k == kind) {
            Some((_, known)) if *known == doc => {}
            Some((_, known)) => {
                *known = doc;
                fx.changed = true;
            }
            None => {
                self.open.push((kind, doc));
                fx.changed = true;
            }
        }
        if front {
            fx.changed |= self.bring_front(kind);
            fx.focus = Some(kind);
        }
        fx
    }

    /// A document's chip was clicked: it comes to the front and takes the keyboard.
    pub fn show(&mut self, kind: DocKind) -> Effects {
        if !self.has(kind) {
            return Effects::default();
        }
        Effects { changed: self.bring_front(kind), focus: Some(kind), back: false }
    }

    /// The panes come to the front; every document stays open. True when one was in front.
    /// Whoever sent it back owns the keyboard.
    pub fn send_back(&mut self) -> bool {
        self.under.clear();
        self.front.take().is_some()
    }

    fn closed(&mut self, kind: DocKind) -> Effects {
        let Some(at) = self.open.iter().position(|(k, _)| *k == kind) else {
            return Effects::default();
        };
        self.open.remove(at);
        self.under.retain(|under| *under != kind);
        let was_front = self.front == Some(kind);
        if was_front {
            self.front = self.under.pop();
        }
        Effects { changed: true, focus: None, back: was_front }
    }

    fn bring_front(&mut self, kind: DocKind) -> bool {
        let before = self.front.replace(kind);
        if before == Some(kind) {
            return false;
        }
        self.under.retain(|under| *under != kind);
        self.under.extend(before);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(title: &str, tip: &str) -> Option<DocInfo> {
        Some(DocInfo { title: title.into(), tip: tip.into(), unsaved: false })
    }

    fn kinds(docs: &DocTabs) -> Vec<(DocKind, bool)> {
        docs.rows().iter().map(|r| (r.kind, r.active)).collect()
    }

    #[test]
    fn a_document_the_user_opened_comes_in_front_and_takes_the_keyboard() {
        let mut d = DocTabs::default();
        assert!(d.rows().is_empty() && d.front().is_none());
        let fx = d.report(DocKind::File, info("a.ts", "src/a.ts"), true);
        assert_eq!(fx, Effects { changed: true, focus: Some(DocKind::File), back: false });
        assert_eq!(d.front(), Some(DocKind::File));
        assert_eq!(kinds(&d), [(DocKind::File, true)]);
        // Opening again what is already in front only takes the keyboard back.
        let fx = d.report(DocKind::File, info("a.ts", "src/a.ts"), true);
        assert_eq!(fx, Effects { changed: false, focus: Some(DocKind::File), back: false });
    }

    #[test]
    fn a_refresh_lists_a_document_but_leaves_it_behind_and_costs_nothing_unchanged() {
        let mut d = DocTabs::default();
        let fx = d.report(DocKind::Note, info("Note", "Note"), false);
        assert_eq!(fx, Effects { changed: true, focus: None, back: false });
        assert_eq!(d.front(), None);
        assert_eq!(d.report(DocKind::Note, info("Note", "Note"), false), Effects::default());
        // A renamed document, or only a new tooltip (a file moved), repaints its row.
        assert!(d.report(DocKind::Note, info("Note", "x/Note"), false).changed);
        assert!(d.report(DocKind::Note, info("Other", "x/Note"), false).changed);
        assert_eq!(d.rows()[0].info.title, "Other");
        let typed = info("Other", "x/Note").map(|info| DocInfo { unsaved: true, ..info });
        assert!(d.report(DocKind::Note, typed.clone(), false).changed);
        assert_eq!(d.report(DocKind::Note, typed, false), Effects::default());
    }

    #[test]
    fn two_documents_the_newer_in_front_both_listed_oldest_first() {
        let mut d = DocTabs::default();
        d.report(DocKind::File, info("a.ts", "a.ts"), true);
        d.report(DocKind::Note, info("Note", "Note"), true);
        assert_eq!(d.front(), Some(DocKind::Note));
        assert_eq!(kinds(&d), [(DocKind::File, false), (DocKind::Note, true)]);
        // A row's click brings the other back to the front.
        let fx = d.show(DocKind::File);
        assert_eq!(fx, Effects { changed: true, focus: Some(DocKind::File), back: false });
        assert_eq!(kinds(&d), [(DocKind::File, true), (DocKind::Note, false)]);
        // A document that is not open cannot be shown.
        d.report(DocKind::Note, None, false);
        assert_eq!(d.show(DocKind::Note), Effects::default());
    }

    #[test]
    fn send_back_keeps_the_document_open_and_hands_the_keyboard_to_no_one() {
        let mut d = DocTabs::default();
        d.report(DocKind::File, info("a.ts", "a.ts"), true);
        assert!(d.send_back());
        assert_eq!(d.front(), None);
        assert!(d.has(DocKind::File));
        assert_eq!(kinds(&d), [(DocKind::File, false)]);
        // With the panes already in front: nothing at all.
        assert!(!d.send_back());
    }

    #[test]
    fn closing_the_document_in_front_gives_the_keyboard_back_and_one_behind_does_not() {
        let mut d = DocTabs::default();
        d.report(DocKind::File, info("a.ts", "a.ts"), false);
        d.report(DocKind::Note, info("Note", "Note"), true);
        let behind = Effects { changed: true, focus: None, back: false };
        assert_eq!(d.report(DocKind::File, None, false), behind);
        assert_eq!(d.front(), Some(DocKind::Note));
        let in_front = Effects { changed: true, focus: None, back: true };
        assert_eq!(d.report(DocKind::Note, None, false), in_front);
        assert!(d.rows().is_empty() && d.front().is_none());
        // A close reported twice (or for a kind never open) changes nothing.
        assert_eq!(d.report(DocKind::Note, None, false), Effects::default());
    }

    #[test]
    fn closing_a_document_opened_over_another_leads_back_to_that_one() {
        let mut d = DocTabs::default();
        d.report(DocKind::File, info("a.ts", "a.ts"), true);
        d.report(DocKind::Diff, info("b.ts", "b.ts"), true);
        d.report(DocKind::Note, info("Note", "Note"), true);
        // The one between closes behind: nothing in front moves.
        d.report(DocKind::Diff, None, false);
        assert_eq!(d.front(), Some(DocKind::Note));
        let fx = d.report(DocKind::Note, None, false);
        assert_eq!(fx, Effects { changed: true, focus: None, back: true });
        assert_eq!(d.front(), Some(DocKind::File));
        // The panes were in front in between: they are what it was opened over.
        d.send_back();
        d.report(DocKind::Note, info("Note", "Note"), true);
        d.report(DocKind::Note, None, false);
        assert_eq!(d.front(), None);
        assert!(d.has(DocKind::File));
    }
}
