//! Where a click in a chat leads out of it: a file or a folder the agent named, a page, a terminal
//! beside it, another agent that takes over. What the agent wrote only says what is meant; which
//! way it goes is the user's click, and nothing that could run is handed to the system.

use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui::{AppContext as _, Context, Task, Window};
use trunkr_chat::offer::Choice;
use trunkr_core::agents::AgentDef;
use trunkr_core::browser_pane::stored_url;
use trunkr_core::layout::Dir;
use trunkr_core::layout::PaneId;
use trunkr_core::page_files::{HtmlFile, html_file, there_without_links, url_of};
use trunkr_core::path_links::is_network_path;
use trunkr_core::shell::PaneLaunch;
use trunkr_core::terminal_paths::parse_terminal_path;
use trunkr_core::workspace_files::terminal_path_resolver;

use super::Workspace;
use crate::chat_pane::stills::FOLDER as PAGES;
use crate::pane::{FileWay, PageWay, WebWay};
use crate::show_in_folder::{self, as_the_system_writes};

/// What the system opens and never runs. Whatever is not here may be a program or a script on one
/// of the systems (`.js` and `.py` are on Windows), so it only shows in its folder.
const OPENS: &[&str] = &[
    "txt", "md", "log", "csv", "tsv", "json", "yaml", "yml", "toml", "css", "png", "jpg", "jpeg",
    "gif", "webp", "bmp", "pdf", "docx", "xlsx", "pptx", "odt", "ods", "odp", "mp4", "mov", "webm",
    "mp3", "wav", "rs", "go", "java", "c", "h", "cpp", "hpp", "cs", "tsx", "swift", "kt", "sql",
];

/// How often a new shell is looked at for its prompt, and how many times at most.
const PROMPT_LOOK: Duration = Duration::from_millis(100);
const PROMPT_LOOKS: usize = 50;

/// Whether the system may open `path` with its own app.
pub(crate) fn opens(path: &str) -> bool {
    let end = Path::new(path).extension().and_then(|e| e.to_str());
    end.is_some_and(|e| OPENS.contains(&e.to_ascii_lowercase().as_str()))
}

/// The file or folder on this disk that `path` means for an agent in `base`: never a share, never
/// through a link. Reads the disk.
pub(crate) fn on_disk(path: &str, root: &Path, base: &Path) -> Option<PathBuf> {
    let home = trunkr_config::paths::home_dir().unwrap_or_default();
    if let Some(rel) = terminal_path_resolver(root, Some(base), &home)(path) {
        return Some(as_the_system_writes(&root.join(rel)));
    }
    // One outside the project, or a folder.
    if is_network_path(path) || path.contains(char::is_control) {
        return None;
    }
    let path = match path.strip_prefix("~/").or(path.strip_prefix("~\\")) {
        Some(rest) => home.join(rest),
        None => base.join(path),
    };
    let up = path.components().any(|c| c == std::path::Component::ParentDir);
    if up || !path.is_absolute() || is_network_path(&path.to_string_lossy()) {
        return None;
    }
    there_without_links(&path).then(|| as_the_system_writes(&path))
}

/// Whether the page in `file` is still what the chat shows: no link took its place meanwhile, which
/// could lead to a share, nor that of a folder on the way. `own`: the app wrote it, and the user may
/// have its data folder behind a link. Reads the disk.
fn still_there(file: &Path, own: bool) -> bool {
    let plain = |path: &Path| std::fs::symlink_metadata(path).is_ok_and(|m| !m.is_symlink());
    if own { file.parent().is_some_and(plain) && plain(file) } else { there_without_links(file) }
}

impl Workspace {
    /// The file `path` the agent in pane `id` named, the way the user chose.
    pub(super) fn open_file_way(
        &mut self,
        id: PaneId,
        path: String,
        way: FileWay,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.panes.get(&id).filter(|p| p.launch.ssh.is_none()) else { return };
        let base = pane.git.works_in(&pane.cwd).to_path_buf();
        let root = self.path_context(id, cx).map_or(base.clone(), |context| context.root);
        let path = parse_terminal_path(&path).map_or(path, |p| p.path);
        let found = cx.background_spawn(async move { on_disk(&path, &root, &base) });
        cx.spawn(async move |this, cx| {
            let found = found.await;
            let shown = this.update(cx, |ws, cx| {
                let Some(file) = found else {
                    ws.hint(id, "It is not there", true, cx);
                    return Task::ready(true);
                };
                if way == FileWay::System && opens(&file.to_string_lossy()) {
                    cx.open_with_system(&file);
                    return Task::ready(true);
                }
                show_in_folder::show(&file, cx)
            });
            let Ok(shown) = shown else { return };
            if !shown.await {
                let _ = this.update(cx, |ws, cx| ws.hint(id, "It could not be shown", true, cx));
            }
        })
        .detach();
    }

    /// The page `url`, in the browser the user chose.
    pub(super) fn open_web_way(
        &mut self,
        id: PaneId,
        url: &str,
        way: WebWay,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match way {
            // The browser on this computer does not reach a server's own address.
            WebWay::System if self.servers_own(id, url).is_none() => {
                crate::pane::open_link(url, cx)
            }
            _ => self.open_link_here(id, url, window, cx),
        }
    }

    /// The page in `file` of an answer in pane `id`, the way the user clicked.
    pub(super) fn open_page_way(
        &mut self,
        id: PaneId,
        file: &Path,
        way: PageWay,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let file = file.to_path_buf();
        let own = crate::config::data_dir(cx).map(|data| data.join(PAGES));
        let own = own.is_some_and(|own| file.parent() == Some(&own));
        cx.spawn_in(window, async move |this, cx| {
            let look = file.clone();
            let there = cx.background_spawn(async move { still_there(&look, own) }).await;
            let _ = this.update_in(cx, |ws, window, cx| match way {
                _ if !there => ws.hint(id, "It is not there", true, cx),
                PageWay::Folder => show_in_folder::show(&file, cx).detach(),
                PageWay::Browser => show_in_folder::browse(&file, cx),
                PageWay::Beside => ws.page_beside(id, &file, window, cx),
            });
        })
        .detach();
    }

    /// The page in `file` beside pane `id`: in the browser pane of its tab that has it or another
    /// page of an answer, else in a new one. The keyboard stays where it is.
    fn page_beside(
        &mut self,
        id: PaneId,
        file: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tab_index_of_pane(id) else { return };
        // As the disk has it, which is what a pane says of its page.
        let page = html_file(file, &[]).ok();
        let Some(url) = page.as_ref().map(HtmlFile::url).or_else(|| url_of(file)) else { return };
        let ours = page.as_ref().zip(crate::config::data_dir(cx)).and_then(|(page, dir)| {
            let own = html_file(&dir.join(PAGES).join(&page.name), &[]).ok()?;
            (own == *page).then(|| url_of(&page.folder).map(|url| format!("{url}/")))?
        });
        let views = self.panes_in_tab(tab).into_iter().filter_map(|p| self.browser_view_of(p));
        let views: Vec<_> = views.collect();
        let there = |is: &dyn Fn(&str) -> bool| views.iter().find(|v| is(v.read(cx).url()));
        let ours = |at: &str| ours.as_deref().is_some_and(|ours| at.starts_with(ours));
        if let Some(view) = there(&|at| at == url).or_else(|| there(&ours)).cloned() {
            self.unmaximize_tab_of(id);
            return view.update(cx, |view, cx| view.come_to(&url, window, cx));
        }
        self.unmaximize_tab_of(id);
        let new = self.tabs.next_pane_id();
        if !self.tabs.split_beside(id, Dir::Row, new, &PaneLaunch::default()) {
            return trunkr_ui::flash_refused(window, cx, super::NO_ROOM);
        }
        self.tabs.set_browser(new, serde_json::json!({"url": stored_url(&url)}));
        self.browsers.first_url.insert(new, url);
        cx.notify();
    }

    /// A terminal beside pane `id`, in the folder its agent works in, with the agent's `text` in its
    /// prompt: no Enter follows, and several lines ask where each would be sent. Where no prompt
    /// shows, the text goes on the clipboard.
    pub(super) fn terminal_beside(
        &mut self,
        id: PaneId,
        text: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.panes.get(&id) else { return };
        let cwd = Some(pane.git.works_in(&pane.cwd).to_path_buf());
        let launch = PaneLaunch { cwd, ..self.launcher.fresh() };
        let new = self.open_beside(id, launch, window, cx);
        let Some((new, view, text)) =
            new.and_then(|new| Some((new, self.panes.get(&new)?.view.clone(), text?)))
        else {
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            // Before its prompt stands the shell would lose what is typed. One that does not say
            // where its prompt is asks for pastes at it.
            let mut stands = false;
            for _ in 0..PROMPT_LOOKS {
                cx.background_executor().timer(PROMPT_LOOK).await;
                stands = view.read_with(cx, |view, _| view.has_prompt() || view.bracketed_paste());
                if stands {
                    break;
                }
            }
            if stands {
                let _ = view.update_in(cx, |view, window, cx| view.paste_agents(&text, window, cx));
                return;
            }
            let _ = this.update(cx, |ws, cx| {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                ws.hint(new, "The text is on the clipboard", false, cx);
            });
        })
        .detach();
    }

    /// `launch` in a pane beside `id`; `None`: there is no room.
    fn open_beside(
        &mut self,
        id: PaneId,
        launch: PaneLaunch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<PaneId> {
        self.select_tab_of(id, window, cx);
        self.restore();
        let new = self.tabs.next_pane_id();
        if !self.tabs.split(id, Dir::Row, new, &launch) {
            trunkr_ui::flash_refused(window, cx, super::NO_ROOM);
            return None;
        }
        self.start_pane(new, launch, window, cx);
        self.activate(new, window, cx);
        Some(new)
    }

    /// `def` goes on where the chat in pane `id` is: a new one beside it, which reads how far this
    /// one came. This one stays as it is.
    pub(super) fn hand_chat_to(
        &mut self,
        id: PaneId,
        def: &'static AgentDef,
        choice: Option<Choice>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((chat, pane)) = self.chat_in(id, cx).zip(self.panes.get(&id)) else { return };
        let cwd = pane.git.works_in(&pane.cwd).to_path_buf();
        let mut launch = self.launcher.agent_launch(def, None, &cwd);
        launch.chat = trunkr_chat::command::protocol(def).is_some();
        let text = trunkr_chat::trail::hand_over(chat.read(cx).chat(), chat.read(cx).agent().name);
        let Some(new) = self.open_beside(id, launch, window, cx) else { return };
        if let Some((new, choice)) = self.chat_in(new, cx).zip(choice) {
            new.update(cx, |new, _| new.begins_with(choice));
        }
        match (self.chat_in(new, cx), text) {
            (Some(new), Some(text)) => new.update(cx, |new, _| new.hears_first(text)),
            // In its terminal the user says it themselves.
            (None, Some(text)) => {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                self.hint(new, "The hand-over is on the clipboard", false, cx);
            }
            (_, None) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WHEN an agent names something that could run THEN the system does not open it.
    #[test]
    fn what_could_run_is_not_opened() {
        for no in [
            "a.exe", "a.bat", "a.js", "a.py", "a.sh", "a.lnk", "a.ps1", "a", "a.url", "a.docm",
            "a.html", "a.htm", "a.xml", "a.svg",
        ] {
            assert!(!opens(no), "{no}");
        }
        assert!(opens("a.PDF") && opens("src/a.rs"));
    }

    /// WHEN a page's file, or the folder it is in, became a link or went THEN no click goes there.
    #[test]
    fn a_page_is_looked_at_again_at_the_click() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let root = PathBuf::from(root.to_string_lossy().trim_start_matches(r"\\?\"));
        let [real, link] = ["real", "link"].map(|name| root.join(name));
        std::fs::create_dir_all(real.join("pages")).unwrap();
        for page in ["a.html", "pages/a.html"] {
            std::fs::write(real.join(page), "").unwrap();
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(&real, &link).unwrap();
        #[cfg(windows)]
        {
            let mut cmd = std::process::Command::new("cmd");
            cmd.args(["/d", "/c", "mklink", "/J"]).arg(&link).arg(&real);
            assert!(cmd.output().unwrap().status.success());
        }
        let page = Path::new("pages/a.html");
        assert!(still_there(&real.join(page), false) && still_there(&real.join(page), true));
        assert!(!still_there(&link.join(page), false), "a link is on the way");
        assert!(still_there(&link.join(page), true), "the user's own link, to the data folder");
        std::fs::rename(real.join("pages"), real.join("away")).unwrap();
        assert!(!still_there(&real.join(page), true), "it is gone");
        assert!(!still_there(&link.join("a.html"), true), "its folder is a link");
    }

    #[test]
    fn a_named_file_is_found_and_never_on_a_share() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        // Windows' `\\?\` is the spelling of a device.
        let root = PathBuf::from(root.to_string_lossy().trim_start_matches(r"\\?\"));
        std::fs::create_dir(root.join("src")).unwrap();
        std::fs::write(root.join("src/a.rs"), "").unwrap();
        assert!(on_disk("src/a.rs", &root, &root).is_some());
        assert!(on_disk("src", &root, &root).is_some(), "a folder shows too");
        for no in ["src/b.rs", r"\\host\share\a", "//host/share/a", "../x", "src/../../x"] {
            assert_eq!(on_disk(no, &root, &root), None, "{no}");
        }
    }
}
