//! Signing in to an MCP server at an address (the Library's, `trunkr_core::mcp_library`), UI-free.
//! What a server wants is found out without opening anything ([`discover`]); once the user agreed,
//! the browser goes to the sign-in's own page and comes back to this computer as the account's
//! does ([`Attempt`]), and what it brought is traded for a token. [`store`] keeps and renews it.
//!
//! The way is MCP's: a server names its sign-in (RFC 9728), which names its addresses (RFC 8414 or
//! OpenID's), takes Trunkr as an app of its own (RFC 7591), and gives a token for that one server
//! (RFC 8707).
//!
//! All of it is a stranger's word, so nothing goes on that does not fit: the sign-in must be for
//! the server that was asked and speak for itself alone, its addresses are https (plain http only
//! where the server is on this computer), and a server of the internet leads to none in the user's
//! own network. No token is ever in a log or in an address.

use std::fmt;
use std::io::Read as _;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Map, Value, json};
use trunkr_core::browser_pane::{Reach, reach};
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::mcp_library::same_origin;
use trunkr_core::mcp_probe::initialize;
use trunkr_secrets::Zeroizing;
use ureq::http::{HeaderValue, Request, Response};
use url::Url;
use url::form_urlencoded::{Serializer, byte_serialize};

use crate::contract::Code;
use crate::oauth::{Loopback, WAIT};

pub mod store;

/// How long one request has. An agent's helper waits 20 s for the app, which may have to renew a
/// token before it answers.
const LIMIT: Duration = Duration::from_secs(8);
/// More than any answer here is: the rest is not read.
const MAX_ANSWER: u64 = 256 * 1024;
/// How often a server may send a question on to another address of its own.
const MOVES: usize = 5;
/// Longer than an address, and a token, has any reason to be.
const MAX_ADDRESS: usize = 2000;
const MAX_TOKEN: usize = 12 * 1024;
/// A token that can be renewed is, this long before it ends.
const EARLY: u64 = 60;

/// No answer now says nothing of whether there is a sign-in.
pub const LATER: &str = "Can't be checked right now";
/// Its sign-in takes no app that it does not know.
pub const ITSELF: &str = "Your agent signs in itself";
const NO_PORT: &str = concat!("No free port on ", trunkr_core::here!());
const FOREIGN: &str = "Its sign-in is for another server";
const OTHER_ISSUER: &str = "Its sign-in speaks for another one";
const NOT_SECURE: &str = "Its sign-in is not at a secure address";
const INWARD: &str = "Its sign-in leads into your own network";
const NO_S256: &str = "Its sign-in is not safe enough";
const NOT_FINISHED: &str = "The sign-in did not finish";

/// The host of `url`, for a line about it.
pub fn host(url: &str) -> String {
    let url = Url::parse(url).ok();
    url.and_then(|url| url.host_str().map(str::to_owned)).unwrap_or_default()
}

// --- Asking ---

/// What came back for a question.
struct Heard(Response<ureq::Body>);

impl Heard {
    fn status(&self) -> u16 {
        self.0.status().as_u16()
    }

    /// Whether it is one an MCP server gives to a message, and no page for people.
    fn is_message(&self) -> bool {
        let kind = self.0.headers().get("content-type").and_then(|kind| kind.to_str().ok());
        let kind = kind.and_then(|kind| kind.split(';').next()).unwrap_or_default().trim();
        let message = ["application/json", "text/event-stream"];
        message.iter().any(|own| own.eq_ignore_ascii_case(kind))
    }

    /// The answer as JSON; `null` for anything else.
    fn json(self) -> Value {
        let mut bytes = Zeroizing::new(Vec::new());
        let read = self.0.into_body().into_reader().take(MAX_ANSWER).read_to_end(&mut bytes);
        read.ok().and_then(|_| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
    }
}

/// What a request carries.
enum With<'a> {
    Nothing,
    Json(String),
    /// Fields, and the `Authorization` header where the sign-in wants the app's name there.
    Form(&'a [(&'a str, &'a str)], Option<Zeroizing<String>>),
}

/// One request to `url`, and its answer; `None`: there is none. `moves`: how often it may be sent
/// on, at the place it is at.
fn send(url: &str, with: &With, moves: usize) -> Option<Heard> {
    let parsed = Url::parse(url).ok()?;
    let here = reach(&parsed) == Reach::Here;
    let tls =
        ureq::tls::TlsConfig::builder().root_certs(ureq::tls::RootCerts::PlatformVerifier).build();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .proxy(if here { None } else { ureq::Proxy::try_from_env() })
        .https_only(!here)
        .http_status_as_error(false)
        // Followed here, and never to another place.
        .max_redirects(0)
        .max_redirects_will_error(false)
        .timeout_global(Some(LIMIT))
        .user_agent("Trunkr")
        .tls_config(tls)
        .build()
        .into();
    let request = Request::builder().uri(url);
    let response = match with {
        With::Nothing => {
            agent.run(request.method("GET").header("accept", "application/json").body(()).ok()?)
        }
        With::Json(body) => {
            let request = request.method("POST").header("content-type", "application/json");
            let request = request.header("accept", "application/json, text/event-stream");
            agent.run(request.body(body.as_str()).ok()?)
        }
        With::Form(fields, own) => {
            let form =
                Zeroizing::new(Serializer::new(String::new()).extend_pairs(*fields).finish());
            let kind = "application/x-www-form-urlencoded";
            let mut request = request.method("POST").header("content-type", kind);
            request = request.header("accept", "application/json");
            if let Some(own) = own {
                let mut own = HeaderValue::from_str(own).ok()?;
                own.set_sensitive(true);
                request = request.header("authorization", own);
            }
            agent.run(request.body(form.as_str()).ok()?)
        }
    };
    let response = response.ok()?;
    let sent_on = matches!(response.status().as_u16(), 301 | 302 | 307 | 308);
    match sent_on && moves > 0 {
        true => {
            let to = parsed.join(response.headers().get("location")?.to_str().ok()?).ok()?;
            same_origin(url, to.as_str()).then(|| send(to.as_str(), with, moves - 1)).flatten()
        }
        false => Some(Heard(response)),
    }
}

/// Whether a server that answers so may answer otherwise in a while.
fn passing(status: u16) -> bool {
    matches!(status, 408 | 429 | 500..)
}

/// The JSON object at `url`; `None`: there is none.
fn document(url: &str) -> Result<Option<Value>, String> {
    let heard = send(url, &With::Nothing, MOVES).filter(|heard| !passing(heard.status()));
    let heard = heard.ok_or(LATER)?;
    let there = (200..300).contains(&heard.status());
    Ok(there.then(|| heard.json()).filter(Value::is_object))
}

/// The first document at one of `addresses`; `None`: there is none. An error: none was found, and one
/// of them may have it in a while.
fn first_document(addresses: impl IntoIterator<Item = String>) -> Result<Option<Value>, String> {
    let mut none = Ok(None);
    for from in addresses {
        match document(&from) {
            Ok(None) => {}
            Ok(found) => return Ok(found),
            later => none = later,
        }
    }
    none
}

fn text<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

/// The words of the list at `key`; `None`: there is no such list.
fn words<'a>(v: &'a Value, key: &str) -> Option<Vec<&'a str>> {
    Some(v.get(key)?.as_array()?.iter().filter_map(Value::as_str).collect())
}

// --- What a server wants ---

/// How an app names itself to a sign-in when it asks for a token.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Auth {
    /// By its id alone.
    None,
    /// With its secret among the fields.
    Post,
    /// With its secret in a header.
    Basic,
}

impl Auth {
    const ALL: [(Auth, &'static str); 3] = [
        (Auth::None, "none"),
        (Auth::Post, "client_secret_post"),
        (Auth::Basic, "client_secret_basic"),
    ];

    fn name(self) -> &'static str {
        Auth::ALL.iter().find(|(auth, _)| *auth == self).map_or("none", |(_, name)| name)
    }

    fn of(name: &str) -> Option<Auth> {
        Auth::ALL.iter().find(|(_, own)| *own == name).map(|(auth, _)| *auth)
    }
}

/// A sign-in Trunkr can ask for, with every address of it checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offer {
    /// What the token is for, in the server's words.
    resource: String,
    issuer: String,
    /// The page the browser goes to.
    page: String,
    token: String,
    register: String,
    revoke: Option<String>,
    scope: Option<String>,
    /// It names itself when it sends the browser back.
    named: bool,
    auth: Auth,
}

impl Offer {
    /// The host the user signs in at.
    pub fn host(&self) -> String {
        host(&self.page)
    }
}

/// Asks the server at `url` which sign-in it wants; `None`: it answers without one and names none.
/// An error is the line that says why there is none to be had here.
pub fn discover(url: &str) -> Result<Option<Offer>, String> {
    let asked = send(url, &With::Json(initialize()), MOVES).ok_or(LATER)?;
    let open = match asked.status() {
        401 | 403 => false,
        200..=299 if asked.is_message() => true,
        200..=299 => return Err("Answers, but not as an MCP server".into()),
        status if passing(status) => return Err(LATER.into()),
        status => return Err(format!("Answers with an error (HTTP {status})")),
    };
    let challenges = asked.0.headers().get_all("www-authenticate");
    let challenges: Vec<&str> = challenges.iter().filter_map(|c| c.to_str().ok()).collect();
    let at = Url::parse(url).map_err(|_| NOT_SECURE)?;
    let near = reach(&at);
    let place = at.origin().ascii_serialization();

    let named = challenged(&challenges, "resource_metadata");
    let named = named.map(|to| safe(&to, near)).transpose()?;
    let known = "/.well-known/oauth-protected-resource";
    let path = at.path().trim_end_matches('/');
    let beside = [format!("{place}{known}{path}"), format!("{place}{known}")];
    let names = named.is_some();
    let server = first_document(named.into_iter().chain(beside));
    let doors_here = match &server {
        // Some that are older than these documents have an error for every path they do not know.
        Err(_) if !open && !names => doors(&place, near).unwrap_or_default(),
        _ => None,
    };
    let server = if doors_here.is_some() { None } else { server? };
    // One that greets everybody may want a sign-in for its tools, and says so there.
    if open && server.is_none() {
        return Ok(None);
    }
    let (resource, issuer) = match &server {
        Some(server) => {
            let resource = text(server, "resource").filter(|resource| covers(resource, &at));
            let issuer = words(server, "authorization_servers").unwrap_or_default();
            (resource.ok_or(FOREIGN)?.to_owned(), issuer.first().map(|issuer| (*issuer).to_owned()))
        }
        // A server from before these documents is its own sign-in.
        None => (at.to_string(), None),
    };
    let issuer = issuer.unwrap_or(place);
    let doors = match doors_here {
        Some(doors) => doors,
        None => doors(&issuer, near)?.ok_or(ITSELF)?,
    };
    let door = |name: &str| text(&doors, name).map(|to| safe(to, near)).transpose();

    let (Some(page), Some(token)) = (door("authorization_endpoint")?, door("token_endpoint")?)
    else {
        return Err(ITSELF.into());
    };
    if !words(&doors, "code_challenge_methods_supported").is_some_and(|all| all.contains(&"S256")) {
        return Err(NO_S256.into());
    }
    let register = door("registration_endpoint")?.ok_or(ITSELF)?;
    let auth = match words(&doors, "token_endpoint_auth_methods_supported") {
        Some(all) => Auth::ALL.iter().find(|(_, name)| all.contains(name)).ok_or(ITSELF)?.0,
        None => Auth::None,
    };
    let scope = challenged(&challenges, "scope").filter(|scope| !scope.trim().is_empty());
    let scope = scope.or_else(|| {
        let all = words(server.as_ref()?, "scopes_supported").filter(|all| !all.is_empty())?;
        Some(all.join(" "))
    });
    // The word for a token that can be renewed, where the sign-in has one.
    let lasting = "offline_access";
    let lasts = words(&doors, "scopes_supported").is_some_and(|all| all.contains(&lasting));
    let scope = scope.filter(|scope| scope.len() <= MAX_ADDRESS);
    let scope = scope.map(|scope| match lasts && !scope.split(' ').any(|word| word == lasting) {
        true => format!("{scope} {lasting}"),
        false => scope,
    });
    Ok(Some(Offer {
        resource,
        page,
        token,
        register,
        // Of no use at an address that is not safe, and no reason to refuse the sign-in.
        revoke: door("revocation_endpoint").unwrap_or_default(),
        scope,
        named: doors["authorization_response_iss_parameter_supported"] == json!(true),
        auth,
        issuer,
    }))
}

/// The document of the sign-in `issuer` with its addresses, which must be its own word about
/// itself; `None`: it has none.
fn doors(issuer: &str, near: Reach) -> Result<Option<Value>, String> {
    let at = Url::parse(&safe(issuer, near)?).map_err(|_| NOT_SECURE)?;
    let (place, path) = (at.origin().ascii_serialization(), at.path().trim_end_matches('/'));
    let (oauth, openid) =
        ("/.well-known/oauth-authorization-server", "/.well-known/openid-configuration");
    let mut from = vec![format!("{place}{oauth}{path}"), format!("{place}{openid}{path}")];
    if !path.is_empty() {
        from.push(format!("{place}{path}{openid}"));
    }
    let doors = first_document(from)?;
    let own = |doors: &Value| text(doors, "issuer").is_some_and(|own| same_issuer(own, issuer));
    if doors.as_ref().is_some_and(|doors| !own(doors)) {
        return Err(OTHER_ISSUER.into());
    }
    Ok(doors)
}

/// Two spellings of one: some end theirs with a slash in one place and not in the other.
fn same_issuer(a: &str, b: &str) -> bool {
    a.trim_end_matches('/') == b.trim_end_matches('/')
}

/// Whether a token for `resource` is one for the server `at`: the same place, and its path or one
/// above it.
fn covers(resource: &str, at: &Url) -> bool {
    let resource = Url::parse(resource).ok().filter(|url| url.as_str().len() <= MAX_ADDRESS);
    let Some(resource) = resource else { return false };
    let above = resource.path().trim_end_matches('/');
    let below = at.path().strip_prefix(above);
    resource.origin() == at.origin() && below.is_some_and(|b| b.is_empty() || b.starts_with('/'))
}

/// `to` as an address the sign-in of a server that is as `near` as that may use.
fn safe(to: &str, near: Reach) -> Result<String, String> {
    let to = Url::parse(to).ok().filter(|to| to.as_str().len() <= MAX_ADDRESS && to.has_host());
    let to = to.ok_or(NOT_SECURE)?;
    let at = reach(&to);
    let plain = to.scheme() == "http" && at == Reach::Here && near == Reach::Here;
    let bare = to.username().is_empty() && to.password().is_none() && to.fragment().is_none();
    match (to.scheme() == "https" || plain) && bare {
        true if at > near => Err(INWARD.into()),
        true => Ok(to.into()),
        false => Err(NOT_SECURE.into()),
    }
}

/// The parameter `name` of the `Bearer` challenge in a refusal's headers.
fn challenged(headers: &[&str], name: &str) -> Option<String> {
    for header in headers {
        // At the commas between quotes, and without the quotes.
        let (mut parts, mut quoted) = (vec![String::new()], false);
        let mut chars = header.chars();
        while let Some(c) = chars.next() {
            let last = parts.last_mut()?;
            match c {
                '"' => quoted = !quoted,
                '\\' if quoted => last.extend(chars.next()),
                ',' if !quoted => parts.push(String::new()),
                c => last.push(c),
            }
        }
        let mut bearer = false;
        for part in &parts {
            let (key, value) = part.trim().split_once('=').unwrap_or((part.trim(), ""));
            // A challenge begins with its scheme, in front of its first parameter.
            let (scheme, key) = match key.trim().split_once(' ') {
                Some((scheme, key)) => (Some(scheme), key.trim()),
                None if value.is_empty() => (Some(key.trim()), ""),
                None => (None, key.trim()),
            };
            bearer = scheme.map_or(bearer, |scheme| scheme.eq_ignore_ascii_case("bearer"));
            if bearer && key.eq_ignore_ascii_case(name) {
                return Some(value.trim().to_owned());
            }
        }
    }
    None
}

// --- Signing in ---

/// What Trunkr is to a sign-in.
#[derive(Clone, PartialEq, Eq)]
struct Client {
    id: String,
    secret: Option<Zeroizing<String>>,
    auth: Auth,
}

/// Makes Trunkr known to the sign-in, with the port the browser comes back to.
fn register(offer: &Offer, port: u16) -> Result<Client, String> {
    let mut app = json!({
        "client_name": "Trunkr",
        "application_type": "native",
        "redirect_uris": [back_to(port)],
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "token_endpoint_auth_method": offer.auth.name(),
    });
    if let Some(scope) = &offer.scope {
        app["scope"] = json!(scope);
    }
    let heard = send(&offer.register, &With::Json(app.to_string()), 0);
    let heard = heard.filter(|heard| !passing(heard.status())).ok_or(LATER)?;
    if !(200..300).contains(&heard.status()) {
        return Err(ITSELF.into());
    }
    let known = heard.json();
    let id = text(&known, "client_id").filter(|id| !id.is_empty()).ok_or(ITSELF)?;
    let secret = text(&known, "client_secret").filter(|secret| !secret.is_empty());
    let auth = text(&known, "token_endpoint_auth_method").and_then(Auth::of);
    Ok(Client {
        id: id.to_owned(),
        // One without a secret can only say its id.
        auth: secret.map_or(Auth::None, |_| auth.unwrap_or(offer.auth)),
        secret: secret.map(|secret| Zeroizing::new(secret.to_owned())),
    })
}

fn back_to(port: u16) -> String {
    format!("http://127.0.0.1:{port}/callback")
}

/// One sign-in on its way through the browser.
struct Attempt {
    offer: Offer,
    client: Client,
    back: Loopback,
    /// It goes with a registration of before.
    again: bool,
    /// Where the browser goes.
    link: String,
}

impl Attempt {
    /// Gets everything ready for the browser. `kept`: the server's sign-in of before, whose
    /// registration serves again where the sign-in still takes it.
    fn begin(offer: Offer, kept: Option<&SignIn>) -> Result<Attempt, String> {
        let back = Loopback::open().ok_or(NO_PORT)?;
        if let Some(client) = kept.and_then(|kept| kept.client_for(&offer)) {
            // Asked with secrets of its own, so that the browser's are fresh.
            let trial = Loopback::open().ok_or(NO_PORT)?;
            let link = link(&offer, &client, &back, &trial);
            let heard = send(&link, &With::Nothing, 0);
            if !heard.is_some_and(|heard| (400..500).contains(&heard.status())) {
                return Ok(Attempt::with(offer, client, back, true));
            }
        }
        let client = register(&offer, back.port)?;
        Ok(Attempt::with(offer, client, back, false))
    }

    fn with(offer: Offer, client: Client, back: Loopback, again: bool) -> Attempt {
        let link = link(&offer, &client, &back, &back);
        Attempt { offer, client, back, again, link }
    }

    /// Waits for the browser and trades what it brings for a token. An error is the line that says
    /// why there is none.
    fn finish(&self, cancel: &AtomicBool) -> Result<SignIn, String> {
        let wanted = ["code", "error", "iss"];
        let code = self.back.wait(cancel, WAIT, wanted, |[code, error, iss]| {
            let own = match iss {
                Some(iss) => same_issuer(&iss, &self.offer.issuer),
                None => !self.offer.named,
            };
            match error {
                _ if !own => Err(Code::ProviderFailed),
                Some(error) if *error == "access_denied" => Err(Code::Denied),
                Some(_) => Err(Code::ProviderFailed),
                None => code.filter(|code| !code.is_empty()).ok_or(Code::ProviderFailed),
            }
        });
        let code = code.map_err(|why| match why {
            Code::Denied => "It was not allowed".to_owned(),
            Code::Expired => "It took too long".to_owned(),
            _ => NOT_FINISHED.to_owned(),
        })?;
        let back = back_to(self.back.port);
        let fields = [
            ("grant_type", "authorization_code"),
            ("code", code.as_str()),
            ("redirect_uri", back.as_str()),
            ("code_verifier", self.back.verifier.as_str()),
            ("resource", self.offer.resource.as_str()),
        ];
        let tokens =
            ask_token(&self.offer.token, &self.client, &fields).map_err(|no| match no {
                No::Answer => format!("{} can't be reached", host(&self.offer.token)),
                No::Refused(status) => {
                    format!("{} refused (HTTP {status})", host(&self.offer.token))
                }
                No::Grant | No::Client => NOT_FINISHED.to_owned(),
            })?;
        Ok(SignIn {
            resource: self.offer.resource.clone(),
            issuer: self.offer.issuer.clone(),
            token_endpoint: self.offer.token.clone(),
            revocation_endpoint: self.offer.revoke.clone(),
            client: Some(self.client.clone()),
            scope: self.offer.scope.clone(),
            access_until: tokens.until(tokens.refresh.is_some()),
            access: Some(tokens.access),
            refresh: tokens.refresh,
        })
    }
}

/// The page's address for `client`, coming back to `back` with the secrets of `with`.
fn link(offer: &Offer, client: &Client, back: &Loopback, with: &Loopback) -> String {
    let Ok(mut link) = Url::parse(&offer.page) else { return String::new() };
    let mut query = link.query_pairs_mut();
    query
        .append_pair("response_type", "code")
        .append_pair("client_id", &client.id)
        .append_pair("redirect_uri", &back_to(back.port))
        .append_pair("state", &with.state)
        .append_pair("code_challenge", &with.challenge())
        .append_pair("code_challenge_method", "S256")
        .append_pair("resource", &offer.resource);
    if let Some(scope) = &offer.scope {
        query.append_pair("scope", scope);
        if scope.split(' ').any(|word| word == "offline_access") {
            // OpenID gives such a token only to one who was asked for it.
            query.append_pair("prompt", "consent");
        }
    }
    drop(query);
    link.into()
}

struct Tokens {
    access: Zeroizing<String>,
    /// How long it is good for, in seconds.
    lasts: Option<u64>,
    refresh: Option<Zeroizing<String>>,
}

impl Tokens {
    /// From when on the token is to be renewed, or, without a way to do that, is over.
    fn until(&self, renews: bool) -> Option<u64> {
        let lasts = self.lasts?;
        let early = if renews { EARLY.min(lasts / 2) } else { 0 };
        Some(epoch_now_ms().saturating_add((lasts - early).saturating_mul(1000)))
    }
}

/// Why a token was not given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum No {
    /// No answer, or none that says anything.
    Answer,
    /// A refusal with this HTTP status that does not say what for: nothing it was shown is over by
    /// that.
    Refused(u16),
    /// What was shown for it does not count (any more).
    Grant,
    /// The sign-in does not know this app (any more).
    Client,
}

/// `fields`, with what `client` says of itself: more of them, or a header.
fn signed<'a>(
    client: &'a Client,
    fields: &[(&'a str, &'a str)],
) -> (Vec<(&'a str, &'a str)>, Option<Zeroizing<String>>) {
    let mut fields = fields.to_vec();
    let secret = client.secret.as_ref().map(|secret| secret.as_str()).unwrap_or_default();
    if client.auth == Auth::Basic {
        let encoded = |part: &str| byte_serialize(part.as_bytes()).collect::<String>();
        let both = Zeroizing::new(format!("{}:{}", encoded(&client.id), encoded(secret)));
        return (fields, Some(Zeroizing::new(format!("Basic {}", STANDARD.encode(both.as_str())))));
    }
    fields.push(("client_id", client.id.as_str()));
    if client.auth == Auth::Post {
        fields.push(("client_secret", secret));
    }
    (fields, None)
}

fn ask_token(url: &str, client: &Client, fields: &[(&str, &str)]) -> Result<Tokens, No> {
    let (fields, own) = signed(client, fields);
    let heard = send(url, &With::Form(&fields, own), 0);
    let heard = heard.filter(|heard| !passing(heard.status())).ok_or(No::Answer)?;
    let status = heard.status();
    let given = (200..300).contains(&status);
    let said = heard.json();
    match text(&said, "error") {
        Some("temporarily_unavailable" | "server_error" | "slow_down") => Err(No::Answer),
        Some("invalid_client" | "unauthorized_client") => Err(No::Client),
        Some(_) => Err(No::Grant),
        None if given => tokens(&said).ok_or(No::Answer),
        None => Err(No::Refused(status)),
    }
}

fn tokens(said: &Value) -> Option<Tokens> {
    let token = |key: &str| {
        let shaped = |t: &&str| t.len() <= MAX_TOKEN && t.bytes().all(|b| b.is_ascii_graphic());
        let token = text(said, key).filter(|t| !t.is_empty()).filter(shaped);
        token.map(|token| Zeroizing::new(token.to_owned()))
    };
    // Any other kind is not sent as a header alone.
    if !text(said, "token_type").is_none_or(|kind| kind.eq_ignore_ascii_case("bearer")) {
        return None;
    }
    let lasts =
        said.get("expires_in").and_then(|v| v.as_u64().or_else(|| v.as_str()?.parse().ok()));
    Some(Tokens { access: token("access_token")?, lasts, refresh: token("refresh_token") })
}

// --- A sign-in that is there ---

/// A sign-in to one server.
#[derive(Clone, PartialEq, Eq)]
struct SignIn {
    resource: String,
    issuer: String,
    token_endpoint: String,
    revocation_endpoint: Option<String>,
    /// `None`: the sign-in no longer knew it.
    client: Option<Client>,
    scope: Option<String>,
    /// `None`: it is over, and the user has to sign in again.
    access: Option<Zeroizing<String>>,
    /// From then on, in ms since the epoch, the token is to be renewed; `None`: it does not say.
    access_until: Option<u64>,
    refresh: Option<Zeroizing<String>>,
}

/// Never a token.
impl fmt::Debug for SignIn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SignIn")
            .field("resource", &self.resource)
            .field("issuer", &self.issuer)
            .field("access_until", &self.access_until)
            .finish_non_exhaustive()
    }
}

impl SignIn {
    /// Its registration, for another sign-in of the same kind.
    fn client_for(&self, offer: &Offer) -> Option<Client> {
        let same = same_issuer(&self.issuer, &offer.issuer) && self.scope == offer.scope;
        self.client.clone().filter(|_| same)
    }

    /// It with a new token, and the refresh token that goes with that.
    fn renewed(&self) -> Result<SignIn, No> {
        let client = self.client.as_ref().ok_or(No::Client)?;
        let refresh = self.refresh.as_ref().ok_or(No::Grant)?;
        let fields = [
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh.as_str()),
            ("resource", self.resource.as_str()),
        ];
        let tokens = ask_token(&self.token_endpoint, client, &fields)?;
        Ok(SignIn {
            access_until: tokens.until(true),
            access: Some(tokens.access),
            // Without a new one, the one before goes on.
            refresh: tokens.refresh.or_else(|| self.refresh.clone()),
            ..self.clone()
        })
    }

    /// What is left of it once a renewal was refused.
    fn over(&self, no: No) -> SignIn {
        let client = self.client.clone().filter(|_| no != No::Client);
        SignIn { client, access: None, access_until: None, refresh: None, ..self.clone() }
    }

    /// Tells the sign-in that its tokens are of no more use, once; whether it hears does not matter.
    fn revoke(&self) {
        let (Some(url), Some(client)) = (&self.revocation_endpoint, &self.client) else { return };
        let token = match (&self.refresh, &self.access) {
            (Some(refresh), _) => {
                [("token", refresh.as_str()), ("token_type_hint", "refresh_token")]
            }
            (None, Some(access)) => {
                [("token", access.as_str()), ("token_type_hint", "access_token")]
            }
            (None, None) => return,
        };
        let (fields, own) = signed(client, &token);
        send(url, &With::Form(&fields, own), 0);
    }

    fn to_json(&self) -> Zeroizing<String> {
        let mut v = Map::new();
        let mut put = |key: &str, value: Option<&str>| {
            if let Some(value) = value {
                v.insert(key.to_owned(), value.into());
            }
        };
        put("resource", Some(&self.resource));
        put("issuer", Some(&self.issuer));
        put("tokenEndpoint", Some(&self.token_endpoint));
        put("revocationEndpoint", self.revocation_endpoint.as_deref());
        if let Some(client) = &self.client {
            put("clientId", Some(&client.id));
            put("clientSecret", client.secret.as_ref().map(|secret| secret.as_str()));
            put("clientAuth", Some(client.auth.name()));
        }
        put("scope", self.scope.as_deref());
        put("access", self.access.as_ref().map(|token| token.as_str()));
        put("refresh", self.refresh.as_ref().map(|token| token.as_str()));
        if let Some(until) = self.access_until {
            v.insert("accessUntil".to_owned(), until.into());
        }
        // The tokens' copies inside go unwiped: serde_json cannot zeroize.
        Zeroizing::new(Value::Object(v).to_string())
    }

    fn from_json(json: &str) -> Option<SignIn> {
        let v: Value = serde_json::from_str(json).ok()?;
        let own = |key: &str| text(&v, key).map(str::to_owned);
        let secret = |key: &str| own(key).map(Zeroizing::new);
        let auth = own("clientAuth").and_then(|name| Auth::of(&name));
        Some(SignIn {
            resource: own("resource")?,
            issuer: own("issuer")?,
            token_endpoint: own("tokenEndpoint")?,
            revocation_endpoint: own("revocationEndpoint"),
            client: own("clientId").zip(auth).map(|(id, auth)| Client {
                id,
                secret: secret("clientSecret"),
                auth,
            }),
            scope: own("scope"),
            access: secret("access"),
            access_until: v.get("accessUntil").and_then(Value::as_u64),
            refresh: secret("refresh"),
        })
    }
}

#[cfg(test)]
mod tests;
