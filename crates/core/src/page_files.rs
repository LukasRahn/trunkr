//! A local HTML file in the browser pane (#691): Trunkr serves the file's folder on loopback,
//! the same way on every platform, so the page loads what lies beside it (its CSS, scripts,
//! pictures, the other pages it links to) and nothing else of the disk.
//!
//! - One server per pane and folder ([`FileServer`]), on a port the system picks, every address
//!   under a random token ([`Zone::File`]): no other page or program here can guess where it is.
//!   It answers only `Host: 127.0.0.1:<port>`, so a public name that resolves to loopback gets
//!   nothing.
//! - Files only: no folder listing, no dot-file or dot-folder, no `..`, no `:` (an NTFS stream).
//!   Every path is resolved on the disk, links and junctions too, and must still lie inside the
//!   folder, resolved the same way ([`resolve`]).
//! - The folder is never the home folder, Downloads, Desktop or Documents, one above them or a
//!   drive's root ([`html_file`]): a page there would read the whole profile, or every download.
//! - Every answer says `no-store` (a reload shows the file as it is now), `nosniff` and
//!   `no-referrer` (the token never leaves in a `Referer`).
//!
//! The page loads `http://127.0.0.1:<port>/<token>/<name>`; the address bar and the leaf say the
//! file's `file:` address ([`HtmlFile::url`], [`FileServer::file_of`]).

use std::fs::File;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;

use url::Url;

use crate::browser_pane::{Refusal, Zone, is_html};

/// The most connections served at once: a page's parallel loads, not a flood.
const MAX_CONNECTIONS: usize = 32;
/// The most a request's head may be, and how long it may take to come.
const HEAD_MAX: usize = 16 * 1024;
const READ_WAIT: Duration = Duration::from_secs(10);
const WRITE_WAIT: Duration = Duration::from_secs(30);

/// A local HTML file the pane may show: its folder and its name, as the disk resolves them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HtmlFile {
    pub folder: PathBuf,
    pub name: String,
}

impl HtmlFile {
    /// Its `file:` address: what the leaf stores and the address bar shows.
    pub fn url(&self) -> String {
        url_of(&self.folder.join(&self.name)).unwrap_or_default()
    }
}

/// The `file:` address of `path`; `None` where it is not a whole one.
pub fn url_of(path: &Path) -> Option<String> {
    Url::from_file_path(path).map(String::from).ok()
}

/// `path` (from [`crate::browser_pane::file_input`]) as the pane opens it, resolved on the disk
/// (links and junctions too), or why not. `wide`: the folders a page must not read the whole of,
/// nor of one above them: the home folder, and those a download lands in (Downloads, Desktop,
/// Documents), where a page from elsewhere would read everything beside it.
pub fn html_file(path: &Path, wide: &[PathBuf]) -> Result<HtmlFile, Refusal> {
    let real = std::fs::canonicalize(path).map_err(|_| Refusal::NoFile)?;
    if !real.is_file() {
        return Err(Refusal::NoFile);
    }
    if !is_html(&real) {
        return Err(Refusal::NotHtml);
    }
    if !on_this_computer(&real) {
        return Err(Refusal::NotLocalFile);
    }
    let folder = real.parent().ok_or(Refusal::NoFile)?;
    let name = real.file_name().and_then(|n| n.to_str()).ok_or(Refusal::NotLocalFile)?;
    let mut wide = wide.iter().filter_map(|w| std::fs::canonicalize(w).ok());
    if folder.parent().is_none() || wide.any(|w| w.starts_with(folder)) {
        return Err(Refusal::WideFolder);
    }
    Ok(HtmlFile { folder: plain(folder), name: name.to_owned() })
}

/// `folder` as the disk has it, which is how [`html_file`] names one; `None`: it is not there.
pub fn real_folder(folder: &Path) -> Option<PathBuf> {
    std::fs::canonicalize(folder).ok().map(|real| plain(&real))
}

/// A resolved path on a drive of this computer: never a share.
#[cfg(windows)]
fn on_this_computer(real: &Path) -> bool {
    use std::path::Prefix;
    match real.components().next() {
        Some(Component::Prefix(p)) => matches!(p.kind(), Prefix::VerbatimDisk(_) | Prefix::Disk(_)),
        _ => false,
    }
}

#[cfg(not(windows))]
fn on_this_computer(_: &Path) -> bool {
    true
}

/// `path` without Windows' `\\?\` before a drive, as the user writes it.
fn plain(path: &Path) -> PathBuf {
    #[cfg(windows)]
    if let Some(rest) = path.to_str().and_then(|p| p.strip_prefix(r"\\?\"))
        && rest.as_bytes().get(1) == Some(&b':')
    {
        return PathBuf::from(rest);
    }
    path.to_owned()
}

/// What a page may load that no click of the user's leads to ([`FileServer::start_shut`]): what
/// lies beside it and what it has in itself, nothing else, and it opens nothing: no window, no
/// dialog, a printer's neither. Every answer says so, one without a file too: in a frame it would
/// be a page of the same origin without rules. No worker of any kind: a service worker could answer
/// for this server without them ([`route`]), and a shared one has them in some engines only.
const SHUT: &str = "Content-Security-Policy: default-src 'self' 'unsafe-inline' 'unsafe-eval' \
    data: blob:; worker-src 'none'; form-action 'none'; object-src 'none'; \
    sandbox allow-scripts allow-same-origin\r\n";

/// Serves one folder until dropped.
pub struct FileServer {
    zone: Zone,
    folder: PathBuf,
    stop: Arc<AtomicBool>,
}

impl FileServer {
    /// Serves `folder` (an [`HtmlFile`]'s) on a new port under a new token.
    pub fn start(folder: &Path) -> io::Result<FileServer> {
        FileServer::with(folder, "")
    }

    /// The same for pages that may ask nobody else for anything. A link gives them nothing, wherever
    /// it leads: one to a share would sign the user in there.
    pub fn start_shut(folder: &Path) -> io::Result<FileServer> {
        FileServer::with(folder, SHUT)
    }

    /// `rules`: a line of every file's head.
    fn with(folder: &Path, rules: &'static str) -> io::Result<FileServer> {
        let root = std::fs::canonicalize(folder)?;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let port = listener.local_addr()?.port();
        let mut bytes = [0u8; 16];
        getrandom::getrandom(&mut bytes).map_err(|e| io::Error::other(e.to_string()))?;
        let token = u128::from_le_bytes(bytes);
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        thread::Builder::new()
            .name("page-files".into())
            .spawn(move || serve(listener, root, (port, token), rules, flag))?;
        Ok(FileServer { zone: Zone::File { port, token }, folder: folder.to_owned(), stop })
    }

    /// The zone its pages stay in.
    pub fn zone(&self) -> Zone {
        self.zone
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// The address the page loads for `name`, a file in the folder.
    pub fn url_of(&self, name: &str) -> String {
        let base = self.zone.file_base().unwrap_or_default();
        let Ok(mut url) = Url::parse(&base) else { return base };
        if let Ok(mut path) = url.path_segments_mut() {
            path.pop_if_empty().push(name);
        }
        url.into()
    }

    /// The `file:` address of the page at `url` when this server serves it (its query and
    /// fragment kept), else `None`: what the address bar shows of a page that went to another
    /// file of the folder.
    pub fn file_of(&self, url: &str) -> Option<String> {
        let base = self.zone.file_base()?;
        let url = Url::parse(url).ok()?;
        let rest = url.as_str().strip_prefix(base.as_str())?;
        below(&self.folder, rest).map(String::from)
    }
}

/// The `file:` address `rest` names below `folder`'s, or `None` when it leads anywhere else.
/// `join` reads `rest` as a reference, which may name another host (`//host/share/x`: a share
/// Windows would log in to), another scheme (`x:/…`, which the address bar would show) or the
/// root (`/x`).
fn below(folder: &Path, rest: &str) -> Option<Url> {
    let base = Url::from_directory_path(folder).ok()?;
    base.join(rest).ok().filter(|url| url.as_str().starts_with(base.as_str()))
}

impl Drop for FileServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // The accept loop waits for a connection: this one lets it see the stop.
        if let Zone::File { port, .. } = self.zone {
            let at = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
            let _ = TcpStream::connect_timeout(&at, Duration::from_millis(200));
        }
    }
}

/// The accept loop: a thread per connection, at most [`MAX_CONNECTIONS`] at once.
fn serve(
    listener: TcpListener,
    root: PathBuf,
    at: (u16, u128),
    rules: &'static str,
    stop: Arc<AtomicBool>,
) {
    let busy = Arc::new(AtomicUsize::new(0));
    for conn in listener.incoming() {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let Ok(conn) = conn else {
            // Out of handles, say: no loop that spins.
            thread::sleep(Duration::from_millis(50));
            continue;
        };
        if busy.load(Ordering::Relaxed) >= MAX_CONNECTIONS {
            continue;
        }
        busy.fetch_add(1, Ordering::Relaxed);
        let (root, done) = (root.clone(), busy.clone());
        let spawned = thread::Builder::new().name("page-file".into()).spawn(move || {
            answer(conn, &root, at, rules);
            done.fetch_sub(1, Ordering::Relaxed);
        });
        if spawned.is_err() {
            busy.fetch_sub(1, Ordering::Relaxed);
        }
    }
}

/// One request on `conn`, then the connection closes.
fn answer(mut conn: TcpStream, root: &Path, (port, token): (u16, u128), rules: &str) {
    let _ = conn.set_read_timeout(Some(READ_WAIT));
    let _ = conn.set_write_timeout(Some(WRITE_WAIT));
    let asked = match read_head(&mut conn) {
        Some(head) => route(&head, root, port, token, !rules.is_empty()),
        None => Err(400),
    };
    // shortcut: the file is opened by the path that was checked; one swapped for a link between
    // the check and the open is followed. Open it with no-follow flags if a page ever races that.
    let file = asked.and_then(|(path, body)| match File::open(&path) {
        Ok(file) => Ok((file, path, body)),
        Err(_) => Err(404),
    });
    let _ = match file {
        Ok((file, path, body)) => send(&mut conn, file, &path, rules, body),
        Err(status) => conn.write_all(status_head(status, rules).as_bytes()),
    };
}

/// The request's head, up to its empty line; `None` when it is too long, not text, or never ends.
fn read_head(conn: &mut TcpStream) -> Option<String> {
    let mut head = Vec::new();
    let mut buf = [0u8; 2048];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        if head.len() > HEAD_MAX {
            return None;
        }
        let n = conn.read(&mut buf).ok().filter(|&n| n > 0)?;
        head.extend_from_slice(&buf[..n]);
    }
    String::from_utf8(head).ok()
}

/// What a request's head asks for: the file to send and whether with its body (not for `HEAD`),
/// or the status that refuses it. `shut`: a link gives nothing, and no script is a service worker's.
fn route(
    head: &str,
    root: &Path,
    port: u16,
    token: u128,
    shut: bool,
) -> Result<(PathBuf, bool), u16> {
    let mut lines = head.split("\r\n");
    let line: Vec<&str> = lines.next().unwrap_or_default().split(' ').collect();
    let &[method, target, version] = line.as_slice() else { return Err(400) };
    if !version.starts_with("HTTP/1.") || !target.starts_with('/') {
        return Err(400);
    }
    let body = match method {
        "GET" => true,
        "HEAD" => false,
        _ => return Err(405),
    };
    // A public name that resolves to loopback is another site: it gets nothing.
    let heads: Vec<(&str, &str)> =
        lines.take_while(|l| !l.is_empty()).filter_map(|l| l.split_once(':')).collect();
    let of = |name: &str| {
        let is = |(key, _): &&(&str, &str)| key.trim().eq_ignore_ascii_case(name);
        heads.iter().find(is).map(|(_, value)| value.trim())
    };
    if of("host") != Some(format!("127.0.0.1:{port}").as_str()) {
        return Err(403);
    }
    // The engine says so itself, and no page can keep it from that.
    if shut && of("service-worker").is_some() {
        return Err(403);
    }
    let url = Url::parse(&format!("http://127.0.0.1:{port}{target}")).map_err(|_| 400u16)?;
    let rest = url.path().strip_prefix(&format!("/{token:032x}/")).ok_or(404u16)?;
    resolve(root, rest, shut).map(|path| (path, body)).ok_or(404)
}

/// The file `rest` (the address's path below the token, still percent-encoded, without `..`)
/// names in `root` (as the disk resolves it): a file whose resolved path lies inside `root` and
/// holds no dot-name and no `:`. Never a folder. Nothing outside `root`'s address is looked at
/// on the disk ([`below`]); with `shut` nothing behind a link either.
fn resolve(root: &Path, rest: &str, shut: bool) -> Option<PathBuf> {
    let asked = below(&plain(root), rest)?.to_file_path().ok()?;
    if shut && !there_without_links(&asked) {
        return None;
    }
    let real = std::fs::canonicalize(asked).ok()?;
    let inside = real.strip_prefix(root).ok()?;
    let plain_name = |c: Component| match c {
        Component::Normal(name) => {
            name.to_str().is_some_and(|n| !n.starts_with('.') && !n.contains(':'))
        }
        _ => false,
    };
    let named = inside.components().next().is_some() && inside.components().all(plain_name);
    (named && real.is_file()).then_some(real)
}

/// What [`way_to`] found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    /// It is there, with no link on the way to it.
    Clear,
    /// A link, or what may not be looked at: nothing behind it was.
    Barred,
    Missing,
}

/// The way to `path`. Looked at from the root down, so a link, which could lead to a share, is seen
/// before anything behind it is. Reads the disk.
pub fn way_to(path: &Path) -> Way {
    let mut way: Vec<&Path> = path.ancestors().collect();
    way.reverse();
    for at in way {
        match std::fs::symlink_metadata(at) {
            Ok(meta) if meta.file_type().is_symlink() => return Way::Barred,
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Way::Missing,
            Err(_) => return Way::Barred,
        }
    }
    Way::Clear
}

/// Whether `path` is there with no link on the way to it ([`way_to`]). Reads the disk.
pub fn there_without_links(path: &Path) -> bool {
    way_to(path) == Way::Clear
}

/// The answer's head and, unless it is a `HEAD`, the file.
fn send(
    conn: &mut TcpStream,
    mut file: File,
    path: &Path,
    rules: &str,
    body: bool,
) -> io::Result<()> {
    let len = file.metadata()?.len();
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {}\r\nContent-Length: {len}\r\n\
         Cache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\n\
         Referrer-Policy: no-referrer\r\n{rules}Connection: close\r\n\r\n",
        content_type(path)
    );
    conn.write_all(head.as_bytes())?;
    if body {
        io::copy(&mut (&mut file).take(len), conn)?;
    }
    Ok(())
}

fn status_head(status: u16, rules: &str) -> String {
    let reason = match status {
        400 => "Bad Request",
        403 => "Forbidden",
        405 => "Method Not Allowed",
        _ => "Not Found",
    };
    format!("HTTP/1.1 {status} {reason}\r\nContent-Length: 0\r\n{rules}Connection: close\r\n\r\n")
}

/// The type a page's file goes out as. Text as UTF-8, what agents write.
// shortcut: a page in another encoding that only its `<meta charset>` names shows garbled; sniff
// the meta tag if one turns up.
fn content_type(path: &Path) -> &'static str {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
    match ext.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "json" | "map" => "application/json",
        "txt" | "md" | "csv" => "text/plain; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "wasm" => "application/wasm",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder `site` with a page, its style, a dot-file and a subfolder's page, in a folder
    /// that also holds a secret beside it.
    fn site() -> (tempfile::TempDir, PathBuf) {
        let top = tempfile::tempdir().unwrap();
        let site = top.path().join("site");
        std::fs::create_dir_all(site.join("sub")).unwrap();
        std::fs::create_dir_all(site.join("folder.html")).unwrap();
        std::fs::write(site.join("index.html"), "<h1>hi</h1>").unwrap();
        std::fs::write(site.join("style.css"), "h1{}").unwrap();
        std::fs::write(site.join(".env"), "SECRET=1").unwrap();
        std::fs::write(site.join("sub").join("b.html"), "b").unwrap();
        std::fs::write(top.path().join("secret.txt"), "secret").unwrap();
        (top, site)
    }

    /// `request` sent to the server on `port`, and all it answered.
    fn ask(port: u16, request: &str) -> String {
        let mut conn = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        conn.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        conn.write_all(request.as_bytes()).unwrap();
        let mut answer = String::new();
        let _ = conn.read_to_string(&mut answer);
        answer
    }

    /// `method` of `path` below the server's token, from `host`.
    fn request(server: &FileServer, method: &str, path: &str, host: &str) -> String {
        let Zone::File { port, token } = server.zone() else { panic!("no file zone") };
        let host = host.replace("{port}", &port.to_string());
        ask(port, &format!("{method} /{token:032x}/{path} HTTP/1.1\r\nHost: {host}\r\n\r\n"))
    }

    fn get(server: &FileServer, path: &str) -> String {
        request(server, "GET", path, "127.0.0.1:{port}")
    }

    #[test]
    fn an_html_file_comes_with_its_folder_as_the_disk_resolves_it() {
        let (top, site) = site();
        let file = html_file(&site.join("index.html"), &[top.path().join("home")]).unwrap();
        assert_eq!(file.name, "index.html");
        let real = |p: &Path| std::fs::canonicalize(p).unwrap();
        assert_eq!(real(&file.folder), real(&site));
        let url = file.url();
        assert!(url.starts_with("file:///") && url.ends_with("/site/index.html"), "{url}");
        let refused = |p: PathBuf| html_file(&p, &[]).unwrap_err();
        assert_eq!(refused(site.join("gone.html")), Refusal::NoFile);
        assert_eq!(refused(site.join("folder.html")), Refusal::NoFile);
        assert_eq!(refused(site.join("style.css")), Refusal::NotHtml);
        // Its folder is a wide one (the home folder, Downloads), or above one: the page would
        // read all of it.
        for wide in [site.clone(), site.join("sub")] {
            let folders = [top.path().join("x"), wide.clone()];
            let file = html_file(&site.join("index.html"), &folders);
            assert_eq!(file, Err(Refusal::WideFolder), "{wide:?}");
        }
    }

    /// #691: the folder's files, and nothing else: no folder, no dot-file, nothing outside it
    /// however the path is spelled, no other token, host name or method.
    #[test]
    fn the_server_gives_the_folders_files_and_nothing_else() {
        let (top, site) = site();
        let server = FileServer::start(&site).unwrap();
        let page = get(&server, "index.html");
        assert!(page.starts_with("HTTP/1.1 200 OK\r\n"), "{page}");
        assert!(page.contains("Content-Type: text/html; charset=utf-8\r\n"), "{page}");
        assert!(page.contains("Cache-Control: no-store\r\n"), "{page}");
        assert!(page.contains("Referrer-Policy: no-referrer\r\n"), "{page}");
        assert!(page.ends_with("\r\n\r\n<h1>hi</h1>"), "{page}");
        assert!(get(&server, "sub/b.html").starts_with("HTTP/1.1 200"));
        assert!(get(&server, "style.css").contains("Content-Type: text/css"));
        let refused = [
            "",
            "sub",
            "sub/",
            "folder.html",
            ".env",
            "gone.html",
            "index.html:x",
            "../secret.txt",
            "%2e%2e/secret.txt",
            "sub/%2E%2E/%2E%2E/secret.txt",
            "..%5Csecret.txt",
            "sub%5C..%5C..%5Csecret.txt",
            "%2E%2E%2Fsecret.txt",
            // What reads as an address of its own: another root, or a host (a share on Windows;
            // `.invalid` never resolves, should this ever reach the disk again).
            "/index.html",
            "//host.invalid/share/index.html",
            "file://host.invalid/share/index.html",
            "https://host.invalid/index.html",
        ];
        for path in refused {
            let answer = get(&server, path);
            assert!(answer.starts_with("HTTP/1.1 404"), "{path}: {answer}");
        }
        // Nor another scheme: not even for the folder's own page, whose address the bar would
        // show as that scheme's. A file outside it by its `file:` address neither, nor the page
        // behind a host (a drive letter after one included).
        let address = |p: PathBuf| Url::from_file_path(plain(&std::fs::canonicalize(p).unwrap()));
        let own = address(site.join("index.html")).unwrap();
        let secret = address(top.path().join("secret.txt")).unwrap();
        let hosted = format!("//host.invalid{}", own.path());
        for path in [format!("claude.ai:{}", own.path()), secret.to_string(), hosted] {
            let answer = get(&server, &path);
            assert!(answer.starts_with("HTTP/1.1 404"), "{path}: {answer}");
        }
        let Zone::File { port, token } = server.zone() else { unreachable!() };
        let wrong = format!("{:032x}", !token);
        let other = format!("GET /{wrong}/index.html HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n");
        assert!(ask(port, &other).starts_with("HTTP/1.1 404"));
        let rebound = request(&server, "GET", "index.html", "evil.example:{port}");
        assert!(rebound.starts_with("HTTP/1.1 403"), "{rebound}");
        let post = request(&server, "POST", "index.html", "127.0.0.1:{port}");
        assert!(post.starts_with("HTTP/1.1 405"), "{post}");
        let head = request(&server, "HEAD", "index.html", "127.0.0.1:{port}");
        assert!(head.starts_with("HTTP/1.1 200") && head.ends_with("\r\n\r\n"), "{head}");
        assert!(ask(port, "GET\r\n\r\n").starts_with("HTTP/1.1 400"));
    }

    /// #691: a link inside the folder that leads out of it gives nothing.
    #[cfg(unix)]
    #[test]
    fn a_link_out_of_the_folder_gives_nothing() {
        let (top, site) = site();
        std::os::unix::fs::symlink(top.path().join("secret.txt"), site.join("link.txt")).unwrap();
        std::os::unix::fs::symlink(top.path(), site.join("up")).unwrap();
        std::os::unix::fs::symlink(site.join(".env"), site.join("env.txt")).unwrap();
        let server = FileServer::start(&site).unwrap();
        for path in ["link.txt", "up/secret.txt", "env.txt"] {
            assert!(get(&server, path).starts_with("HTTP/1.1 404"), "{path}");
        }
        // One that stays in the folder is followed for the user, not for a page nobody clicked for.
        std::os::unix::fs::symlink(site.join("sub"), site.join("in")).unwrap();
        assert!(get(&server, "in/b.html").starts_with("HTTP/1.1 200"));
        let shut = FileServer::start_shut(&site).unwrap();
        assert!(get(&shut, "in/b.html").starts_with("HTTP/1.1 404"));
        assert!(get(&shut, "sub/b.html").starts_with("HTTP/1.1 200"));
        let top = std::fs::canonicalize(&site).unwrap();
        let ways = ["sub/b.html", "in/b.html", "in/no", "no/b.html"].map(|p| way_to(&top.join(p)));
        assert_eq!(ways, [Way::Clear, Way::Barred, Way::Barred, Way::Missing]);
    }

    /// #691: a junction inside the folder that leads out of it gives nothing.
    #[cfg(windows)]
    #[test]
    fn a_junction_out_of_the_folder_gives_nothing() {
        let (top, site) = site();
        for (link, to) in [("up", top.path()), ("in", &*site.join("sub"))] {
            let mut made = std::process::Command::new("cmd");
            let made = made.args(["/C", "mklink", "/J"]).arg(site.join(link)).arg(to).output();
            let made = made.unwrap();
            assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
        }
        let server = FileServer::start(&site).unwrap();
        assert!(get(&server, "up/secret.txt").starts_with("HTTP/1.1 404"));
        // One that stays in the folder is followed for the user, not for a page nobody clicked for.
        assert!(get(&server, "in/b.html").starts_with("HTTP/1.1 200"));
        let shut = FileServer::start_shut(&site).unwrap();
        assert!(get(&shut, "in/b.html").starts_with("HTTP/1.1 404"));
        assert!(get(&shut, "sub/b.html").starts_with("HTTP/1.1 200"));
        let top = plain(&std::fs::canonicalize(&site).unwrap());
        let ways = ["sub/b.html", "in/b.html", "in/no", "no/b.html"].map(|p| way_to(&top.join(p)));
        assert_eq!(ways, [Way::Clear, Way::Barred, Way::Barred, Way::Missing]);
    }

    /// WHEN the app itself asks for a page THEN every file comes with the rule that it may ask
    /// nobody else, none is a service worker's script, which could answer without that rule, and
    /// one the user opened comes without.
    #[test]
    fn a_page_nobody_clicked_for_may_ask_nobody_else() {
        let (_top, site) = site();
        let rule = "\r\nContent-Security-Policy: default-src 'self' ";
        let shut = FileServer::start_shut(&site).unwrap();
        for file in ["index.html", "sub/b.html", "style.css"] {
            let got = get(&shut, file);
            let (head, _) = got.split_once("\r\n\r\n").unwrap();
            assert!(head.contains(rule) && head.ends_with("Connection: close"), "{got}");
        }
        let worker = "127.0.0.1:{port}\r\nService-Worker: script";
        let open = FileServer::start(&site).unwrap();
        assert!(request(&open, "GET", "style.css", worker).starts_with("HTTP/1.1 200"));
        let odd = [
            get(&shut, "gone.html"),
            request(&shut, "POST", "index.html", "127.0.0.1:{port}"),
            request(&shut, "GET", "index.html", "example.com"),
            request(&shut, "GET", "style.css", worker),
        ];
        for (got, status) in odd.iter().zip([404, 405, 403, 403]) {
            assert!(got.starts_with(&format!("HTTP/1.1 {status}")) && got.contains(rule), "{got}");
        }
        assert!(!SHUT.contains("http") && !SHUT.contains('*'));
        assert!(SHUT.contains("; worker-src 'none'; "));
        assert!(["modals", "popups", "forms", "downloads"].iter().all(|no| !SHUT.contains(no)));
        assert!(!get(&open, "index.html").contains(rule));
    }

    #[test]
    fn a_pages_address_and_its_file_map_both_ways() {
        let (_top, site) = site();
        let server = FileServer::start(&site).unwrap();
        let base = server.zone().file_base().unwrap();
        assert_eq!(server.url_of("a b#.html"), format!("{base}a%20b%23.html"));
        let file = server.file_of(&format!("{base}sub/b.html?x=1#y")).unwrap();
        assert!(file.starts_with("file:///") && file.ends_with("/site/sub/b.html?x=1#y"), "{file}");
        assert_eq!(server.file_of("http://localhost:5173/"), None);
        // What reads as an address of its own is no file of the folder: the bar would show it.
        let fakes = [
            "/x",
            "//host/share/x.html",
            "claude.ai:/C:/site/a.html",
            "https://claude.ai/x",
            "file:///x.html",
        ];
        for fake in fakes {
            assert_eq!(server.file_of(&format!("{base}{fake}")), None, "{fake}");
        }
        assert_eq!(server.folder(), site.as_path());
    }

    #[test]
    fn the_server_stops_when_dropped() {
        let (_top, site) = site();
        let server = FileServer::start(&site).unwrap();
        let Zone::File { port, .. } = server.zone() else { unreachable!() };
        drop(server);
        let at = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        let closed = (0..50).any(|_| {
            thread::sleep(Duration::from_millis(20));
            TcpStream::connect_timeout(&at, Duration::from_millis(200)).is_err()
        });
        assert!(closed, "still listening on {port}");
    }
}
