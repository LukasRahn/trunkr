//! A folder that was renamed, as Codex knows it: what the user said of it in `config.toml` goes to
//! its new name ([`move_trust`]), and a conversation that went on under the old one is gone on with
//! where the pane is, without a question about a folder that is no more ([`resume_here`]). The
//! conversations themselves stay as they are: Codex finds them by their id.

use std::fs;
use std::io;
use std::ops::ControlFlow;
use std::path::Path;

use toml_edit::{DocumentMut, Item};
use trunkr_config::atomic::write_atomic;
use trunkr_core::folder_move::Moves;
use trunkr_core::home;

use super::{CONFIG_FILE, DATE_FOLDERS, ONE, SESSIONS, UNREADABLE, config_text, folder_of};

/// The words `codex` starts in the pane's own folder with.
const HERE: &str = "--cd .";

/// What `home`'s config says of the renamed folders, and of those in them, goes to their new names:
/// so Codex does not ask again whether to trust them, and whatever comes to lie under an old name
/// later is not trusted for it. What stood under a new name already was about a folder that is
/// gone. How many went. A second time does nothing. Touches the disk.
pub fn move_trust(home: &Path, moves: &Moves) -> io::Result<usize> {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let bad = |_| io::Error::other(UNREADABLE);
    let mut doc: DocumentMut = config_text(home)?.parse().map_err(bad)?;
    let Some(projects) = doc.get_mut("projects").and_then(Item::as_table_like_mut) else {
        return Ok(0);
    };
    let to = |(at, _): (&str, &Item)| Some((at.to_owned(), moves.to(at)?));
    let going: Vec<(String, String)> = projects.iter().filter_map(to).collect();
    for (from, to) in &going {
        let Some(own) = projects.remove(from) else { continue };
        let stale =
            |(at, _): (&str, &Item)| home::same_path(at, to, cfg!(windows)).then(|| at.to_owned());
        let stale: Vec<String> = projects.iter().filter_map(stale).collect();
        for at in stale {
            projects.remove(&at);
        }
        projects.insert(to, own);
    }
    if !going.is_empty() {
        // A link (into a dotfiles repo) stays a link: the file it points at is written.
        write_atomic(&fs::canonicalize(home.join(CONFIG_FILE))?, doc.to_string().as_bytes())?;
    }
    Ok(going.len())
}

/// `lines`, which go on with Codex's conversation `id`, do so in the folder the pane starts in:
/// Codex would ask whether to use that one or the one it went on in last, and where that is gone
/// ([`lost_its_folder`]) it is no answer. A line that names a folder itself stays as it is.
pub fn resume_here(id: &str, lines: &mut [String]) {
    let Some(last) = lines.last_mut() else { return };
    let words = format!(" resume {id}");
    let own = |word: &str| word == "-C" || word == "--cd" || word.starts_with("--cd=");
    if !last.split_whitespace().any(own) {
        *last = last.replacen(&words, &format!(" resume {HERE} {id}"), 1);
    }
}

/// Whether the folder that conversation `id` in the Codex folder `home` went on in last is not
/// there any more. Touches the disk.
pub fn lost_its_folder(home: &Path, id: &str) -> bool {
    let mut lost = false;
    let _ = super::rollouts(&home.join(SESSIONS), DATE_FOLDERS, &mut |file, of| {
        if of != id {
            return ControlFlow::Continue(());
        }
        lost = folder_of(file).is_some_and(|folder| !folder.is_dir());
        ControlFlow::Break(())
    });
    lost
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    const ID: &str = "7c1e5a3b-2d4f-4a6e-9b8c-1f0e3d5a7b92";
    const ROOT: &str = if cfg!(windows) { r"C:\src" } else { "/src" };

    fn at(parts: &[&str]) -> String {
        let mut path = PathBuf::from(ROOT);
        path.extend(parts);
        path.to_string_lossy().into_owned()
    }

    fn moves() -> Moves {
        Moves::rename(&at(&["shop"]), "store", false, cfg!(windows))
    }

    fn config(home: &Path) -> DocumentMut {
        fs::read_to_string(home.join(CONFIG_FILE)).unwrap().parse().unwrap()
    }

    #[test]
    fn a_trusted_folder_stays_trusted_under_its_new_name_and_nothing_is_under_the_old_one() {
        let home = tempfile::tempdir().unwrap();
        let (shop, inside) = (at(&["shop"]), at(&["shop", "api"]));
        let (store, other) = (at(&["store"]), at(&["shop-old"]));
        let text = format!(
            "# mine\nmodel = \"m\"\n\n[projects.'{shop}'] # the shop\ntrust_level = \"trusted\"\n\n\
             [projects.'{inside}']\ntrust_level = \"untrusted\"\n\n\
             [projects.'{store}']\ntrust_level = \"untrusted\"\n\n\
             [projects.'{other}']\ntrust_level = \"trusted\"\n"
        );
        fs::write(home.path().join(CONFIG_FILE), text).unwrap();
        assert_eq!(move_trust(home.path(), &moves()).unwrap(), 2);
        let doc = config(home.path());
        let says = |at: &str| doc["projects"].get(at)?.get("trust_level")?.as_str();
        assert_eq!(says(&store), Some("trusted"));
        assert_eq!(says(&at(&["store", "api"])), Some("untrusted"));
        assert_eq!(says(&other), Some("trusted"));
        assert_eq!((says(&shop), says(&inside)), (None, None));
        let text = doc.to_string();
        assert!(
            text.starts_with("# mine\nmodel = \"m\"\n") && text.contains("# the shop"),
            "{text}"
        );

        // Again, as a start that finishes it does: nothing more. And back.
        assert_eq!(move_trust(home.path(), &moves()).unwrap(), 0);
        assert_eq!(config(home.path()).to_string(), text);
        assert_eq!(move_trust(home.path(), &moves().back()).unwrap(), 2);
        assert_eq!(config(home.path())["projects"][&shop]["trust_level"].as_str(), Some("trusted"));
    }

    #[test]
    fn a_config_that_says_nothing_of_it_is_not_written() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(move_trust(home.path(), &moves()).unwrap(), 0);
        assert!(!home.path().join(CONFIG_FILE).exists());
        fs::write(home.path().join(CONFIG_FILE), "not = [toml").unwrap();
        assert!(move_trust(home.path(), &moves()).is_err());
        let text = fs::read_to_string(home.path().join(CONFIG_FILE)).unwrap();
        assert_eq!(text, "not = [toml");
    }

    /// A conversation whose last turn ran in `folder`.
    fn talked_in(home: &Path, folder: &Path) {
        let day = home.join(SESSIONS).join("2026").join("12").join("25");
        fs::create_dir_all(&day).unwrap();
        let row = serde_json::json!({"type": "turn_context", "payload": {"cwd": folder}});
        let file = day.join(format!("rollout-2026-12-25T07-16-00-{ID}.jsonl"));
        fs::write(file, format!("{row}\n")).unwrap();
    }

    #[test]
    fn a_conversation_goes_on_in_the_renamed_folder_without_a_question() {
        let tmp = tempfile::tempdir().unwrap();
        let (home, shop) = (tmp.path().join("codex"), tmp.path().join("shop"));
        fs::create_dir(&shop).unwrap();
        talked_in(&home, &shop);
        assert!(!lost_its_folder(&home, ID));
        fs::rename(&shop, tmp.path().join("store")).unwrap();
        assert!(lost_its_folder(&home, ID));
        assert!(!lost_its_folder(&home, "00000000-0000-4000-8000-000000000000"), "not known");

        let resumed = |line: &str| {
            let mut lines = vec!["npm run dev".to_owned(), line.to_owned()];
            resume_here(ID, &mut lines);
            lines.pop().unwrap()
        };
        let line = format!("codex -m m resume {ID}");
        assert_eq!(resumed(&line), format!("codex -m m resume --cd . {ID}"));
        let more = format!("codex resume {ID} \"Continue where you left off.\"");
        let here = format!("codex resume --cd . {ID} \"Continue where you left off.\"");
        assert_eq!(resumed(&more), here);
        let own = format!("codex -C ../api resume {ID}");
        assert_eq!(resumed(&own), own, "the line names a folder itself");
        let other = "codex resume 00000000-0000-4000-8000-000000000000".to_owned();
        assert_eq!(resumed(&other), other);
        resume_here(ID, &mut []);
    }
}
