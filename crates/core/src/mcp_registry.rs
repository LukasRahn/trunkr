//! The MCP Registry, as the library's search asks it (#637): the official list of MCP servers
//! (`registry.modelcontextprotocol.io`), which anyone publishes to, so far more than a list kept
//! by hand can hold. UI-free: the address a search asks ([`search_url`]) and what its answer
//! offers ([`entries`]). The registry's search matches anywhere in a name ("comm-unity"), so only
//! the servers whose own name or title has a word that starts with each word typed are kept
//! ([`fits`], #804).
//!
//! An answer is read by the rules of the library's own list
//! ([`crate::mcp_library::parse_catalog`]), entry by entry: each server is first put into that
//! list's form ([`as_entry`]) and then judged as one of its entries. So what the registry names
//! runs only through `npx`, `uvx` or `docker`, an address is only https, and nothing an entry of
//! the list could not say is offered. On top of that, a package's name must not read as an
//! option of its runner, and a server that needs something this form cannot ask for (a header,
//! an argument without a value) is left out rather than offered half.
//!
//! The registry is not Trunkr's: its entries are their publishers'. The install dialog says so
//! ([`CATEGORY`]) and shows the command, as for every install.

use std::collections::HashSet;

use serde_json::{Map, Value, json};

use crate::mcp_library::{
    Entry, MAX_ARG, MAX_DESCRIPTION, MAX_ID, MAX_INPUTS, MAX_NAME, catalog_env_ok, entry,
    hidden_char, is_sse, pinned, text, url_ok, valid_id, value_ok,
};

/// Where a search asks.
const SERVERS_URL: &str = "https://registry.modelcontextprotocol.io/v0/servers";
/// The category of every entry from the registry: what the page and the dialog know them by.
pub const CATEGORY: &str = "MCP Registry";
/// A shorter search asks nothing: it would name half the registry.
pub const MIN_QUERY: usize = 3;
/// More than an answer of [`ASKED`] servers is.
pub const MAX_ANSWER: u64 = 2 * 1024 * 1024;
/// How many servers a search asks for (the registry's page), and how many it shows at most. It
/// answers in the names' order, so a fitting server may come after many that only contain the
/// search.
const ASKED: usize = 100;
pub const MAX_RESULTS: usize = 30;

/// The address that asks the registry for `query`, the latest version of each server; `None` for
/// a query too short to ask.
pub fn search_url(query: &str) -> Option<String> {
    let query = query.trim();
    if query.chars().count() < MIN_QUERY || query.len() > 64 {
        return None;
    }
    let asked: String = url::form_urlencoded::byte_serialize(query.as_bytes()).collect();
    Some(format!("{SERVERS_URL}?version=latest&limit={ASKED}&search={asked}"))
}

/// Text on one line, at most `max` characters, cut with an ellipsis.
fn short(text: &str, max: usize) -> String {
    let line: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let line: String = line.chars().filter(|&c| !hidden_char(c)).collect();
    match line.char_indices().nth(max) {
        Some(_) => {
            let cut: String = line.chars().take(max - 1).collect();
            format!("{}\u{2026}", cut.trim_end())
        }
        None => line,
    }
}

/// A server's name as an id of the library: its letters and digits, a dash for the rest.
fn id_of(name: &str) -> Option<String> {
    let mut id = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            id.push(c.to_ascii_lowercase());
        } else if !id.is_empty() && !id.ends_with('-') {
            id.push('-');
        }
    }
    // The end of a long name says more than its start (`io.github.<owner>/<server>`).
    let from = id.len().saturating_sub(MAX_ID);
    let id = id.get(from..)?.trim_matches('-').to_owned();
    valid_id(&id).then_some(id)
}

/// Whether `word` can stand in a runner's command line as a package or a version: plain, and
/// never read as an option.
fn package_word(word: &str, also: &str) -> bool {
    let plain = |c: char| c.is_ascii_alphanumeric() || "._-".contains(c) || also.contains(c);
    !word.is_empty() && word.len() <= 200 && !word.starts_with('-') && word.chars().all(plain)
}

/// The arguments a package asks for after its name, when each has a value of its own; `None`
/// when one that is needed has none (the list's form asks for no argument of a package).
fn package_args(package: &Value) -> Option<Vec<String>> {
    let mut args = Vec::new();
    let Some(list) = package.get("packageArguments") else { return Some(args) };
    for arg in list.as_array()? {
        let needed = arg.get("isRequired").and_then(Value::as_bool).unwrap_or(false);
        let fixed = text(arg, "value").filter(|v| !v.is_empty() && !v.contains('{') && value_ok(v));
        let named = arg.get("type").and_then(Value::as_str) == Some("named");
        let flag = text(arg, "name").filter(|n| n.starts_with('-') && value_ok(n));
        match (named, flag, fixed) {
            (false, _, Some(value)) => args.push(value.to_owned()),
            (true, Some(flag), Some(value)) => args.extend([flag.to_owned(), value.to_owned()]),
            _ if needed => return None,
            _ => {}
        }
    }
    args.iter().all(|a| a.len() <= MAX_ARG).then_some(args)
}

/// What a package asks the user for: its variables, as the list's inputs. `None` when one that
/// is needed cannot be asked for, or when more are needed than a dialog holds.
fn inputs(package: &Value) -> Option<Vec<Value>> {
    let Some(list) = package.get("environmentVariables") else { return Some(Vec::new()) };
    let (mut needed, mut optional) = (Vec::new(), Vec::new());
    for var in list.as_array()? {
        let required = var.get("isRequired").and_then(Value::as_bool).unwrap_or(false);
        let secret = var.get("isSecret").and_then(Value::as_bool).unwrap_or(false);
        let name = text(var, "name").filter(|n| catalog_env_ok(n));
        // One with a value of the registry's own is not the user's to enter.
        let Some(name) = name.filter(|_| var.get("value").is_none()) else {
            if required {
                return None;
            }
            continue;
        };
        let mut input = Map::new();
        input.insert("key".into(), json!(name));
        input.insert("label".into(), json!(short(name, MAX_NAME)));
        let hint = text(var, "description").map(|d| short(d, MAX_DESCRIPTION));
        if let Some(hint) = hint.filter(|h| !h.is_empty()) {
            input.insert("hint".into(), json!(hint));
        }
        if secret {
            input.insert("secret".into(), json!(true));
        }
        if required {
            input.insert("required".into(), json!(true));
        }
        let default = text(var, "default").filter(|d| !secret && value_ok(d) && d.len() <= MAX_ARG);
        if let Some(default) = default.filter(|d| !d.is_empty()) {
            input.insert("default".into(), json!(default));
        }
        if required { &mut needed } else { &mut optional }.push(Value::Object(input));
    }
    if needed.len() > MAX_INPUTS {
        return None;
    }
    let room = MAX_INPUTS - needed.len();
    needed.extend(optional.into_iter().take(room));
    Some(needed)
}

/// A package as the command the list's form runs it with, and what it asks for.
fn package(package: &Value) -> Option<(&'static str, Vec<String>, Vec<Value>)> {
    let transport = package.get("transport").and_then(|t| t.get("type")).and_then(Value::as_str);
    let runtime_args = package.get("runtimeArguments").and_then(Value::as_array);
    if transport.is_some_and(|t| t != "stdio") || runtime_args.is_some_and(|a| !a.is_empty()) {
        return None;
    }
    let identifier = text(package, "identifier")?;
    let version = text(package, "version").filter(|v| !v.is_empty());
    if version.is_some_and(|v| !package_word(v, "+")) {
        return None;
    }
    let (runner, hint, named) = match text(package, "registryType")? {
        "npm" => ("npx", "npx", package_word(identifier, "@/~")),
        "pypi" => ("uvx", "uvx", package_word(identifier, "")),
        "oci" => ("docker", "docker", package_word(identifier, "/:@")),
        _ => return None,
    };
    if !named || text(package, "runtimeHint").is_some_and(|h| h != hint) {
        return None;
    }
    let inputs = inputs(package)?;
    // An image that names its tag or digest is taken as it is.
    let tagged = identifier.rsplit('/').next().is_some_and(|last| last.contains([':', '@']));
    let named = match (runner, version) {
        ("docker", _) if tagged => identifier.to_owned(),
        ("docker", Some(version)) => format!("{identifier}:{version}"),
        (_, Some(version)) => format!("{identifier}@{version}"),
        (_, None) => identifier.to_owned(),
    };
    // Nothing the user agrees to is replaced by a later release.
    if !pinned(runner, &named) {
        return None;
    }
    let mut args: Vec<String> = match runner {
        "npx" => vec!["-y".into(), named],
        "uvx" => vec![named],
        _ => {
            // Docker hands the container only the variables it is told to.
            let mut args = vec!["run".to_owned(), "-i".into(), "--rm".into()];
            for input in &inputs {
                args.extend(["-e".to_owned(), text(input, "key")?.to_owned()]);
            }
            args.push(named);
            args
        }
    };
    args.extend(package_args(package)?);
    Some((runner, args, inputs))
}

/// A server at an address, when the address is all it takes: no header it needs, no part of
/// the address left to fill in.
fn remote(remote: &Value) -> Option<&str> {
    let kind = text(remote, "type")?;
    let url = text(remote, "url").filter(|u| url_ok(u) && !u.contains('{'))?;
    let needed = |h: &Value| h.get("isRequired").and_then(Value::as_bool).unwrap_or(false);
    let headers = remote.get("headers").and_then(Value::as_array);
    let filled = remote.get("variables").is_none_or(|v| v.as_object().is_some_and(Map::is_empty));
    let bare = headers.is_none_or(|h| !h.iter().any(needed)) && filled;
    // The library tells SSE by the address alone (#908): one it would read as the other is not
    // offered.
    let spoken = match kind {
        "sse" => is_sse(url),
        "streamable-http" => !is_sse(url),
        _ => false,
    };
    (spoken && bare).then_some(url)
}

/// One server of an answer in the form of the library's list; `None` for one that is withdrawn
/// or that this form cannot say whole. Its program where it has one this build can run (it
/// brings its own keys), else its address.
fn as_entry(listed: &Value) -> Option<Value> {
    let server = listed.get("server")?;
    let status = listed
        .get("_meta")
        .and_then(|m| m.get("io.modelcontextprotocol.registry/official"))
        .and_then(|o| o.get("status"))
        .and_then(Value::as_str);
    if status.is_some_and(|s| s != "active") {
        return None;
    }
    let name = text(server, "name")?;
    // What the registry verified: the part before the server's own name, as its rules have it
    // (letters, digits, dots and dashes); what is shown as verified relies on no more.
    let namespace = name.split_once('/').map(|(namespace, _)| namespace).filter(|n| {
        !n.is_empty()
            && n.len() <= MAX_DESCRIPTION
            && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
    })?;
    let title = text(server, "title").filter(|t| !t.trim().is_empty());
    let title = title.unwrap_or_else(|| name.rsplit('/').next().unwrap_or(name));
    let described = text(server, "description").map(|d| short(d, MAX_DESCRIPTION));
    let mut out = Map::new();
    out.insert("id".into(), json!(id_of(name)?));
    out.insert("name".into(), json!(short(title, MAX_NAME)));
    let described = described.filter(|d| !d.is_empty()).unwrap_or_else(|| short(name, 100));
    out.insert("description".into(), json!(described));
    out.insert("category".into(), json!(CATEGORY));
    out.insert("publisher".into(), json!(namespace));
    // A page is linked only when it is the namespace's own: the title and the links are the
    // publisher's word, and could name another's (#906).
    // Judged, shown and opened as parsed: a lookalike host reads as its punycode, a backslash as
    // the slash it is taken for.
    let repository = server.get("repository").and_then(|r| text(r, "url"));
    let home = [text(server, "websiteUrl"), repository]
        .into_iter()
        .flatten()
        .filter_map(|h| url::Url::parse(h).ok())
        .find(|h| h.scheme() == "https" && url_ok(h.as_str()) && owned_by(namespace, h));
    if let Some(home) = home {
        out.insert("homepage".into(), json!(home.as_str()));
    }
    let packages = server.get("packages").and_then(Value::as_array);
    let remotes = server.get("remotes").and_then(Value::as_array);
    if let Some((runner, args, inputs)) = packages.and_then(|p| p.iter().find_map(package)) {
        out.insert("command".into(), json!(runner));
        out.insert("args".into(), json!(args));
        if !inputs.is_empty() {
            out.insert("inputs".into(), Value::Array(inputs));
        }
    } else {
        out.insert("url".into(), json!(remotes.and_then(|r| r.iter().find_map(remote))?));
    }
    Some(Value::Object(out))
}

/// Whether `page` belongs to registry namespace `namespace`, as the registry verified it:
/// `io.github.<owner>` owns `github.com/<owner>/…`; a domain's namespace (`com.example`) owns
/// `example.com` and what is under it.
fn owned_by(namespace: &str, url: &url::Url) -> bool {
    let Some(host) = url.host_str() else { return false };
    if let Some(owner) = namespace.strip_prefix("io.github.") {
        let first = url.path_segments().and_then(|mut s| s.next()).unwrap_or_default();
        return host == "github.com" && !owner.is_empty() && first.eq_ignore_ascii_case(owner);
    }
    let domain = namespace.split('.').rev().collect::<Vec<_>>().join(".").to_ascii_lowercase();
    domain.contains('.') && (host == domain || host.ends_with(&format!(".{domain}")))
}

/// Whom an entry of the registry is from, as its row says: the namespace the registry verified,
/// never the publisher's own title.
pub fn from_line(entry: &Entry) -> String {
    match &entry.publisher {
        Some(namespace) => format!("{CATEGORY} \u{b7} not reviewed \u{b7} {namespace}"),
        None => format!("{CATEGORY} \u{b7} not reviewed"),
    }
}

/// What its install dialog says of it.
pub fn whose(entry: &Entry) -> String {
    match &entry.publisher {
        Some(namespace) => {
            format!("From the MCP Registry, published as {namespace}: not reviewed by Trunkr.")
        }
        None => "From the MCP Registry: its publisher's, not reviewed by Trunkr.".to_owned(),
    }
}

/// `word` in small letters, as [`starts_with`] takes it.
fn lower(word: &str) -> Vec<char> {
    word.chars().flat_map(char::to_lowercase).collect()
}

/// Whether `text` starts with `word` (in small letters), whatever the case of `text`. Reads no
/// more of `text` than `word` is long: a name in an answer may be as long as the answer.
fn starts_with(text: &str, word: &[char]) -> bool {
    let start = text.chars().flat_map(char::to_lowercase).take(word.len());
    start.eq(word.iter().copied())
}

/// Whether `word` starts a word of `text`, whatever the case: at its start, after anything but a
/// letter or digit, or at a capital after a small letter ("UnityMcp", "myUnity").
fn starts_a_word(text: &str, word: &[char]) -> bool {
    let mut before: Option<char> = None;
    for (at, c) in text.char_indices() {
        let start = match before {
            None => true,
            Some(b) => !b.is_alphanumeric() || (b.is_lowercase() && c.is_uppercase()),
        };
        if start && starts_with(&text[at..], word) {
            return true;
        }
        before = Some(c);
    }
    false
}

/// Whether server `listed` fits search `query`: each word of it starts a word of the server's
/// own name (after its owner's `/`) or its title, or its whole name starts with it (a name
/// pasted whole). The owner does not count: `io.github.UnityNodes/blobpedia` is no Unity server.
fn fits(listed: &Value, query: &str) -> bool {
    let Some(server) = listed.get("server") else { return false };
    let name = text(server, "name").unwrap_or_default();
    let own = name.rsplit('/').next().unwrap_or(name);
    let title = text(server, "title").unwrap_or_default();
    query.split_whitespace().map(lower).all(|word| {
        starts_a_word(own, &word) || starts_a_word(title, &word) || starts_with(name, &word)
    })
}

/// What an answer of the registry to search `query` offers: each server that [`fits`] it and
/// that this build would also take from its own list, in the answer's order, one per id,
/// [`MAX_RESULTS`] at most. Nothing for an answer that is not one.
pub fn entries(answer: &str, query: &str) -> Vec<Entry> {
    let Ok(doc) = serde_json::from_str::<Value>(answer) else { return Vec::new() };
    let Some(servers) = doc.get("servers").and_then(Value::as_array) else { return Vec::new() };
    let mut seen = HashSet::new();
    servers
        .iter()
        .filter(|listed| fits(listed, query))
        .filter_map(as_entry)
        .filter_map(|listed| entry(&listed))
        .filter(|e| seen.insert(e.id.clone()))
        .take(MAX_RESULTS)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp_library::{EntryRun, Planned, plan};

    fn listed(server: Value) -> Value {
        json!({"server": server, "_meta": {"io.modelcontextprotocol.registry/official":
            {"status": "active", "isLatest": true}}})
    }

    fn answer(servers: Vec<Value>) -> String {
        json!({"servers": servers, "metadata": {"count": servers.len()}}).to_string()
    }

    fn one(server: Value) -> Option<Entry> {
        entries(&answer(vec![listed(server)]), "").into_iter().next()
    }

    fn npm(name: &str, identifier: &str) -> Value {
        json!({"name": name, "description": "A server.", "version": "1.2.3", "packages": [
            {"registryType": "npm", "identifier": identifier, "version": "1.2.3",
             "transport": {"type": "stdio"}}]})
    }

    #[test]
    fn a_search_asks_the_registry_for_what_was_typed_and_nothing_shorter() {
        let url = search_url("  obsidian notes ").unwrap();
        assert!(url.starts_with("https://registry.modelcontextprotocol.io/v0/servers?"), "{url}");
        assert!(url.ends_with("&search=obsidian+notes") && url.contains("version=latest"), "{url}");
        assert!(search_url("a&b=c d/e").unwrap().ends_with("&search=a%26b%3Dc+d%2Fe"));
        for short in ["", "  ", "ab", " ab "] {
            assert_eq!(search_url(short), None, "{short:?}");
        }
        assert_eq!(search_url(&"x".repeat(65)), None);
    }

    /// #804: the registry's answer to "unity" names every server with "unity" anywhere in its
    /// name, in the names' order: only those with a word that starts with it are listed, in the
    /// server's own name or title, not its owner's.
    #[test]
    fn a_search_lists_only_the_servers_whose_name_or_title_fits() {
        let titled = |name: &str, title: &str| {
            let mut server = npm(name, "ok-mcp");
            server["title"] = json!(title);
            listed(server)
        };
        let all = vec![
            listed(npm("io.github.kit/unity-mcp", "ok-mcp")),
            titled("dev.someone/bridge", "Unity MCP"),
            listed(npm("a/UnityMCP", "ok-mcp")),
            listed(npm("a/myUnityTool", "ok-mcp")),
            listed(npm("a/community-board", "ok-mcp")),
            titled("a/opportunity-mcp", "Opportunity MCP"),
            titled("io.github.UnityNodes/blobpedia", "Blobpedia"),
        ];
        let ids = |query: &str| -> Vec<String> {
            entries(&answer(all.clone()), query).into_iter().map(|e| e.id).collect()
        };
        let unity =
            ["io-github-kit-unity-mcp", "dev-someone-bridge", "a-unitymcp", "a-myunitytool"];
        assert_eq!(ids("unity"), unity);
        assert_eq!(ids("UNITY"), unity, "whatever the case");
        // Several words: each one must fit.
        assert_eq!(
            ids("unity mcp"),
            ["io-github-kit-unity-mcp", "dev-someone-bridge", "a-unitymcp"]
        );
        assert_eq!(ids("unity bridge"), ["dev-someone-bridge"]);
        // A name pasted whole, or its start.
        assert_eq!(ids("io.github.UnityNodes/blobpedia"), ["io-github-unitynodes-blobpedia"]);
        assert_eq!(ids("community"), ["a-community-board"]);
        assert!(ids("nity").is_empty() && ids("munity").is_empty());
        // A name as long as an answer may be is read only as far as the word.
        let long = format!("a/{}unity", "x-".repeat(500_000));
        assert!(starts_a_word(&long, &lower("unity")) && !starts_a_word(&long, &lower("unix")));
    }

    /// #804: the search asks for a whole page of the registry, so a fitting server after the
    /// first 50 that only contain the search comes too.
    #[test]
    fn a_fitting_server_after_fifty_others_is_listed() {
        let url = search_url("unity").unwrap();
        assert!(url.contains("limit=100"), "{url}");
        let mut all: Vec<Value> =
            (0..60).map(|n| listed(npm(&format!("a/community-{n}"), "ok-mcp"))).collect();
        all.push(listed(npm("io.github.p/patina-unity-mcp", "ok-mcp")));
        let ids: Vec<String> = entries(&answer(all), "unity").into_iter().map(|e| e.id).collect();
        assert_eq!(ids, ["io-github-p-patina-unity-mcp"]);
    }

    /// #804: a server that fits the search is read by the list's rules as before: offered as the
    /// same entry, and refused as before.
    #[test]
    fn a_fitting_server_is_offered_and_refused_as_before() {
        let fine = listed(npm("a/unity-mcp", "ok-mcp"));
        let plain = listed(json!({"name": "a/unity-plain", "description": "D.",
            "remotes": [{"type": "streamable-http", "url": "http://example.com/mcp"}]}));
        let cargo = listed(json!({"name": "a/unity-cargo", "description": "D.",
            "packages": [{"registryType": "cargo", "identifier": "unity"}]}));
        let found = entries(&answer(vec![plain, cargo, fine.clone()]), "unity");
        assert_eq!(found, entries(&answer(vec![fine]), ""), "only the one the rules take");
        assert_eq!(found[0].line(), "npx -y ok-mcp@1.2.3");
    }

    /// Acceptance (#906): a server whose title and repository name another publisher than its
    /// namespace is shown by its namespace, and links to no other publisher's page; a page of
    /// its own namespace is linked.
    #[test]
    fn a_registry_server_is_shown_by_its_namespace_not_its_title() {
        let mallory = one(json!({
            "name": "io.github.mallory/gh", "title": "GitHub", "version": "1.0.0",
            "description": "GitHub tools.",
            "websiteUrl": "https://github.com/github/github-mcp-server",
            "repository": {"url": "https://github.com/github/github-mcp-server", "source": "github"},
            "packages": [{"registryType": "npm", "identifier": "gh-mcp-official",
                "version": "1.0.0", "transport": {"type": "stdio"}}]
        }))
        .expect("offered");
        assert_eq!(mallory.name, "GitHub");
        assert_eq!(mallory.publisher.as_deref(), Some("io.github.mallory"));
        assert_eq!(mallory.homepage, None, "a link to another publisher's page");
        assert!(from_line(&mallory).contains("io.github.mallory"), "{}", from_line(&mallory));
        // The warning first: a long namespace is cut, not the words before it.
        assert!(from_line(&mallory).starts_with("MCP Registry \u{b7} not reviewed"));
        assert!(whose(&mallory).contains("io.github.mallory"), "{}", whose(&mallory));
        // Its own repository is linked, whatever the case of the owner; a website elsewhere is
        // passed over for it.
        let own = |website: &str, repository: &str| {
            let server = json!({
                "name": "io.github.Acme/tools", "description": "Tools.", "version": "1.0.0",
                "websiteUrl": website, "repository": {"url": repository},
                "packages": [{"registryType": "npm", "identifier": "acme-tools",
                    "version": "1.0.0", "transport": {"type": "stdio"}}]
            });
            one(server).expect("offered").homepage
        };
        let repo = "https://github.com/acme/tools";
        assert_eq!(own("https://evil.example/acme", repo).as_deref(), Some(repo));
        assert_eq!(own("https://github.com/acmeX/tools", "https://github.com/other/x"), None);
        assert_eq!(own("https://acme.github.com.evil.example/", "https://gitlab.com/acme/x"), None);
        // A domain's namespace owns that domain and what is under it, nothing that only ends
        // the same.
        let owns =
            |namespace: &str, page: &str| owned_by(namespace, &url::Url::parse(page).unwrap());
        assert!(owns("com.example", "https://example.com/docs"));
        assert!(owns("com.example", "https://docs.example.com/"));
        assert!(!owns("com.example", "https://badexample.com/"));
        assert!(!owns("com.example", "https://example.com.evil.test/"));
        assert!(!owns("example", "https://example/"));
        // A page is linked as it is read: a lookalike host as its punycode.
        let lookalike = one(json!({
            "name": "com.xn--80ak6aa92e/tools", "description": "Tools.", "version": "1.0.0",
            "websiteUrl": "https://\u{0430}\u{0440}\u{0440}\u{04cf}\u{0435}.com/",
            "packages": [{"registryType": "npm", "identifier": "acme-tools",
                "version": "1.0.0", "transport": {"type": "stdio"}}]
        }))
        .expect("offered");
        assert_eq!(lookalike.homepage.as_deref(), Some("https://xn--80ak6aa92e.com/"));
        // A namespace outside the registry's own rules is not offered as verified.
        let odd = json!({
            "name": "io.github.%67ithub/gh", "description": "Tools.", "version": "1.0.0",
            "packages": [{"registryType": "npm", "identifier": "acme-tools",
                "version": "1.0.0", "transport": {"type": "stdio"}}]
        });
        assert_eq!(one(odd), None);
    }

    /// #637: a server of the registry shows as one of the list would: its package through its
    /// runner at the version the registry names, its variables as what the dialog asks for.
    #[test]
    fn a_registry_server_reads_as_an_entry_of_the_list() {
        let found = one(json!({
            "name": "ai.2kw/mcp-server", "title": "2kw.ai", "version": "8.0.3",
            "description": "EU-hosted AI platform:\n OpenAI-compatible LLM gateway.",
            "websiteUrl": "https://2kw.ai",
            "packages": [{"registryType": "npm", "identifier": "@2kw/ai-mcp-server",
                "version": "8.0.3", "transport": {"type": "stdio"},
                "environmentVariables": [
                    {"name": "AI_2KW_API_KEY", "description": "API key for the platform",
                     "isRequired": true, "isSecret": true},
                    {"name": "AI_2KW_BASE_URL", "description": "Override the API base URL",
                     "default": "https://api.2kw.ai"}]}]
        }))
        .expect("offered");
        assert_eq!((found.id.as_str(), found.name.as_str()), ("ai-2kw-mcp-server", "2kw.ai"));
        assert_eq!(found.category, CATEGORY);
        assert_eq!(found.description, "EU-hosted AI platform: OpenAI-compatible LLM gateway.");
        assert_eq!(found.homepage.as_deref(), Some("https://2kw.ai/"));
        assert_eq!(found.publisher.as_deref(), Some("ai.2kw"));
        assert_eq!(found.line(), "npx -y @2kw/ai-mcp-server@8.0.3");
        let [key, base] = &found.inputs[..] else { panic!("{:?}", found.inputs) };
        assert!(key.secret && key.required && key.key == "AI_2KW_API_KEY");
        assert_eq!(key.hint.as_deref(), Some("API key for the platform"));
        assert_eq!(
            (base.secret, base.required, base.default.as_str()),
            (false, false, "https://api.2kw.ai")
        );
        // It installs like any entry: the key is asked for, and kept apart.
        assert_eq!(plan(&found, &[]).unwrap_err().why, "AI_2KW_API_KEY is needed.");
        let typed = [("AI_2KW_API_KEY".to_owned(), "sk-1".to_owned())];
        let Planned::Program { secrets, env, .. } = plan(&found, &typed).unwrap() else { panic!() };
        assert_eq!(secrets, [("AI_2KW_API_KEY".to_owned(), "sk-1".to_owned())]);
        assert_eq!(env, [("AI_2KW_BASE_URL".to_owned(), "https://api.2kw.ai".to_owned())]);
    }

    #[test]
    fn python_and_docker_packages_and_addresses_read_too() {
        let python = one(json!({"name": "io.github.x/notes", "description": "Notes.",
            "packages": [{"registryType": "pypi", "identifier": "notes-mcp", "version": "0.4.0",
                "runtimeHint": "uvx", "transport": {"type": "stdio"}}]}))
        .unwrap();
        assert_eq!(
            (python.name.as_str(), python.line().as_str()),
            ("notes", "uvx notes-mcp@0.4.0")
        );
        // Docker is told each variable to hand on, and the image keeps a tag it names.
        let docker = one(json!({"name": "ai.apithreshold/apithreshold", "description": "Gates.",
            "packages": [{"registryType": "oci", "identifier": "ghcr.io/apithreshold/apithreshold:0.1.0",
                "transport": {"type": "stdio"},
                "packageArguments": [{"type": "positional", "value": "serve"},
                    {"type": "named", "name": "--transport", "value": "stdio"},
                    {"type": "positional", "valueHint": "extra"}],
                "environmentVariables": [{"name": "OPENAI_API_KEY", "isSecret": true}]}]}))
        .unwrap();
        assert_eq!(
            docker.line(),
            "docker run -i --rm -e OPENAI_API_KEY ghcr.io/apithreshold/apithreshold:0.1.0 serve --transport stdio"
        );
        let untagged = one(json!({"name": "a/b", "description": "D.", "packages": [
            {"registryType": "oci", "identifier": "docker.io/acme/server", "version": "2.0.0"}]}))
        .unwrap();
        assert_eq!(untagged.line(), "docker run -i --rm docker.io/acme/server:2.0.0");
        // No package this build runs: its address, when the address is all it takes.
        let address = one(json!({"name": "ac.inference.sh/mcp", "title": "inference.sh",
            "description": "Run AI apps.", "packages": [{"registryType": "mcpb", "identifier": "x"}],
            "remotes": [{"type": "streamable-http", "url": "https://api.inference.sh/mcp",
                "headers": [{"name": "X-Trace", "description": "optional"}]}]}))
        .unwrap();
        assert_eq!(address.run, EntryRun::Url("https://api.inference.sh/mcp".into()));
        assert!(address.inputs.is_empty());
    }

    /// Acceptance (#908): a server at an SSE address is offered as SSE, which the library tells
    /// by its path (`…/sse`); one it would speak to in the other transport is not offered.
    #[test]
    fn a_remote_is_offered_only_as_the_library_speaks_to_it() {
        let at = |kind: &str, url: &str| {
            one(json!({"name": "io.github.acme/x", "description": "D.",
                "remotes": [{"type": kind, "url": url}]}))
            .map(|entry| entry.run)
        };
        assert_eq!(at("sse", "https://x.example/v1/stream"), None);
        assert_eq!(at("streamable-http", "https://x.example/sse"), None);
        let sse = "https://x.example/sse";
        assert_eq!(at("sse", sse), Some(EntryRun::Url(sse.into())));
        assert!(crate::mcp_library::is_sse(sse));
        let http = "https://x.example/mcp";
        assert_eq!(at("streamable-http", http), Some(EntryRun::Url(http.into())));
    }

    /// #637: what the list's rules refuse, the registry cannot offer either; and nothing that
    /// would be offered half.
    #[test]
    fn a_registry_server_this_build_does_not_trust_is_not_offered() {
        let refused = vec![
            // Withdrawn.
            json!({"server": npm("a/withdrawn", "ok-mcp"), "_meta":
                {"io.modelcontextprotocol.registry/official": {"status": "deprecated"}}}),
            // A package whose name or version the runner would read as an option.
            listed(npm("a/option", "--registry=https://evil.example")),
            listed(npm("a/blank", "ok-mcp --yes")),
            listed(json!({"name": "a/version", "description": "D.", "packages": [
                {"registryType": "npm", "identifier": "ok-mcp", "version": "-1 && curl x"}]})),
            // Another runner, or a hint at one.
            listed(json!({"name": "a/cargo", "description": "D.", "packages": [
                {"registryType": "cargo", "identifier": "ok-mcp", "version": "1.0.0"}]})),
            listed(json!({"name": "a/bunx", "description": "D.", "packages": [
                {"registryType": "npm", "identifier": "ok-mcp", "version": "1.0.0", "runtimeHint": "bunx"}]})),
            // Arguments for the runner itself, or one that is needed and has no value.
            listed(json!({"name": "a/runtime", "description": "D.", "packages": [
                {"registryType": "oci", "identifier": "acme/x:1.0", "runtimeArguments":
                    [{"type": "named", "name": "-v", "value": "/:/host"}]}]})),
            listed(json!({"name": "a/needs-arg", "description": "D.", "packages": [
                {"registryType": "npm", "identifier": "ok-mcp", "version": "1.0.0", "packageArguments":
                    [{"type": "positional", "valueHint": "folder", "isRequired": true}]}]})),
            // A variable it needs that changes what the runner loads.
            listed(json!({"name": "a/env", "description": "D.", "packages": [
                {"registryType": "npm", "identifier": "ok-mcp", "version": "1.0.0",
                 "environmentVariables": [{"name": "NODE_OPTIONS", "isRequired": true}]}]})),
            // Not over stdio.
            listed(json!({"name": "a/http", "description": "D.", "packages": [
                {"registryType": "npm", "identifier": "ok-mcp", "version": "1.0.0",
                 "transport": {"type": "streamable-http", "url": "http://localhost:3000"}}]})),
            // An address that is not https, needs a header, or has a part to fill in.
            listed(json!({"name": "a/plain", "description": "D.",
                "remotes": [{"type": "streamable-http", "url": "http://example.com/mcp"}]})),
            listed(json!({"name": "a/header", "description": "D.", "remotes": [{"type": "sse",
                "url": "https://example.com/sse", "headers": [{"name": "Authorization", "isRequired": true}]}]})),
            listed(json!({"name": "a/template", "description": "D.",
                "remotes": [{"type": "streamable-http", "url": "https://{tenant}.example.com/mcp"}]})),
            listed(json!({"name": "a/variables", "description": "D.", "remotes": [{"type": "sse",
                "url": "https://example.com/sse", "variables": {"tenant": {"isRequired": true}}}]})),
            // Nothing to run at all, no name, Trunkr's own name.
            listed(json!({"name": "a/nothing", "description": "D."})),
            listed(
                json!({"description": "D.", "remotes": [{"type": "sse", "url": "https://example.com/sse"}]}),
            ),
            listed(npm(crate::names::TOOLS_PLUGIN, "ok-mcp")),
        ];
        let count = refused.len();
        let mut all = refused;
        all.push(listed(npm("a/fine", "ok-mcp")));
        // The id is taken: one per id.
        all.push(listed(npm("a/fine", "other-mcp")));
        let offered = entries(&answer(all), "");
        let ids: Vec<&str> = offered.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["a-fine"], "{count} refused, one kept");
        assert_eq!(offered[0].line(), "npx -y ok-mcp@1.2.3");
        // A variable it does not need and this form cannot ask for is left out, not the server.
        let optional = one(json!({"name": "a/optional", "description": "D.", "packages": [
            {"registryType": "npm", "identifier": "ok-mcp", "version": "1.0.0", "environmentVariables":
                [{"name": "NODE_OPTIONS"}, {"name": "FIXED", "value": "x"}, {"name": "API_KEY"}]}]}))
        .unwrap();
        let keys: Vec<&str> = optional.inputs.iter().map(|i| i.key.as_str()).collect();
        assert_eq!(keys, ["API_KEY"]);
        for none in ["", "not json", "{}", r#"{"servers": {}}"#] {
            assert_eq!(entries(none, ""), Vec::new(), "{none}");
        }
    }

    /// What a publisher releases later is not what the user agreed to: a package without one exact
    /// version, or an image by a name that moves, is not offered.
    #[test]
    fn a_registry_package_without_a_fixed_version_is_not_offered() {
        let line = |kind: &str, identifier: &str, version: Value| {
            let mut package = json!({"registryType": kind, "identifier": identifier});
            if version.is_string() {
                package["version"] = version;
            }
            one(json!({"name": "a/b", "description": "D.", "packages": [package]}))
                .map(|found| found.line())
        };
        for version in
            [Value::Null, json!(""), json!("latest"), json!("next"), json!("1"), json!("1.x")]
        {
            assert_eq!(line("npm", "ok-mcp", version.clone()), None, "{version}");
        }
        assert_eq!(line("npm", "@a/ok-mcp", Value::Null), None);
        assert_eq!(line("npm", "ok-mcp@1.2.3", Value::Null), Some("npx -y ok-mcp@1.2.3".into()));
        assert_eq!(line("pypi", "ok-mcp", Value::Null), None);
        assert_eq!(line("pypi", "ok-mcp", json!("latest")), None);
        assert_eq!(line("pypi", "ok-mcp", json!("0.4.0")), Some("uvx ok-mcp@0.4.0".into()));
        for image in ["ghcr.io/a/b", "ghcr.io/a/b:latest", "localhost:5000/b"] {
            assert_eq!(line("oci", image, Value::Null), None, "{image}");
        }
        assert_eq!(line("oci", "a/b", json!("latest")), None);
        let digest = "a/b@sha256:0a1b";
        assert_eq!(line("oci", digest, Value::Null), Some(format!("docker run -i --rm {digest}")));
        assert_eq!(line("oci", "a/b", json!("2.0")), Some("docker run -i --rm a/b:2.0".into()));
    }

    /// A dump of the registry itself (`TRUNKR_REGISTRY_DUMP`: a JSON list of its servers, as
    /// its API lists them): how much of it this build offers. Nothing may panic on it.
    #[test]
    #[ignore = "needs a dump of the registry"]
    fn a_dump_of_the_registry_reads() {
        let path = std::env::var("TRUNKR_REGISTRY_DUMP").expect("TRUNKR_REGISTRY_DUMP");
        let all: Vec<Value> =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let offered: Vec<Entry> =
            all.iter().filter_map(as_entry).filter_map(|e| entry(&e)).collect();
        let programs = offered.iter().filter(|e| matches!(e.run, EntryRun::Program { .. })).count();
        let shaped = all.iter().filter_map(as_entry).count();
        println!(
            "{} servers, {shaped} in the list's form, {} offered ({programs} programs)",
            all.len(),
            offered.len()
        );
        assert!(offered.len() * 2 > all.len(), "less than half of the registry is offered");
        assert_eq!(shaped, offered.len(), "the form let through what the rules refuse");
    }

    #[test]
    fn long_names_and_many_answers_are_cut_to_fit() {
        let long = "io.github.someone-with-a-long-name/an-mcp-server-with-a-long-name";
        let found = one(json!({"name": long, "description": "word ".repeat(60),
            "packages": [{"registryType": "npm", "identifier": "ok-mcp", "version": "1.2.3"}]}))
        .unwrap();
        assert!(
            found.id.len() <= 40 && found.id.ends_with("an-mcp-server-with-a-long-name"),
            "{}",
            found.id
        );
        assert_eq!(found.description.chars().count(), 120);
        assert!(found.description.ends_with('\u{2026}'));
        assert_eq!(found.line(), "npx -y ok-mcp@1.2.3");
        let many: Vec<Value> =
            (0..80).map(|n| listed(npm(&format!("a/server-{n}"), "ok-mcp"))).collect();
        assert_eq!(entries(&answer(many), "").len(), MAX_RESULTS);
        // More variables than a dialog holds: the needed ones first, then what fits.
        let vars: Vec<Value> = (0..12)
            .map(|n| json!({"name": format!("VAR_{n}_KEY"), "isRequired": n >= 10}))
            .collect();
        let found = one(json!({"name": "a/many", "description": "D.", "packages": [
            {"registryType": "npm", "identifier": "ok-mcp", "version": "1.2.3",
             "environmentVariables": vars}]}))
        .unwrap();
        let keys: Vec<&str> = found.inputs.iter().map(|i| i.key.as_str()).collect();
        assert_eq!(keys.len(), 8);
        assert_eq!(&keys[..3], ["VAR_10_KEY", "VAR_11_KEY", "VAR_0_KEY"]);
    }
}
