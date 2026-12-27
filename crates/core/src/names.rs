//! The names this app stores on disk or says to another program: folders and files, keystore
//! items, a pane's variables, pipes, tmux sessions, addresses. Some carry the app's former name:
//! what is sealed or derived with one, and what an existing install's files, a shell that kept
//! running and a server still know (`OLD_…`, for as long as anything reads it). Every other place
//! names them from here, and a test (`tests/product_name.rs`) holds the sources to that.

// --- On disk ---

/// The data folder, in the OS's config folder (`trunkr_config::paths::native_dir`): on Linux,
/// where such names are lower case, [`LINUX_DATA_DIR`].
pub const DATA_DIR: &str = "Trunkr";
pub const LINUX_DATA_DIR: &str = "trunkr";
/// The config file in the data folder.
pub const CONFIG_FILE: &str = "trunkr.config.json";
/// The app's folder in the user's home: the accounts' Claude folders and the prompt queues.
pub const HOME_DIR: &str = ".trunkr";
/// The updater's folder, in the OS's folder for local data.
pub const UPDATER_DIR: &str = "trunkr-updater";
/// The data folder's plugin that holds the installed skills: the folder's name and the plugin's.
pub const SKILLS_DIR: &str = "trunkr-skills";
/// The data folder's folder of installed plugins.
pub const PLUGINS_DIR: &str = "trunkr-plugins";

/// The data and home folder of a debug build that works in the user's own home: a build being
/// worked on never opens what the installed app keeps, nor takes an older install over.
pub const DEV_DATA_DIR: &str = "Trunkr-dev";
pub const DEV_HOME_DIR: &str = ".trunkr-dev";

/// The same places under the app's former name: a start moves them (`trunkr_config::rename`), and
/// reads them where it cannot yet.
pub const OLD_DATA_DIR: &str = "manifold-native";
pub const OLD_CONFIG_FILE: &str = "manifold.config.json";
pub const OLD_HOME_DIR: &str = ".manifold";
pub const OLD_SKILLS_DIR: &str = "manifold-skills";
pub const OLD_PLUGINS_DIR: &str = "manifold-plugins";
/// The setups that app downloaded: it goes once the app is gone.
pub const OLD_UPDATER_DIR: &str = "manifold-native-updater";
/// The holder's file name in an older install's data folder, without `.exe`.
pub const OLD_HOLDER: &str = "manifold-holder";
/// The macOS bundle's id before, whose web pages' stores move.
pub const OLD_BUNDLE_ID: &str = "com.manifold.app";
/// The data folder of the app before this one, only to keep out of.
pub const PREDECESSOR_DIR: &str = "manifold";
/// Claude Code's `settings.json` as it was before the app's first edit of it.
pub const CLAUDE_SETTINGS_BACKUP: &str = "settings.json.trunkr.bak";
/// The start of a file's name while it is being written, here and on an SSH host.
pub const PART_PREFIX: &str = ".trunkr-part-";

// --- In the keystore ---

/// The app's name in the Secret Service and KWallet.
pub const KEYSTORE_APP: &str = "trunkr";
/// The Secret Service item's label, as a keyring's window shows it.
pub const KEYRING_LABEL: &str = "Trunkr Safe Storage";
/// The Keychain's service is this and "Safe Storage", its account this and "Key".
pub const KEYCHAIN_APP: &str = "Trunkr";
/// The item before: read for as long as an install may still have only that one, never changed.
pub const OLD_KEYSTORE_APP: &str = "manifold";
/// The Keychain's item before, then the one named after the bundle.
pub const OLD_KEYCHAIN_APPS: [&str; 2] = ["manifold", "Manifold"];

/// What sealed values start with, so one kind never opens as another. For good: a changed tag
/// opens nothing that was sealed before.
pub const SEAL_LIBRARY_KEY: &str = "manifold-mcp-library-key:";
pub const SEAL_MCP_SIGN_IN: &str = "trunkr-mcp-sign-in:";
pub const SEAL_HOLDER_TOKEN: &str = "manifold-holder-token:";
pub const SEAL_HOLDER_TOOLS: &str = "manifold-holder-tools:";
/// What the key of the synced memory notes is derived with. For good, as the seals.
pub const MEMORY_KEY_INFO: &str = "manifold-memory-v1";

// --- Between a pane and the app ---

/// What the hook's line starts with after `ESC ] 777 ;`; the state follows as JSON.
pub const PULSE_OSC: &str = "trunkr;";
/// The hook's folder in a Claude folder; a hook command that names it is ours.
pub const PULSE_DIR: &str = "trunkr-pulse";
/// OpenCode's plugin, a file in the data folder.
pub const OPENCODE_PLUGIN: &str = "trunkr-pulse.js";

/// What every variable of the app's starts with.
pub const VAR_PREFIX: &str = "TRUNKR_";
/// Set in every pane.
pub const PANE_VAR: &str = "TRUNKR";
pub const PANE_ID_VAR: &str = "TRUNKR_PANE_ID";
pub const USAGE_VAR: &str = "TRUNKR_USAGE";
pub const FILE_MENTIONS_VAR: &str = "TRUNKR_FILE_MENTIONS";
pub const QUEUE_DIR_VAR: &str = "TRUNKR_QUEUE_DIR";
pub const TOOLS_SOCK_VAR: &str = "TRUNKR_TOOLS_SOCK";
pub const TOOLS_TOKEN_VAR: &str = "TRUNKR_TOOLS_TOKEN";
pub const TOOLS_HELPER_VAR: &str = "TRUNKR_TOOLS_HELPER";
/// In a pane on an OpenCode account, whose `XDG_DATA_HOME` is the account's folder: what that
/// variable was before, empty for not set. The shells OpenCode starts get it back.
pub const XDG_DATA_HOME_VAR: &str = "TRUNKR_XDG_DATA_HOME";
pub const ASKPASS_SOCK_VAR: &str = "TRUNKR_ASKPASS_SOCK";
pub const ASKPASS_TOKEN_VAR: &str = "TRUNKR_ASKPASS_TOKEN";

/// The agent tools' plugin and its server.
pub const TOOLS_PLUGIN: &str = "trunkr";
/// The server that tells an agent its workspace's About.
pub const ABOUT_SERVER: &str = "trunkr-about";
/// The agent tools' plugin folder, in the data folder.
pub const TOOLS_DIR: &str = "trunkr-agent-tools";

/// The start of askpass's pipe and of a holder's; a random part follows.
pub const ASKPASS_PIPE: &str = "trunkr-askpass-";
pub const HOLDER_PIPE: &str = "trunkr-holder-";
/// The start of the short folder a holder's socket is in where the data folder's path is too
/// long for one; the data folder's key follows.
pub const SOCKET_DIR: &str = "trunkr-";

// --- On an SSH host and in the network ---

/// The start of a kept tmux session's name; its id follows.
pub const TMUX_PREFIX: &str = "trunkr-";
/// The app's folder in the home folder of an SSH host: pasted images.
pub const HOST_DIR: &str = ".trunkr";
/// In [`HOST_DIR`]: the hooks a `claude` started on a server reports its state through.
pub const CLAUDE_STATUS: &str = "claude-status.json";
/// There too, for a `claude` whose state is not reported: only the hook that tells it the project
/// note.
pub const CLAUDE_NOTE: &str = "claude-note.json";
/// There too: the start of a project note's file; its key and `.md` follow.
pub const NOTE_PREFIX: &str = "note-";
/// The option of a tmux session on a server that names its project note's key, and the variable that
/// does where a shell there runs without tmux.
pub const TMUX_NOTE: &str = "@trunkr-note";
pub const NOTE_VAR: &str = "TRUNKR_NOTE";
/// The option of a tmux session on a server that keeps its agent's last state.
pub const TMUX_STATE: &str = "@trunkr";
/// The account's API, no trailing slash.
pub const PROD_API_URL: &str = "https://api.trunkr.dev";
/// The website, which has the library's lists.
pub const SITE: &str = "https://trunkr.dev";
/// The MCP catalog there.
pub const CATALOG_URL: &str = "https://trunkr.dev/mcp-catalog.json";
/// The picture of the app's Discord application.
pub const DISCORD_IMAGE: &str = "manifold";

// --- The same under the app's former name, only read, never written ---
//
// For good: a shell that kept running, a server, Codex's config and Claude Code's settings know
// them, and the app under its former name may be installed beside this one and writes them.

/// Its program: `Manifold.exe` in the folder of that name, `Manifold.app` on macOS.
pub const OLD_APP: &str = "Manifold";
/// Its program on Linux.
pub const OLD_APP_BINARY: &str = "manifold-native";
pub const OLD_CLAUDE_SETTINGS_BACKUP: &str = "settings.json.manifold.bak";
pub const OLD_PART_PREFIX: &str = ".manifold-part-";

pub const OLD_PULSE_OSC: &str = "manifold;";
/// Its hook's folder, which "Delete my data" takes too.
pub const OLD_PULSE_DIR: &str = "manifold-pulse";
pub const OLD_OPENCODE_PLUGIN: &str = "manifold-pulse.js";

pub const OLD_VAR_PREFIX: &str = "MANIFOLD_";
pub const OLD_PANE_VAR: &str = "MANIFOLD";
pub const OLD_PANE_ID_VAR: &str = "MANIFOLD_PANE_ID";
pub const OLD_USAGE_VAR: &str = "MANIFOLD_USAGE";
pub const OLD_FILE_MENTIONS_VAR: &str = "MANIFOLD_FILE_MENTIONS";
pub const OLD_QUEUE_DIR_VAR: &str = "MANIFOLD_QUEUE_DIR";
pub const OLD_TOOLS_SOCK_VAR: &str = "MANIFOLD_TOOLS_SOCK";
pub const OLD_TOOLS_TOKEN_VAR: &str = "MANIFOLD_TOOLS_TOKEN";
pub const OLD_TOOLS_HELPER_VAR: &str = "MANIFOLD_TOOLS_HELPER";
pub const OLD_ASKPASS_SOCK_VAR: &str = "MANIFOLD_ASKPASS_SOCK";
pub const OLD_ASKPASS_TOKEN_VAR: &str = "MANIFOLD_ASKPASS_TOKEN";
/// Every variable a pane of the former app has: none reaches a pane, or a program, of this one.
pub const OLD_VARS: [&str; 10] = [
    OLD_PANE_VAR,
    OLD_PANE_ID_VAR,
    OLD_USAGE_VAR,
    OLD_FILE_MENTIONS_VAR,
    OLD_QUEUE_DIR_VAR,
    OLD_TOOLS_SOCK_VAR,
    OLD_TOOLS_TOKEN_VAR,
    OLD_TOOLS_HELPER_VAR,
    OLD_ASKPASS_SOCK_VAR,
    OLD_ASKPASS_TOKEN_VAR,
];

pub const OLD_TOOLS_PLUGIN: &str = "manifold";
pub const OLD_TOOLS_DIR: &str = "manifold-agent-tools";
/// The projects' own beside it.
pub const OLD_TOOLS_SETS_DIR: &str = "manifold-agent-tools-sets";
pub const OLD_ASKPASS_PIPE: &str = "manifold-askpass-";
pub const OLD_HOLDER_PIPE: &str = "manifold-holder-";
pub const OLD_SOCKET_DIR: &str = "manifold-";
pub const OLD_TMUX_PREFIX: &str = "manifold-";

/// The first of two variables' names both of which `var` has a value for: a pair counts only
/// whole.
pub fn first_pair<const N: usize>(
    pairs: [(&str, &str); N],
    var: impl Fn(&str) -> Option<String>,
) -> Option<(String, String)> {
    let set = |name: &str| var(name).filter(|value| !value.is_empty());
    pairs.into_iter().find_map(|(one, other)| Some((set(one)?, set(other)?)))
}
