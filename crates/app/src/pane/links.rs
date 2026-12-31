//! Where the links in a terminal lead: what a printed path is on this disk, and what a click does.
//! What stands on the screen is a program's word: a link only says where it leads, and the way
//! there is the user's click.

use std::path::Path;

use gpui::Context;
use trunkr_core::folder_move::Moves;
use trunkr_core::workspace_files::{resolve, terminal_path_resolver};
use trunkr_term::link::Found;

use super::{PaneEvent, PathContext, TerminalView};
use crate::show_in_folder;
use crate::workspace::chat_ways::on_disk;

/// What each of `raws` is on this disk: a file of the project, else whatever is there outside of it
/// (never on a share, never through a link). What was printed before the folders of `moves` got their
/// names is looked for under those too. Reads the disk.
pub(super) fn look_up(
    context: &PathContext,
    moves: &Moves,
    raws: Vec<String>,
) -> Vec<(String, Option<Found>)> {
    let home = trunkr_config::paths::home_dir().unwrap_or_default();
    let mut inside = terminal_path_resolver(&context.root, Some(&context.base), &home);
    let mut found = |raw: &str| {
        if let Some(rel) = inside(raw) {
            return Some(Found::Inside(rel));
        }
        // `../x` as the shell in there means it; nothing is asked of the disk for it.
        let plain = match Path::new(raw).components().any(|c| c.as_os_str() == "..") {
            true => resolve(&context.base.join(raw)).to_str()?.to_owned(),
            false => raw.to_owned(),
        };
        on_disk(&plain, &context.root, &context.base).map(Found::Outside)
    };
    raws.into_iter()
        .map(|raw| {
            let is = found(&raw).or_else(|| found(&moves.printed(&raw, &home.to_string_lossy())?));
            (raw, is)
        })
        .collect()
}

impl TerminalView {
    /// The file or folder `path` in the system's file manager.
    pub(super) fn show_outside(&mut self, path: &Path, cx: &mut Context<Self>) {
        let shown = show_in_folder::show(path, cx);
        cx.spawn(async move |view, cx| {
            if !shown.await {
                let _ = view.update(cx, |_, cx| {
                    cx.emit(PaneEvent::Hint { text: "It is not there".into(), refused: true })
                });
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WHEN a path leads out of the project THEN it is known as one that does, and none on a share
    /// or through a link is.
    #[test]
    fn a_path_outside_the_project_is_known_as_one() {
        let dir = tempfile::tempdir().unwrap();
        let all = dir.path().canonicalize().unwrap();
        let all = std::path::PathBuf::from(all.to_string_lossy().trim_start_matches(r"\\?\"));
        let (root, base) = (all.join("project"), all.join("project/src"));
        std::fs::create_dir_all(&base).unwrap();
        for file in ["other.txt", "project/a.rs", "project/src/b.rs"] {
            std::fs::write(all.join(file), "").unwrap();
        }
        let context = PathContext { workspace: "w".into(), root, base };
        let whole = all.join("other.txt").to_string_lossy().into_owned();
        let asked =
            ["b.rs", "../a.rs", "../../other.txt", &whole, "../../gone.txt", "//host/x.txt"];
        let found = look_up(&context, &Moves::default(), asked.map(str::to_owned).into());
        let outside = || Some(Found::Outside(all.join("other.txt")));
        let want = [
            Some(Found::Inside("src/b.rs".into())),
            Some(Found::Inside("a.rs".into())),
            outside(),
            outside(),
            None,
            None,
        ];
        assert_eq!(found.iter().map(|(raw, _)| raw.as_str()).collect::<Vec<_>>(), asked);
        assert_eq!(found.into_iter().map(|(_, is)| is).collect::<Vec<_>>(), want);
    }
}
