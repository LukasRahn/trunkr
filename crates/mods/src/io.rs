//! What a mod reaches outside its engine (#941): fetch, run, files and its store. A caller has
//! judged the call by the mod's rights already; fetch judges each redirect again.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};
use url::Url;

use crate::rights::{LOCAL_HOSTS, Rights};

/// The most of an answer a fetch reads.
pub const MAX_ANSWER: u64 = 2 << 20;
/// A fetch's time, its redirects included.
pub const FETCH_TIME: Duration = Duration::from_secs(20);
/// Redirects a fetch follows.
pub const MAX_REDIRECTS: usize = 5;
/// A command's time.
pub const RUN_TIME: Duration = Duration::from_secs(30);
/// The most of each output of a command that is kept.
pub const MAX_OUTPUT: usize = 1 << 20;
/// The largest file a mod reads or writes.
pub const MAX_FILE: u64 = 1 << 20;
/// The largest store, as JSON.
pub const MAX_STORE: usize = 256 * 1024;
/// The most entries a folder's list holds.
pub const MAX_ENTRIES: usize = 5000;
/// Headers the request sets from its address and body: a mod's own `Host` would reach a site
/// behind the host it may reach, and its own framing could split the request.
const OWN_HEADERS: [&str; 9] = [
    "host",
    "content-length",
    "transfer-encoding",
    "connection",
    "keep-alive",
    "upgrade",
    "te",
    "trailer",
    "expect",
];

/// A fetch as the mod asked for it.
#[derive(Clone, Debug, Default)]
pub struct FetchRequest {
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
}

/// Fetches `url`, following each redirect by hand only where `rights` allow it:
/// `{ status, headers, text }`.
pub fn fetch(rights: &Rights, url: &str, request: &FetchRequest) -> Result<Value, String> {
    let deadline = Instant::now() + FETCH_TIME;
    let mut url = rights.url(url).map_err(|e| e.to_string())?;
    let mut method = request.method.to_ascii_uppercase();
    let mut headers: Vec<(String, String)> = request
        .headers
        .iter()
        .filter(|(name, _)| {
            let name = name.to_ascii_lowercase();
            !OWN_HEADERS.contains(&name.as_str()) && !name.starts_with("proxy-")
        })
        .cloned()
        .collect();
    let mut body = request.body.clone();
    for _ in 0..=MAX_REDIRECTS {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err("took longer than 20 seconds".into());
        }
        let mut answer = send(&url, &method, &headers, body.as_deref(), left)?;
        let status = answer.status().as_u16();
        let location = answer.headers().get("location").and_then(|l| l.to_str().ok());
        if let (300..=399, Some(location)) = (status, location) {
            let next = url.join(location).map_err(|_| format!("a redirect to {location}"))?;
            let next = rights.url(next.as_str()).map_err(|e| e.to_string())?;
            if next.origin() != url.origin() {
                // As a browser does: what proves who the mod is stays with the host it named.
                let secret = ["authorization", "cookie", "proxy-authorization"];
                headers.retain(|(name, _)| !secret.contains(&name.to_ascii_lowercase().as_str()));
            }
            if !matches!(status, 307 | 308) {
                method = "GET".into();
                body = None;
            }
            url = next;
            continue;
        }
        let mut fields = Map::new();
        for (name, value) in answer.headers() {
            let value = String::from_utf8_lossy(value.as_bytes()).into_owned();
            match fields.get_mut(name.as_str()) {
                Some(Value::String(had)) => *had = format!("{had}, {value}"),
                _ => {
                    fields.insert(name.as_str().to_owned(), Value::String(value));
                }
            }
        }
        let text = answer
            .body_mut()
            .with_config()
            .limit(MAX_ANSWER)
            .lossy_utf8(true)
            .read_to_string()
            .map_err(|e| match e {
                ureq::Error::BodyExceedsLimit(_) => "the answer is larger than 2 MB".into(),
                e => e.to_string(),
            })?;
        return Ok(json!({ "status": status, "headers": fields, "text": text }));
    }
    Err("more than 5 redirects".into())
}

fn send(
    url: &Url,
    method: &str,
    headers: &[(String, String)],
    body: Option<&str>,
    left: Duration,
) -> Result<ureq::http::Response<ureq::Body>, String> {
    let local = url.host_str().is_some_and(|h| LOCAL_HOSTS.contains(&h));
    let tls =
        ureq::tls::TlsConfig::builder().root_certs(ureq::tls::RootCerts::PlatformVerifier).build();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        // A system proxy would take a request to this computer away from it.
        .proxy(if local { None } else { ureq::Proxy::try_from_env() })
        .timeout_global(Some(left))
        .http_status_as_error(false)
        .max_redirects(0)
        .tls_config(tls)
        .build()
        .into();
    let mut builder = ureq::http::Request::builder().method(method).uri(url.as_str());
    for (name, value) in headers {
        builder = builder.header(name, value);
    }
    let answer = match body {
        Some(body) => builder.body(body.to_owned()).map(|r| agent.run(r)),
        None => builder.body(()).map(|r| agent.run(r)),
    };
    answer.map_err(|e| e.to_string())?.map_err(|e| e.to_string())
}

/// Each running command's pid and whether it has exited.
type Running = Vec<(u32, Arc<AtomicBool>)>;

/// The commands a mod started that still run; ended all at once when the mod goes.
#[derive(Default)]
pub struct Kids {
    inner: Mutex<(bool, Running)>,
}

impl Kids {
    /// Adds a command, unless the mod is gone already.
    fn add(&self, pid: u32, exited: &Arc<AtomicBool>) -> bool {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if !inner.0 {
            inner.1.push((pid, exited.clone()));
        }
        !inner.0
    }

    fn remove(&self, pid: u32) {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner).1.retain(|(p, _)| *p != pid);
    }

    /// Ends every command and refuses any later one.
    pub fn stop(&self) {
        let kids = {
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            inner.0 = true;
            std::mem::take(&mut inner.1)
        };
        for (pid, exited) in kids {
            manifold_acp::process::end_tree(pid, exited);
        }
    }

    #[cfg(test)]
    pub fn pids(&self) -> Vec<u32> {
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.1.iter().map(|(pid, _)| *pid).collect()
    }
}

/// Runs `program` with `args` in `cwd`, never through a shell: `{ code, stdout, stderr }`.
pub fn run(
    program: &Path,
    args: &[String],
    cwd: &Path,
    env_drop: &[String],
    kids: &Kids,
) -> Result<Value, String> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for name in env_drop {
        cmd.env_remove(name);
    }
    // As for an agent pane (`manifold_acp::process`): no program from the current folder.
    cmd.env("NoDefaultCurrentDirectoryInExePath", "1");
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // A group of its own, so the end reaches what it started.
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let shown = program.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let mut child = cmd.spawn().map_err(|e| format!("{shown}: {e}"))?;
    let pid = child.id();
    let exited = Arc::new(AtomicBool::new(false));
    if !kids.add(pid, &exited) {
        manifold_acp::process::end_tree(pid, exited.clone());
        let _ = child.wait();
        exited.store(true, Ordering::SeqCst);
        return Err("the mod is off".into());
    }
    let stdout = child.stdout.take().map(read_capped);
    let stderr = child.stderr.take().map(read_capped);
    let start = Instant::now();
    let mut too_long = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if start.elapsed() > RUN_TIME => {
                too_long = true;
                manifold_acp::process::end_tree(pid, exited.clone());
                break child.wait().ok();
            }
            Ok(None) => thread::sleep(Duration::from_millis(20)),
            Err(_) => break None,
        }
    };
    exited.store(true, Ordering::SeqCst);
    kids.remove(pid);
    // shortcut: a grandchild that keeps the pipes open holds this worker until it ends; the
    // mod's other calls go on. Read with a deadline if one is seen to hang.
    let text = |out: Option<thread::JoinHandle<Vec<u8>>>| {
        let bytes = out.and_then(|h| h.join().ok()).unwrap_or_default();
        String::from_utf8_lossy(&bytes).into_owned()
    };
    let (stdout, stderr) = (text(stdout), text(stderr));
    if too_long {
        return Err(format!("{shown} took longer than 30 seconds"));
    }
    let code = status.and_then(|s| s.code());
    Ok(json!({ "code": code, "stdout": stdout, "stderr": stderr }))
}

/// Reads `from` to its end on a thread, keeping the first [`MAX_OUTPUT`] bytes.
fn read_capped(mut from: impl Read + Send + 'static) -> thread::JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut kept = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            match from.read(&mut buf) {
                Ok(0) | Err(_) => return kept,
                Ok(n) => {
                    let room = MAX_OUTPUT.saturating_sub(kept.len());
                    kept.extend_from_slice(&buf[..n.min(room)]);
                }
            }
        }
    })
}

/// A file's text.
pub fn read_file(path: &Path) -> Result<Value, String> {
    let shown = path.display();
    let meta = std::fs::metadata(path).map_err(|e| format!("{shown}: {e}"))?;
    // Not a pipe or a device: opening one could wait forever.
    if !meta.is_file() {
        return Err(format!("{shown} is not a file"));
    }
    let mut bytes = Vec::new();
    let file = std::fs::File::open(path).map_err(|e| format!("{shown}: {e}"))?;
    file.take(MAX_FILE + 1).read_to_end(&mut bytes).map_err(|e| format!("{shown}: {e}"))?;
    if bytes.len() as u64 > MAX_FILE {
        return Err(format!("{shown} is larger than 1 MB"));
    }
    let text = String::from_utf8(bytes).map_err(|_| format!("{shown} is not UTF-8 text"))?;
    Ok(Value::String(text))
}

/// A folder's entries: `[{ name, kind }]`, `kind` one of `file`, `folder`, `link`.
pub fn list(path: &Path) -> Result<Value, String> {
    let shown = path.display();
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(path).map_err(|e| format!("{shown}: {e}"))? {
        let entry = entry.map_err(|e| format!("{shown}: {e}"))?;
        if entries.len() == MAX_ENTRIES {
            return Err(format!("{shown} holds more than {MAX_ENTRIES} entries"));
        }
        let kind = match entry.file_type() {
            Ok(t) if t.is_symlink() => "link",
            Ok(t) if t.is_dir() => "folder",
            _ => "file",
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        entries.push(json!({ "name": name, "kind": kind }));
    }
    entries.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    Ok(Value::Array(entries))
}

/// Writes `text` to `path` whole or not at all.
pub fn write_file(path: &Path, text: &str) -> Result<Value, String> {
    if text.len() as u64 > MAX_FILE {
        return Err(format!("{} would be larger than 1 MB", path.display()));
    }
    manifold_config::atomic::write_atomic(path, text.as_bytes())
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(Value::Null)
}

/// The store at `path`; an empty one where there is none or it does not read.
pub fn load_store(path: &Path) -> Map<String, Value> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    match serde_json::from_str(&text) {
        Ok(Value::Object(map)) => map,
        _ => Map::new(),
    }
}

/// Writes the store, unless it would be larger than [`MAX_STORE`].
pub fn save_store(path: &Path, store: &Map<String, Value>) -> Result<(), String> {
    let text = serde_json::to_string(store).map_err(|e| e.to_string())?;
    if text.len() > MAX_STORE {
        return Err("the store would hold more than 256 KB".into());
    }
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder).map_err(|e| format!("the store: {e}"))?;
    }
    manifold_config::atomic::write_atomic(path, text.as_bytes())
        .map_err(|e| format!("the store: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_over_1_mb_is_not_read() {
        let dir = tempfile::tempdir().unwrap();
        let (fits, over) = (dir.path().join("fits.txt"), dir.path().join("over.txt"));
        std::fs::write(&fits, "x".repeat(MAX_FILE as usize)).unwrap();
        std::fs::write(&over, "x".repeat(MAX_FILE as usize + 1)).unwrap();
        assert_eq!(read_file(&fits).unwrap().as_str().map(str::len), Some(MAX_FILE as usize));
        assert!(read_file(&over).unwrap_err().ends_with("is larger than 1 MB"));
        assert!(read_file(dir.path()).unwrap_err().ends_with("is not a file"));
    }
}
