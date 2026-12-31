//! A repository fetched whole from an address the user typed, into a new folder.
//!
//! The folder is made here first, which fails where one of that name is: so whatever is in it is
//! from this call, and goes when git fails or the user cancels. Once git is done the repository is
//! trusted: git wrote its settings and hooks here itself, and the user asked for it. One that an agent
//! asked for is not ([`Git::clone_untrusted`]).

use std::fs;
use std::io;
use std::path::Path;
use std::thread;
use std::time::Duration;

use trunkr_core::home::same_path;
use trunkr_core::path_links::is_network_path;
use trunkr_core::projects::folder_name_problem;

use crate::preflight;
use crate::remote::{NOT_TRUSTED, REFUSES};
use crate::run::{CLONE, CLONE_BATCH, Call, Failed, Watch};
use crate::service::{Git, error_line, not_run};

const NO_GIT: &str = "git is not installed";
const NOT_CLONED: &str = "git could not clone it";
const UNKNOWN_SERVER: &str = "Unknown server: ssh to it once";
const CHANGED_SERVER: &str = "This server's ssh key has changed. Check it.";
const NO_ACCESS: &str = "No access. Sign in with git or gh first.";
/// Signed in, and still not let in.
const NO_RIGHTS: &str = "This account has no access there.";
/// Over ssh, which asks for no password here.
const NO_KEY: &str = "No access: needs an ssh key";
const NO_REPOSITORY: &str = "No repository at this address.";
const BAD_CERTIFICATE: &str = "The server's certificate is not trusted.";
/// Said with the server's name in front.
const NO_SERVER: &str = "can't be reached";

/// What git and ssh say for each cause, the first that fits: ssh says that a server's key changed
/// in more lines than that it cannot check one.
const CAUSES: [(&str, &[&str]); 8] = [
    (CHANGED_SERVER, &["REMOTE HOST IDENTIFICATION HAS CHANGED"]),
    (UNKNOWN_SERVER, &["Host key verification failed"]),
    (
        NO_REPOSITORY,
        &[
            "epository not found",
            "' not found",
            "' does not exist",
            "not appear to be a git repository",
            "error: 404",
        ],
    ),
    (NO_KEY, &["Permission denied ("]),
    (
        NO_ACCESS,
        &[
            "Authentication failed",
            "could not read Username",
            "could not read Password",
            "error: 401",
        ],
    ),
    (NO_RIGHTS, &REFUSES),
    (BAD_CERTIFICATE, &NOT_TRUSTED),
    (
        NO_SERVER,
        &[
            "Could not resolve host",
            "Failed to connect",
            "Connection refused",
            "Connection timed out",
            "Network is unreachable",
            // Whatever else is between here and the server.
            "unable to access",
        ],
    ),
];

impl Git {
    /// Clones `address` into the new folder `name` in `into`, and gives that folder. The address is
    /// one [`trunkr_core::projects::clone_address`] took. Failed or cancelled, the folder is gone
    /// again. Why it failed is one line for the user, and below it git's own where there is one.
    pub fn clone_repo(
        &self,
        address: &str,
        into: &str,
        name: &str,
        watch: &Watch,
    ) -> Result<String, String> {
        let path = self.clone_untrusted(address, into, name, watch)?;
        self.trust_clone(&Path::new(into).join(name), &path);
        Ok(path)
    }

    /// [`Self::clone_repo`] from an address the user did not type: whether to trust what came of it is
    /// theirs to say.
    pub fn clone_untrusted(
        &self,
        address: &str,
        into: &str,
        name: &str,
        watch: &Watch,
    ) -> Result<String, String> {
        if let Some(why) = folder_name_problem(name) {
            return Err(why.into());
        }
        if is_network_path(into) {
            return Err(concat!("Choose a folder on ", trunkr_core::here!()).into());
        }
        // git reads the settings of a repository around it.
        if preflight::check(Path::new(into)).is_err() {
            return Err("The git files around this folder point outside it".into());
        }
        let folder = Path::new(into).join(name);
        fs::create_dir(&folder).map_err(|e| match e.kind() {
            io::ErrorKind::AlreadyExists => format!("\u{201c}{name}\u{201d} is there already"),
            io::ErrorKind::NotFound => format!("There is no folder {into}"),
            _ => format!("No folder can be made in {into}"),
        })?;
        let done = folder.to_str().ok_or_else(|| NOT_CLONED.to_owned()).and_then(|path| {
            self.fetch_whole(address, into, path, watch)?;
            Ok(path.to_owned())
        });
        done.inspect_err(|_| remove_made(&folder))
    }

    fn fetch_whole(
        &self,
        address: &str,
        into: &str,
        folder: &str,
        watch: &Watch,
    ) -> Result<(), String> {
        let own = |scope: &&str| self.has_own_ssh(&[scope, "--includes"], into);
        let own = ["--global", "--system"].iter().any(own);
        let opts = if own { &CLONE } else { &CLONE_BATCH };
        let args = ["clone", "--progress", "--", address, folder];
        let call = Call { watch: Some(watch), ..Call::new(&args, into, opts) };
        match self.run(&call) {
            Ok(out) if out.code == 0 => Ok(()),
            Ok(out) => Err(why_not(&out.stderr, address)),
            Err(Failed::Spawn) => Err(NO_GIT.into()),
            Err(failed) => Err(not_run(failed)),
        }
    }

    /// The trust goes to the root as git spells it, and only where that is the new folder.
    fn trust_clone(&self, folder: &Path, path: &str) {
        let real = preflight::real(folder);
        if let Ok(root) = self.resolve_root(path)
            && same_path(&root, &real.to_string_lossy(), cfg!(windows))
        {
            self.trust_root(&root);
        }
    }
}

/// Why git did not clone, for a user who knows no git, and in a second line what git itself said of
/// it, with the server in place of the address.
fn why_not(stderr: &str, address: &str) -> String {
    let known = CAUSES.iter().find(|(_, signs)| signs.iter().any(|sign| stderr.contains(sign)));
    let server = server(address);
    let why = match known {
        Some(&(NO_SERVER, _)) if server.is_empty() => format!("The server {NO_SERVER}"),
        Some(&(NO_SERVER, _)) => format!("{server} {NO_SERVER}"),
        Some(&(cause, _)) => cause.to_owned(),
        None => NOT_CLONED.to_owned(),
    };
    let line = error_line(&stderr.replace(address, server));
    if line.is_empty() { why } else { format!("{why}\n{line}") }
}

/// The server an address names.
fn server(address: &str) -> &str {
    let rest = address.split_once("://").map_or(address, |(_, rest)| rest);
    let server = rest.split('/').next().unwrap_or_default();
    let server = server.rsplit_once('@').map_or(server, |(_, server)| server);
    server.split(':').next().unwrap_or_default()
}

/// Removes the folder this call made. A program that looks at every new file, or git's own that is
/// just ending, can hold one for a moment on Windows.
pub(crate) fn remove_made(folder: &Path) {
    for wait in [100, 300, 1000, 0] {
        match fs::remove_dir_all(folder) {
            Err(e) if e.kind() != io::ErrorKind::NotFound && wait > 0 => {
                thread::sleep(Duration::from_millis(wait));
            }
            _ => return,
        }
    }
}

/// How far a clone is, in percent, from the last line git wrote ([`Watch::line`]). `None`: it does
/// not say. Fetching takes nearly all of the time, so the two steps after it have the last tenth.
pub fn clone_percent(line: &str) -> Option<u8> {
    let steps =
        [("Receiving objects:", 0, 90), ("Resolving deltas:", 90, 5), ("Updating files:", 95, 5)];
    let (rest, from, share) = steps
        .iter()
        .find_map(|&(step, from, share)| Some((line.strip_prefix(step)?, from, share)))?;
    let done: u32 = rest.split_once('%')?.0.trim().parse().ok()?;
    u8::try_from(from + done.min(100) * share / 100).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run::Output;
    use crate::trust::TrustStore;
    use std::sync::{Arc, Mutex};
    use trunkr_config::repair::Platform;

    #[test]
    fn the_address_comes_after_the_options_and_no_ssh_can_ask() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let calls = seen.clone();
        let run = move |call: &Call| {
            let args: Vec<String> = call.args[2..].iter().map(|arg| arg.to_string()).collect();
            let code = if args[0] == "clone" { 0 } else { 1 };
            calls.lock().unwrap().push((args, *call.opts, call.watch.is_some()));
            Ok(Output { code, ..Output::default() })
        };
        let git = Git::new(Box::new(run), TrustStore::open(None, Platform::current()));
        let tmp = tempfile::tempdir().unwrap();
        let into = tmp.path().to_str().unwrap();
        let address = "git@example.test:acme/shop.git";
        let folder = git.clone_repo(address, into, "shop", &Watch::default()).unwrap();
        let seen = seen.lock().unwrap();
        let clone = seen.iter().find(|(args, ..)| args[0] == "clone").unwrap();
        assert_eq!(clone.0, ["clone", "--progress", "--", address, folder.as_str()]);
        assert!(clone.2, "nobody could cancel it");
        if std::env::var_os("GIT_SSH_COMMAND").is_none() && std::env::var_os("GIT_SSH").is_none() {
            assert_eq!(clone.1, CLONE_BATCH);
            // The settings of a repository around the folder are not asked.
            let asked = seen.iter().filter(|(args, ..)| args[0] == "config");
            let scopes: Vec<&str> = asked.map(|(args, ..)| args[1].as_str()).collect();
            assert_eq!(scopes, ["--global", "--system"]);
        }
        for name in ["", "..", "a/b", "con"] {
            assert!(git.clone_repo(address, into, name, &Watch::default()).is_err(), "{name}");
        }
        let share = git.clone_repo(address, "//server/share", "x", &Watch::default());
        assert_eq!(share, Err(concat!("Choose a folder on ", trunkr_core::here!()).into()));
    }

    #[test]
    fn a_failure_is_said_in_plain_words() {
        let address = "https://example.test/acme/shop.git";
        let both = |stderr: &str| why_not(stderr, address);
        let of = |stderr: &str| both(stderr).lines().next().unwrap().to_owned();
        assert_eq!(
            of("Cloning into 'shop'...\nremote: Repository not found.\nfatal: repository \
                'https://example.test/acme/shop.git/' not found\n"),
            NO_REPOSITORY
        );
        assert_eq!(
            of("Host key verification failed.\nfatal: Could not read from…"),
            UNKNOWN_SERVER
        );
        let changed = "@ WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED! @\nHost key verification \
            failed.\n";
        assert_eq!(of(changed), CHANGED_SERVER, "never told to just connect");
        assert_eq!(
            of("fatal: could not read Username for 'https://example.test': terminal prompts \
                disabled\n"),
            NO_ACCESS
        );
        assert_eq!(of("git@example.test: Permission denied (publickey).\n"), NO_KEY);
        let reach = |why: &str| of(&format!("fatal: unable to access '{address}/': {why}\n"));
        assert_eq!(reach("The requested URL returned error: 403"), NO_RIGHTS);
        assert_eq!(reach("SSL certificate problem: self-signed certificate"), BAD_CERTIFICATE);
        // git's own line stands below ours, without the address, which can hold a password.
        let odd = format!("fatal: unable to access '{address}/': CONNECT tunnel failed\n");
        let ours = "example.test can't be reached";
        let theirs = "fatal: unable to access 'example.test/': CONNECT tunnel failed";
        assert_eq!(both(&odd), format!("{ours}\n{theirs}"));
        assert_eq!(both("fatal: odd\n"), format!("{NOT_CLONED}\nfatal: odd"));
        assert_eq!(both(""), NOT_CLONED);
        assert_eq!(server("git@example.test:acme/shop.git"), "example.test");
        assert_eq!(server("ssh://git@example.test:2222/x"), "example.test");
    }

    #[test]
    fn the_percent_only_grows_from_step_to_step() {
        let lines = [
            ("Cloning into 'C:/shop'...", None),
            ("remote: Counting objects: 100% (7/7), done.", None),
            ("Receiving objects:   0% (0/7)", Some(0)),
            ("Receiving objects:  50% (3/7), 1.20 MiB | 600.00 KiB/s", Some(45)),
            ("Receiving objects: 100% (7/7), done.", Some(90)),
            ("Resolving deltas:   0% (0/2)", Some(90)),
            ("Updating files: 100% (900/900), done.", Some(100)),
            ("Receiving objects: soon", None),
        ];
        for (line, percent) in lines {
            assert_eq!(clone_percent(line), percent, "{line}");
        }
    }
}
