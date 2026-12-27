//! The loop in a real `sh`, started as a server's login shell starts it. On Windows that is the one
//! Git brings; without one there is nothing to test.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use trunkr_remote::{Failed, Output, Program, Request, Runner, StartError, loop_command};

const SOON: Duration = Duration::from_secs(20);

/// The folder of `sh` and what belongs to it; `None`: there is no `sh` here.
fn tools() -> Option<PathBuf> {
    if !cfg!(windows) {
        return Some("/bin".into());
    }
    let out = Command::new("git").arg("--exec-path").output().ok()?;
    let core = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    let bin = core.ancestors().nth(3)?.join("usr").join("bin");
    bin.join("sh.exe").is_file().then_some(bin)
}

/// A shell that runs `before`, then what ssh would hand it. `tmp` is its folder for temporary
/// files, but on a Mac, where `mktemp` goes by the one the system has for each user
/// ([`ITS_FOLDER`]).
fn shell(name: &str, tools: &Path, tmp: &Path, before: &str) -> Child {
    let mut path = vec![tools.to_owned()];
    path.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()));
    let mut cmd = Command::new(tools.join(name));
    cmd.args(["-c", &format!("{before}\n{}", loop_command())]);
    cmd.env("PATH", std::env::join_paths(path).unwrap()).env("TMPDIR", tmp);
    cmd.env("GIT_DIR", "/nowhere").env("SHELL", "/bin/sh");
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    cmd.spawn().unwrap()
}

fn start(tools: &Path, tmp: &Path) -> Runner {
    let ssh = shell("sh", tools, tmp, "echo hello; echo there >&2");
    Runner::start(ssh, &AtomicBool::new(false)).unwrap()
}

/// For [`shell`]'s `before`: the loop's own folder comes into `its` in `tmp` on every system, for a
/// test that looks at it ([`its_folder`]). The shell writes the program itself: one this process
/// wrote can be busy while another test starts something.
const ITS_FOLDER: &str = r#"mkdir "$TMPDIR/bin" "$TMPDIR/its"
printf '#!/bin/sh\nmkdir "$TMPDIR/its/$$" && echo "$TMPDIR/its/$$"\n' >"$TMPDIR/bin/mktemp"
chmod +x "$TMPDIR/bin/mktemp"
export PATH="$TMPDIR/bin:$PATH""#;

/// The folder a loop made in `tmp` behind [`ITS_FOLDER`], while it is there.
fn its_folder(tmp: &Path) -> Option<PathBuf> {
    let its = std::fs::read_dir(tmp.join("its")).expect("the loop asked for no folder");
    its.map(|entry| entry.unwrap().path()).next()
}

/// `path` as a program of this shell knows it.
fn there(path: &Path) -> String {
    let path = path.to_string_lossy().replace('\\', "/");
    match path.split_once(":/") {
        Some((drive, rest)) => format!("/{}/{rest}", drive.to_lowercase()),
        None => path,
    }
}

fn ask<'a>(args: &'a [&'a str], folder: &'a str) -> Request<'a> {
    Request {
        program: Program::Git,
        args,
        folder,
        env: &[],
        stdin: None,
        limit: SOON,
        max_out: 1 << 20,
        tail: false,
        cancelled: &|| false,
        begins: &|| {},
    }
}

fn said(run: Result<Output, Failed>) -> String {
    let out = run.unwrap();
    assert_eq!(out.code, 0, "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn every_argument_folder_and_byte_arrives_as_it_is() {
    let Some(tools) = tools() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let odd = tmp.path().join("a b'c $HOME `x` \u{e9}");
    std::fs::create_dir(&odd).unwrap();
    let run = start(&tools, tmp.path());
    let odd = there(&odd);
    said(run.run(&ask(&["init", "-q"], &odd)));
    // git prints each argument on a line of its own.
    let args = [
        "rev-parse",
        "--",
        "",
        "a b",
        "it's \"q\"",
        "$HOME",
        "`id`",
        "$(id)",
        "a\\nb\\0101",
        "*",
        "\u{e9}",
    ];
    let args: Vec<&str> = [&args[..], &["two\nlines\n", "x;y&z|w>v"]].concat();
    let printed = said(run.run(&ask(&args, &odd)));
    assert_eq!(printed, args[1..].iter().map(|a| format!("{a}\n")).collect::<String>());
    // The folder's own shell sees it, and the app's GIT_DIR is not there.
    let show = ["-c", "alias.at=!pwd; echo \"[$GIT_DIR][$WITH][$GIT_TERMINAL_PROMPT]\"", "at"];
    let with = Request { env: &[("WITH", "a 'b' $c")], ..ask(&show, &odd) };
    let at = said(run.run(&with));
    assert_eq!(at, format!("{odd}\n[][a 'b' $c][0]\n"));
    let without = said(run.run(&ask(&show, &odd)));
    assert!(without.ends_with("\n[][][0]\n"), "a variable is of its own request: {without}");
    // Its bytes too, a NUL among them.
    let bytes: Vec<u8> = (0..=255).cycle().take(5000).collect();
    let hash = |stdin: &[u8]| {
        said(run.run(&Request { stdin: Some(stdin), ..ask(&["hash-object", "--stdin"], &odd) }))
    };
    let file = tmp.path().join("bytes");
    std::fs::write(&file, &bytes).unwrap();
    let own = Command::new("git").arg("hash-object").arg(&file).output().unwrap();
    assert_eq!(hash(&bytes), String::from_utf8(own.stdout).unwrap());
    assert_eq!(hash(b""), "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391\n");
}

#[test]
fn an_output_is_whole_or_cut_where_it_was_said() {
    let Some(tools) = tools() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let run = start(&tools, tmp.path());
    let print = ["-c", "alias.p=!printf '%s' 0123456789; printf bad >&2; exit 3", "p"];
    let of = |max_out, tail| run.run(&Request { max_out, tail, ..ask(&print, "/") }).unwrap();
    let out =
        |stdout: &str, cut| Output { code: 3, stdout: stdout.into(), stderr: b"bad".into(), cut };
    assert_eq!(of(100, false), out("0123456789", false));
    assert_eq!(of(10, true), out("0123456789", false));
    assert_eq!(of(4, false), out("0123", true));
    assert_eq!(of(4, true), out("6789", true));
}

#[test]
fn what_cannot_run_says_so_and_the_next_one_does() {
    let Some(tools) = tools() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let run = start(&tools, tmp.path());
    assert_eq!(run.run(&ask(&["--version"], "/no/such/folder")), Err(Failed::NoFolder));
    for bad in ["relative", "", "/a\0b"] {
        assert_eq!(run.run(&ask(&["--version"], bad)), Err(Failed::NoFolder), "{bad:?}");
    }
    let tmux = Request { program: Program::Tmux, ..ask(&["-V"], "/") };
    assert!(matches!(run.run(&tmux), Err(Failed::NoProgram) | Ok(_)));
    let names = ["git", "no-such-agent-x", "x; echo git2", "-x"];
    let agents = Request { program: Program::FindAgents, ..ask(&names, "/") };
    let found = said(run.run(&agents));
    assert_eq!(trunkr_remote::found_agents(&found, &names), Some(vec!["git"]));
    assert!(said(run.run(&ask(&["--version"], "/"))).starts_with("git version"));
}

#[test]
fn one_that_is_ended_leaves_the_connection_and_the_others_wait_their_turn() {
    let Some(tools) = tools() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let run = Arc::new(start(&tools, tmp.path()));
    let long = ["-c", "alias.w=!exec sleep 60", "w"];
    let start = Instant::now();
    let late = Request { limit: Duration::from_millis(400), ..ask(&long, "/") };
    assert_eq!(run.run(&late), Err(Failed::TimedOut));
    assert!(said(run.run(&ask(&["--version"], "/"))).starts_with("git version"));

    let stop = Arc::new(AtomicBool::new(false));
    let first = thread::spawn({
        let (run, stop) = (run.clone(), stop.clone());
        move || {
            let stop = move || stop.load(Ordering::SeqCst);
            run.run(&Request {
                cancelled: &stop,
                ..ask(&["-c", "alias.w=!exec sleep 60", "w"], "/")
            })
        }
    });
    thread::sleep(Duration::from_millis(300));
    // It gives up before its turn comes.
    let quick = Instant::now();
    let given_up = move || quick.elapsed() > Duration::from_millis(200);
    let began = AtomicBool::new(false);
    let begins = || began.store(true, Ordering::SeqCst);
    let queued = Request { cancelled: &given_up, begins: &begins, ..ask(&["--version"], "/") };
    assert_eq!(run.run(&queued), Err(Failed::Cancelled));
    assert!(!began.load(Ordering::SeqCst), "its turn did not come");
    let next = thread::spawn({
        let run = run.clone();
        move || run.run(&ask(&["--version"], "/"))
    });
    stop.store(true, Ordering::SeqCst);
    assert_eq!(first.join().unwrap(), Err(Failed::Cancelled));
    assert!(said(next.join().unwrap()).starts_with("git version"));
    assert!(start.elapsed() < Duration::from_secs(40), "none ran its minute");
}

/// A hook, or an ssh it waits for, is another process than git: it ends with it. Not with Git's `sh`
/// on Windows, whose groups end at a program of Windows' own.
#[cfg(unix)]
#[test]
fn what_a_program_started_ends_with_it() {
    let Some(tools) = tools() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let out = tempfile::tempdir().unwrap();
    let run = start(&tools, tmp.path());
    let late = out.path().join("late");
    let hook = format!("alias.w=!sh -c 'sleep 3; echo x >\"{}\"'; true", there(&late));
    let began = Instant::now();
    let limit = Duration::from_millis(500);
    let w = ["-c", &hook, "w"];
    assert_eq!(run.run(&Request { limit, ..ask(&w, "/") }), Err(Failed::TimedOut));
    assert!(said(run.run(&ask(&["--version"], "/"))).starts_with("git version"));
    thread::sleep(Duration::from_secs(5).saturating_sub(began.elapsed()));
    assert!(!late.exists(), "it ran on");
}

/// A server whose `sh` is a zsh: that has words of its own, and ends when it is asked for groups
/// without a terminal.
#[cfg(unix)]
#[test]
fn a_zsh_runs_it_too() {
    let zsh = ["/bin/zsh", "/usr/bin/zsh"].into_iter().find(|path| Path::new(path).is_file());
    let Some(zsh) = zsh else { return };
    let (tools, tmp) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    std::os::unix::fs::symlink(zsh, tools.path().join("sh")).unwrap();
    let run = start(tools.path(), tmp.path());
    assert!(said(run.run(&ask(&["--version"], "/"))).starts_with("git version"));
}

/// What a program leaves running (`git maintenance`) writes into no answer after its own.
#[test]
fn an_answer_has_nothing_of_what_ran_before() {
    let Some(tools) = tools() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let run = start(&tools, tmp.path());
    let leaves = ["-c", "alias.w=!(sleep 1; echo late; echo late >&2) & echo now", "w"];
    assert_eq!(said(run.run(&ask(&leaves, "/"))), "now\n");
    let next = ["-c", "alias.w=!sleep 2; echo next", "w"];
    let out = run.run(&ask(&next, "/")).unwrap();
    assert_eq!((out.stdout, out.stderr), (b"next\n".to_vec(), Vec::new()));
}

/// Others write to the folder its own is in. One that is gone, or that somebody put there instead,
/// gets nothing: the next connection makes its own.
#[test]
fn a_folder_that_is_not_its_own_any_more_ends_the_connection() {
    let Some(tools) = tools() else { return };
    for link in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let ssh = shell("sh", &tools, tmp.path(), ITS_FOLDER);
        let run = Runner::start(ssh, &AtomicBool::new(false)).unwrap();
        assert!(said(run.run(&ask(&["--version"], "/"))).starts_with("git version"));
        let own = its_folder(tmp.path()).unwrap();
        std::fs::remove_dir_all(&own).unwrap();
        let other = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        if link {
            std::os::unix::fs::symlink(other.path(), &own).unwrap();
        }
        assert_eq!(run.run(&ask(&["--version"], "/")), Err(Failed::Lost), "a link: {link}");
        assert_eq!(std::fs::read_dir(other.path()).unwrap().count(), 0);
    }
}

/// The app has git's ssh ask nothing, but what the server sets for git itself holds.
#[test]
fn the_ssh_the_server_chose_for_git_stays() {
    let Some(tools) = tools() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let show = ["-c", "alias.s=!echo \"[$GIT_SSH][$GIT_SSH_COMMAND][$OTHER]\"", "s"];
    let env = [("GIT_SSH_COMMAND", "ssh -oBatchMode=yes"), ("OTHER", "x")];
    for (before, says) in [
        ("", "[][ssh -oBatchMode=yes][x]\n"),
        ("export GIT_SSH=own-ssh", "[own-ssh][][x]\n"),
        ("export GIT_SSH_COMMAND='ssh -i /k'", "[][ssh -i /k][x]\n"),
    ] {
        let ssh = shell("sh", &tools, tmp.path(), before);
        let run = Runner::start(ssh, &AtomicBool::new(false)).unwrap();
        assert_eq!(said(run.run(&Request { env: &env, ..ask(&show, "/") })), says, "{before}");
    }
}

#[test]
fn the_end_of_the_connection_ends_what_runs_and_clears_up() {
    let Some(tools) = tools() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let ssh = shell("sh", &tools, tmp.path(), ITS_FOLDER);
    let run = Arc::new(Runner::start(ssh, &AtomicBool::new(false)).unwrap());
    assert!(its_folder(tmp.path()).is_some_and(|its| its.is_dir()));
    let waits = thread::spawn({
        let run = run.clone();
        move || run.run(&ask(&["-c", "alias.w=!exec sleep 60", "w"], "/"))
    });
    thread::sleep(Duration::from_millis(500));
    run.close();
    assert_eq!(waits.join().unwrap(), Err(Failed::Lost));
    assert_eq!(run.run(&ask(&["--version"], "/")), Err(Failed::Lost));
    let until = Instant::now() + SOON;
    while run.ended().is_none() {
        assert!(Instant::now() < until, "the process is still there");
        thread::sleep(Duration::from_millis(20));
    }
    // Killing the shell itself says nothing to the loop where it is that shell: only a real ssh, or
    // the end of its input, lets it clear up. So here the input ends.
    let tmp = tempfile::tempdir().unwrap();
    let mut ssh = shell("sh", &tools, tmp.path(), ITS_FOLDER);
    drop(ssh.stdin.take());
    let out = ssh.wait_with_output().unwrap();
    let said = String::from_utf8_lossy(&out.stdout).into_owned();
    let time = said.strip_prefix("\ntrunkr-runner 1 ").and_then(|rest| rest.split(' ').next());
    assert!(time.is_some_and(|time| time.parse::<u32>().is_ok()), "{said}");
    assert!(out.status.success());
    assert_eq!(its_folder(tmp.path()), None, "its files stay on the server");
}

#[test]
fn a_start_that_does_not_come_says_why() {
    let Some(tools) = tools() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let begin = |before: &str| {
        let ssh = shell("sh", &tools, tmp.path(), before);
        Runner::start(ssh, &AtomicBool::new(false)).map(|_| ())
    };
    let refused = begin("echo 'me@h: Permission denied (publickey).' >&2; exit 255");
    let Err(StartError::Ended(ended)) = refused else { panic!("{refused:?}") };
    assert_eq!((ended.code, ended.text().as_str()), (255, "me@h: Permission denied (publickey)."));
    assert_eq!(begin("exit 127"), Err(StartError::NoShell));
    let ssh = shell("sh", &tools, tmp.path(), "exec sleep 30");
    assert_eq!(Runner::start(ssh, &AtomicBool::new(true)).err(), Some(StartError::Stopped));
}
