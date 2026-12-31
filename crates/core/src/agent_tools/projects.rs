//! The tools about the user's projects: `create_project`, `list_projects` and `create_worktree`. What
//! they are called with is checked here; what is there, and what the user is asked, is the app's.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::{MAX_BRIEF_CHARS, hand_off_brief, invisible, list_within, local_folder, name_arg};
use crate::git_names::validate_branch_name;
use crate::projects::{A_FOLDER, CloneAddress, clone_address, folder_name_problem};

pub const CREATE_PROJECT: &str = "create_project";
pub const LIST_PROJECTS: &str = "list_projects";
pub const CREATE_WORKTREE: &str = "create_worktree";

/// The most characters of a project's name.
const MAX_NAME: usize = 60;
/// The most characters of a branch's name.
const MAX_BRANCH: usize = 100;
/// The most `list_projects` says, and the most of one project's worktrees, as the pipe carries it.
const MAX_LIST: usize = 28 * 1024;
const MAX_WORKTREES: usize = 5 * 1024;

const SESSION: &str = "session";
const NEW: &str = "new";
const FOLDER: &str = "folder";
const CLONE: &str = "clone";

/// What `create_project` makes a project of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectAsk {
    /// The asking agent's tab, on its own folder or on the one its work is in.
    Session { name: Option<String>, folder: Option<PathBuf> },
    /// A new folder, called `folder`.
    New { name: String, folder: String },
    /// A folder that is there.
    Folder { name: Option<String>, folder: PathBuf },
    /// A repository from elsewhere.
    Clone { name: Option<String>, address: CloneAddress },
}

/// What `create_worktree` is asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeAsk {
    /// A project by its name or its folder; `None`: the one of the agent's own tab.
    pub project: Option<String>,
    pub branch: String,
    /// What a new branch starts from; `None`: the usual one.
    pub base: Option<String>,
    /// What an agent starts with there.
    pub brief: Option<String>,
}

pub(super) fn project_tools() -> [Value; 3] {
    [
        json!({
            "name": CREATE_PROJECT,
            "description": "Offer the user to make a project in Trunkr: a folder of theirs that \
                stays in the sidebar, with its tabs, its worktrees and a note for its agents. \
                `from` says of what. \"session\": of this tab, which is in no project yet; its \
                panes and your conversation go on as they are. Offer that once its work has \
                become something the user will come back to, and once only: after a no, not \
                again unless they ask. \"new\": of a new, empty folder beside the user's other \
                projects. \"folder\": of a folder that is there. \"clone\": of a repository, \
                cloned into a new folder beside the others. The user stays where they are, and \
                so do you: the answer says where the project's folder is. Whether to trust a \
                repository is the user's to say, in Trunkr. list_projects shows the projects \
                there are. Trunkr asks the user first; this waits for their answer (up to about \
                a minute) and says what came of it.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "from": {
                        "type": "string",
                        "enum": [SESSION, NEW, FOLDER, CLONE],
                        "description": "What it is made of"
                    },
                    "name": {
                        "type": "string",
                        "description": "What the project is called: a short title, one that no \
                            project has. Needed for \"new\", whose folder is named after it; \
                            left out, it is called as its folder is"
                    },
                    "folder": {
                        "type": "string",
                        "description": "Absolute path of an existing folder on this computer. \
                            For \"folder\"; for \"session\" only where its work is in another \
                            folder than this pane's"
                    },
                    "address": {
                        "type": "string",
                        "description": "For \"clone\": the repository's https:// or ssh address, \
                            without a password in it"
                    }
                },
                "required": ["from"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": LIST_PROJECTS,
            "description": "The user's projects in Trunkr, as JSON: each with its name, its \
                folder, its branch, whether git may be asked there (git: repository, not \
                trusted, none), its worktrees (name, branch, folder), and what runs in each: \
                the agents, with what they are doing, and how many terminals. `here` marks the \
                one this tab is in; other_tabs is what runs in no project; being_made is what is \
                still being cloned or created. A long list ends with {\"not_listed\": n}. No \
                output and no names of other panes. Done at once, nothing is asked.",
            "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false}
        }),
        json!({
            "name": CREATE_WORKTREE,
            "description": "Offer the user to create a git worktree in one of their projects: a \
                folder of its own for one branch, listed under the project in Trunkr's sidebar. \
                Use it instead of `git worktree add`. A branch that is there already is checked \
                out, any other name becomes a new branch. It gets the files and the command the \
                user picked for this project's worktrees. With `brief` a new agent starts in it \
                and works from that; without one no agent starts there. For a part of your own \
                task, from your own branch, use hand_off with `worktree`. The user stays where they \
                are, and so do you: the answer says where the folder is. Only in a repository \
                on this computer that the user trusts. Trunkr asks the user first; this waits \
                for their answer (up to about a minute) and says what came of it.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "branch": {
                        "type": "string",
                        "description": "The branch's name, as \"fix/login\""
                    },
                    "project": {
                        "type": "string",
                        "description": "The project's name, or its folder, as list_projects gives \
                            it. Left out: this tab's"
                    },
                    "base": {
                        "type": "string",
                        "description": "For a new branch: the one it starts from, as \"main\" or \
                            \"origin/main\". Left out: the repository's usual one"
                    },
                    "brief": {
                        "type": "string",
                        "description": format!("Markdown for a new agent there: its goal, the \
                            current state, the open steps, the relevant files and the decisions \
                            made, at most {MAX_BRIEF_CHARS} characters. The user reads all of it \
                            before it starts; its first line names the new pane. You can read \
                            that pane and send it messages")
                    }
                },
                "required": ["branch"],
                "additionalProperties": false
            }
        }),
    ]
}

/// Text argument `key`; `None` where it was left out.
fn given<'a>(args: &'a Value, key: &str) -> Result<Option<&'a str>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => match value.as_str().map(str::trim) {
            Some("") | None => Err(format!("`{key}` must be text with something in it.")),
            some => Ok(some),
        },
    }
}

fn project_name(args: &Value) -> Result<Option<String>, String> {
    let Some(name) = given(args, "name")? else { return Ok(None) };
    if name.chars().count() > MAX_NAME || name.chars().any(|c| c.is_control() || invisible(c)) {
        return Err(format!(
            "The name must be one line of at most {MAX_NAME} characters, none of them invisible."
        ));
    }
    Ok(Some(name.to_owned()))
}

pub fn create_project_args(
    args: &Value,
    is_dir: impl Fn(&Path) -> bool,
) -> Result<ProjectAsk, String> {
    let from = args.get("from").and_then(Value::as_str).map(str::trim).unwrap_or_default();
    let takes: &[&str] = match from {
        SESSION | FOLDER => &[FOLDER],
        NEW => &[],
        CLONE => &["address"],
        _ => {
            let all = format!("\"{SESSION}\", \"{NEW}\", \"{FOLDER}\" or \"{CLONE}\"");
            return Err(format!("`from` must be {all}."));
        }
    };
    // A path or an address that has no say would leave the agent with a wrong idea of what came.
    for key in [FOLDER, "address"] {
        if !takes.contains(&key) && args.get(key).is_some_and(|value| !value.is_null()) {
            return Err(format!("With `from` \"{from}\", leave out `{key}`."));
        }
    }
    let name = project_name(args)?;
    let folder = |is_dir| local_folder(args, FOLDER, is_dir);
    Ok(match from {
        SESSION => {
            let folder = given(args, FOLDER)?.map(|_| folder(&is_dir)).transpose()?;
            ProjectAsk::Session { name, folder }
        }
        NEW => {
            let name = name.ok_or("`name` is missing: the new folder is named after it.")?;
            let folder = folder_called(&name);
            if folder_name_problem(&folder).is_some() {
                return Err(format!("No folder can be named after \"{name}\". Give another name."));
            }
            ProjectAsk::New { name, folder }
        }
        FOLDER => ProjectAsk::Folder { name, folder: folder(&is_dir)? },
        _ => {
            let address = given(args, "address")?.ok_or("`address` is missing.")?;
            let address = clone_address(address).map_err(|why| match why == A_FOLDER {
                true => format!("That is a folder of this computer: use `from` \"{FOLDER}\"."),
                false => format!("Not an address to clone from: {why}."),
            })?;
            ProjectAsk::Clone { name, address }
        }
    })
}

/// The folder of a new project `name`: a title of several words as one, any other name as it is.
fn folder_called(name: &str) -> String {
    let several = name.split_whitespace().count() > 1;
    let name = if several { name.to_lowercase() } else { name.to_owned() };
    let parts = name.split(|c: char| c.is_whitespace() || r#"/\:*?"<>|"#.contains(c));
    let parts: Vec<&str> = parts.filter(|part| part.chars().any(|c| c != '-')).collect();
    parts.join("-").trim_end_matches('.').to_owned()
}

/// A branch's name in argument `key`: one git takes, and one that reads as what it is.
fn branch_arg(args: &Value, key: &str) -> Result<Option<String>, String> {
    let Some(name) = given(args, key)? else { return Ok(None) };
    if name.chars().count() > MAX_BRANCH || name.chars().any(|c| c.is_control() || invisible(c)) {
        return Err(format!(
            "`{key}` must be a branch's name of at most {MAX_BRANCH} characters, none of them \
             invisible."
        ));
    }
    match validate_branch_name(name) {
        Some(why) => Err(format!("`{key}`: {why}.")),
        None => Ok(Some(name.to_owned())),
    }
}

pub fn create_worktree_args(args: &Value) -> Result<WorktreeAsk, String> {
    let project = given(args, "project")?.map(|_| name_arg(args, "project", "a project's"));
    let brief = given(args, "brief")?.map(|_| hand_off_brief(args)).transpose()?;
    Ok(WorktreeAsk {
        project: project.transpose()?,
        branch: branch_arg(args, "branch")?.ok_or("`branch` is missing.")?,
        base: branch_arg(args, "base")?,
        brief,
    })
}

/// What the agent of a tab in no project hears at its start; `declined`: the user said no there.
pub fn loose_start(declined: bool) -> &'static str {
    if declined {
        return "This session is in no Trunkr project, and the user said no to making it one: do not \
            offer it again. create_project is there for when they ask.";
    }
    "This session is in no Trunkr project. Once its work has become something the user will come \
        back to, offer to make it one: Trunkr's create_project with `from` \"session\" and a short \
        name. Not at the start, and once only: after a no, not again unless they ask."
}

/// The worktrees of one project in `list_projects`' answer.
pub fn worktree_list(items: Vec<Value>) -> Value {
    list_within(items, MAX_WORKTREES)
}

/// The projects in `list_projects`' answer.
pub fn project_list(items: Vec<Value>) -> Value {
    list_within(items, MAX_LIST)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HERE: &str = if cfg!(windows) { "C:\\code\\shop" } else { "/code/shop" };

    fn project(args: Value) -> Result<ProjectAsk, String> {
        create_project_args(&args, |_| true)
    }

    #[test]
    fn a_project_is_made_of_a_session_a_name_a_folder_or_an_address() {
        let session = |name: Option<&str>, folder: Option<&str>| ProjectAsk::Session {
            name: name.map(Into::into),
            folder: folder.map(Into::into),
        };
        assert_eq!(project(json!({"from": "session"})), Ok(session(None, None)));
        let all = json!({"from": "session", "name": " Shop ", "folder": HERE, "address": null});
        assert_eq!(project(all), Ok(session(Some("Shop"), Some(HERE))));
        let new = ProjectAsk::New { name: "Price watcher".into(), folder: "price-watcher".into() };
        assert_eq!(project(json!({"from": "new", "name": "Price watcher"})), Ok(new));
        let folder = ProjectAsk::Folder { name: None, folder: HERE.into() };
        assert_eq!(project(json!({"from": "folder", "folder": HERE})), Ok(folder));
        let Ok(ProjectAsk::Clone { name: None, address }) =
            project(json!({"from": "clone", "address": "https://example.test/acme/shop.git"}))
        else {
            panic!("a clone");
        };
        assert_eq!(address.name, "shop");
    }

    /// What does not belong to a way, or could hide on the card or carry a sign-in, is refused in words
    /// that say what to give instead.
    #[test]
    fn what_a_project_cannot_be_made_of_is_said() {
        for (args, says) in [
            (json!({}), "`from` must be"),
            (json!({"from": "server"}), "`from` must be"),
            (json!({"from": "new"}), "`name` is missing"),
            (json!({"from": "new", "name": "Shop", "folder": HERE}), "leave out `folder`"),
            (json!({"from": "session", "address": "a/b"}), "leave out `address`"),
            (json!({"from": "new", "name": "\u{202E}pohs"}), "invisible"),
            (json!({"from": "new", "name": "x".repeat(MAX_NAME + 1)}), "at most"),
            (json!({"from": "new", "name": "??"}), "Give another name"),
            (json!({"from": "new", "name": "con"}), "Give another name"),
            (json!({"from": "folder"}), "`folder` is missing"),
            (json!({"from": "folder", "folder": "shop"}), "absolute"),
            (json!({"from": "folder", "folder": "//server/share"}), "absolute"),
            (json!({"from": "clone"}), "`address` is missing"),
            (json!({"from": "clone", "address": HERE}), "use `from` \"folder\""),
            (json!({"from": "clone", "address": "ext::sh -c x"}), "Not an address"),
            (json!({"from": "clone", "address": "https://me:key@example.test/a"}), "sign-in"),
        ] {
            let why = project(args.clone()).unwrap_err();
            assert!(why.contains(says), "{args}: {why}");
        }
        let gone = create_project_args(&json!({"from": "folder", "folder": HERE}), |_| false);
        assert!(gone.unwrap_err().contains("No folder at"));
    }

    #[test]
    fn a_new_folder_is_named_after_its_project() {
        for (name, folder) in [
            ("Shop", "Shop"),
            ("price_watcher", "price_watcher"),
            ("Price watcher", "price-watcher"),
            ("Q1/Q2: the plan?", "q1-q2-the-plan"),
            ("api/v2", "api-v2"),
            ("Notes \u{2013} 2027.", "notes-\u{2013}-2027"),
            ("\u{4F60}\u{597D}", "\u{4F60}\u{597D}"),
        ] {
            assert_eq!(folder_called(name), folder);
        }
    }

    #[test]
    fn a_worktree_is_named_by_its_branch() {
        let ask = |args: Value| create_worktree_args(&args);
        let of = |project: Option<&str>, base: Option<&str>, brief: Option<&str>| WorktreeAsk {
            project: project.map(Into::into),
            branch: "fix/login".into(),
            base: base.map(Into::into),
            brief: brief.map(Into::into),
        };
        assert_eq!(ask(json!({"branch": " fix/login "})), Ok(of(None, None, None)));
        let all = json!({"branch": "fix/login", "project": "Shop", "base": "origin/main",
            "brief": "# Fix login\nThe steps"});
        let whole = of(Some("Shop"), Some("origin/main"), Some("# Fix login\nThe steps"));
        assert_eq!(ask(all), Ok(whole));
        let long = "x".repeat(MAX_BRANCH + 1);
        for bad in ["", "-f", "a b", "../x", "x.lock", "fix\u{202E}gol", "fix\u{200B}", &long] {
            assert!(ask(json!({"branch": bad})).is_err(), "{bad}");
            assert!(ask(json!({"branch": "x", "base": bad})).is_err(), "{bad}");
        }
        assert!(ask(json!({})).is_err() && ask(json!({"branch": 7})).is_err());
        assert!(ask(json!({"branch": "x", "project": "a\nb"})).is_err());
        assert!(ask(json!({"branch": "x", "brief": "# Fine\u{202E}"})).is_err());
    }
}
