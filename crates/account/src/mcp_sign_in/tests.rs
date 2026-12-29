use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::thread;

use trunkr_core::mcp_library::Access;
use trunkr_mcp::testing::{Asked, Server, with_sign_in};
use trunkr_secrets::SafeStorage;
use url::form_urlencoded;

use super::store::{FILE, SignIns};
use super::*;

fn form(asked: &Asked) -> HashMap<String, String> {
    form_urlencoded::parse(asked.body.as_bytes()).into_owned().collect()
}

fn offer(server: &Server) -> Offer {
    discover(&server.url()).unwrap().expect("it answered without a sign-in")
}

/// The whole way through the browser, which comes back with `query`.
fn signed_in(server: &Server, kept: Option<&SignIn>, query: &str) -> Result<SignIn, String> {
    let attempt = Attempt::begin(offer(server), kept)?;
    let issuer = form_urlencoded::byte_serialize(attempt.offer.issuer.as_bytes());
    let query = query.replace("ISS", &issuer.collect::<String>());
    let browser = attempt.back.come_back(&query);
    let signed = attempt.finish(&AtomicBool::new(false));
    browser.join().unwrap();
    signed
}

const CAME_BACK: &str = "code=c%2B1&iss=ISS";

fn asked(server: &Server, path: &str) -> Vec<Asked> {
    server.asked().into_iter().filter(|asked| asked.path.split('?').next() == Some(path)).collect()
}

#[test]
fn a_sign_in_is_found_and_brings_a_token_for_that_server_alone() {
    let server = with_sign_in(|_, _, _| {});
    let place = server.place();
    let found = offer(&server);
    assert_eq!(found.host(), "127.0.0.1");
    let attempt = Attempt::begin(found, None).unwrap();
    let link = Url::parse(&attempt.link).unwrap();
    let sent: HashMap<String, String> = link.query_pairs().into_owned().collect();
    assert_eq!(link.path(), "/auth/page");
    assert_eq!((&*sent["client_id"], &*sent["response_type"]), ("app", "code"));
    // The challenge's scope before the document's, and the word for a token that lasts.
    assert_eq!(sent["scope"], "read write offline_access");
    assert_eq!((&*sent["prompt"], &*sent["code_challenge_method"]), ("consent", "S256"));
    assert_eq!(sent["resource"], server.url());
    let browser = attempt.back.come_back(&format!("code=c%2B1&iss={place}%2Fauth"));
    let signed = attempt.finish(&AtomicBool::new(false)).unwrap();
    assert!(browser.join().unwrap().contains("Go back to Trunkr"));

    let known: Value = serde_json::from_str(&asked(&server, "/auth/register")[0].body).unwrap();
    assert_eq!(known["redirect_uris"], json!([sent["redirect_uri"]]));
    assert_eq!(known["token_endpoint_auth_method"], "none");
    let traded = form(&asked(&server, "/auth/token")[0]);
    assert_eq!((&*traded["code"], &*traded["client_id"]), ("c+1", "app"));
    assert_eq!(
        (&traded["redirect_uri"], &traded["resource"]),
        (&sent["redirect_uri"], &sent["resource"])
    );
    assert_eq!(traded["code_verifier"], *attempt.back.verifier);
    assert_eq!(attempt.back.challenge(), sent["code_challenge"]);
    let left = signed.access_until.unwrap() - epoch_now_ms();
    assert!((3_500_000..=3_540_000).contains(&left), "renewed a minute early: {left}");
    let shown = format!("{signed:?}");
    assert!(!shown.contains("access-") && !shown.contains("refresh-"), "{shown}");
    assert_eq!(SignIn::from_json(&signed.to_json()).as_ref(), Some(&signed));
}

/// What does not fit is refused, and an answer that says nothing is never taken
/// for a server without a sign-in.
#[test]
fn a_sign_in_that_does_not_fit_is_refused() {
    let said = |what: &'static str, key: &'static str, value: fn(&str) -> Value| {
        let server = with_sign_in(move |asked, place, said| {
            if asked == what {
                said[key] = value(place);
            }
        });
        let found = discover(&server.url());
        assert!(asked(&server, "/auth/register").is_empty(), "{what} {key}: it went on");
        found.map(|offer| offer.is_some())
    };
    let no = |why: &str| Err(why.to_owned());
    assert_eq!(said("about", "resource", |p| json!(format!("{p}/mc"))), no(FOREIGN));
    let other = said("about", "resource", |_| json!("https://mcp.example.com/mcp"));
    assert_eq!(other, no(FOREIGN));
    assert_eq!(said("about", "resource", |p| json!(p)), Ok(true), "the whole place");
    assert_eq!(said("doors", "issuer", |p| json!(format!("{p}/other"))), no(OTHER_ISSUER));
    assert_eq!(said("doors", "issuer", |p| json!(format!("{p}/auth/"))), Ok(true));
    let plain = |_: &str| json!("http://auth.example.com/token");
    for door in ["authorization_endpoint", "token_endpoint", "registration_endpoint"] {
        assert_eq!(said("doors", door, plain), no(NOT_SECURE), "{door}");
    }
    let methods = "code_challenge_methods_supported";
    assert_eq!(said("doors", methods, |_| json!(["plain"])), no(NO_S256));
    assert_eq!(said("doors", methods, |_| Value::Null), no(NO_S256));
    assert_eq!(said("doors", "registration_endpoint", |_| Value::Null), no(ITSELF));
    assert_eq!(said("doors", "status", |_| json!(404)), no(ITSELF));
    for (what, status) in [("mcp", 503), ("mcp", 429), ("mcp", 408), ("about", 500), ("doors", 502)]
    {
        let server = with_sign_in(move |asked, _, said| {
            if asked == what {
                *said = json!({"status": status});
            }
        });
        assert_eq!(discover(&server.url()), Err(LATER.into()), "{what} {status}");
    }
    // An error at one address says nothing of the next one.
    for what in ["about", "doors"] {
        let server = with_sign_in(move |asked, place, said| {
            if asked == what {
                *said = json!({"status": 500});
            } else if asked == "other" && what == "about" {
                let auth = format!("{place}/auth");
                *said = json!({"resource": place, "authorization_servers": [auth]});
            } else if asked == "other" {
                let auth = format!("{place}/auth");
                *said = json!({"issuer": auth, "authorization_endpoint": format!("{auth}/page"),
                    "token_endpoint": format!("{auth}/token"),
                    "registration_endpoint": format!("{auth}/register"),
                    "code_challenge_methods_supported": ["S256"]});
            }
        });
        assert_eq!(offer(&server).host(), "127.0.0.1", "{what}");
    }
    // Nor does one for every path it does not know hide the sign-in a server has at itself.
    let old = |auth: u16| {
        let own = Server::start(move |asked, reply| {
            let place = format!("http://{}", asked.header("host").unwrap());
            let doors = json!({"issuer": place, "authorization_endpoint": format!("{place}/page"),
                "token_endpoint": format!("{place}/token"),
                "registration_endpoint": format!("{place}/register"),
                "code_challenge_methods_supported": ["S256"]});
            match &*asked.path {
                "/mcp" => reply.status(401),
                "/.well-known/oauth-authorization-server" => {
                    reply.whole(auth, "application/json", "", &doors.to_string());
                }
                _ => reply.status(500),
            }
        });
        discover(&own.url()).map(|offer| offer.map(|offer| offer.host()))
    };
    assert_eq!(old(200), Ok(Some("127.0.0.1".into())));
    assert_eq!(old(404), Err(LATER.into()), "it may have the document in a while");
    assert_eq!(said("mcp", "status", |_| json!(200)), Ok(false), "it wants none");
    // One that greets everybody and still names a sign-in wants it for its tools.
    let later = with_sign_in(|asked, place, said| match asked {
        "mcp" => said["status"] = json!(200),
        "other" => {
            *said = json!({"resource": place, "authorization_servers": [format!("{place}/auth")]});
        }
        _ => {}
    });
    assert_eq!(offer(&later).resource, later.place());
    let page = Server::start(|_, reply| reply.whole(200, "text/html", "", "<html>"));
    assert_eq!(discover(&page.url()), Err("Answers, but not as an MCP server".into()));
    let gone = with_sign_in(|_, _, _| {}).url();
    assert_eq!(discover(&gone), Err(LATER.into()));
}

#[test]
fn a_server_of_the_internet_leads_to_no_address_inside() {
    let to = |url: &str, near: Reach| safe(url, near).map(|_| ());
    assert_eq!(to("https://auth.example.com/a", Reach::Public), Ok(()));
    for inside in
        ["https://192.168.1.1/a", "https://localhost/a", "https://[::1]/a", "https://nas/"]
    {
        assert_eq!(to(inside, Reach::Public), Err(INWARD.into()), "{inside}");
        assert_eq!(to(inside, Reach::Here), Ok(()), "{inside}");
    }
    assert_eq!(to("http://127.0.0.1:9/a", Reach::Here), Ok(()));
    for open in [
        "http://127.0.0.1:9/a",
        "http://auth.example.com/",
        "https://me:it@auth.example.com/",
        "https://auth.example.com/#a",
        "file:///c:/a",
        "javascript:alert(1)",
    ] {
        assert_eq!(to(open, Reach::Public), Err(NOT_SECURE.into()), "{open}");
    }
}

/// The browser's way back is believed only as this sign-in's own answer.
#[test]
fn what_comes_back_must_be_the_sign_ins_own_word() {
    let server = with_sign_in(|_, _, _| {});
    let not = |query: &str| signed_in(&server, None, query).unwrap_err();
    assert_eq!(not("code=a&code=b&iss=ISS"), NOT_FINISHED, "one parameter twice");
    assert_eq!(not("code=a"), NOT_FINISHED, "it names itself, and did not here");
    assert_eq!(not("code=a&iss=https%3A%2F%2Fauth.example.com"), NOT_FINISHED);
    assert_eq!(not("error=access_denied&iss=ISS"), "It was not allowed");
    assert!(asked(&server, "/auth/token").is_empty(), "no code is shown for any of them");
    // One that does not say that it names itself may leave it out.
    let quiet = with_sign_in(|what, _, said| {
        if what == "doors" {
            said["authorization_response_iss_parameter_supported"] = json!(false);
        }
    });
    assert!(signed_in(&quiet, None, "code=a").is_ok());
}

#[test]
fn an_app_with_a_secret_says_it_as_the_sign_in_wants_it() {
    for (way, in_header) in [("client_secret_basic", true), ("client_secret_post", false)] {
        let server = with_sign_in(move |what, _, said| match what {
            "doors" => said["token_endpoint_auth_methods_supported"] = json!([way]),
            "register" => said["client_secret"] = json!("s:1"),
            _ => {}
        });
        signed_in(&server, None, CAME_BACK).unwrap();
        let traded = &asked(&server, "/auth/token")[0];
        let own = format!("Basic {}", STANDARD.encode("app:s%3A1"));
        assert_eq!(traded.header("authorization"), in_header.then_some(&*own));
        assert_eq!(
            form(traded).get("client_secret").map(String::as_str),
            (!in_header).then_some("s:1")
        );
    }
}

/// Signing in again goes as the same app, and as a new one where the sign-in does not take it.
#[test]
fn a_registration_serves_again_until_it_is_refused() {
    let gone = Arc::new(AtomicBool::new(false));
    let refuses = gone.clone();
    let server = with_sign_in(move |what, _, said| {
        if what == "page" && refuses.load(Ordering::SeqCst) {
            *said = json!({"status": 400});
        }
    });
    let first = signed_in(&server, None, CAME_BACK).unwrap();
    signed_in(&server, Some(&first), CAME_BACK).unwrap();
    assert_eq!(asked(&server, "/auth/register").len(), 1);
    gone.store(true, Ordering::SeqCst);
    signed_in(&server, Some(&first), CAME_BACK).unwrap();
    assert_eq!(asked(&server, "/auth/register").len(), 2);
    let other = SignIn { scope: Some("less".into()), ..first };
    signed_in(&server, Some(&other), CAME_BACK).unwrap();
    assert_eq!(asked(&server, "/auth/register").len(), 3, "it was one for another scope");
}

// --- Kept and renewed ---

struct Kept {
    ins: Arc<SignIns>,
    url: String,
    dir: tempfile::TempDir,
    key: Arc<SafeStorage>,
}

impl Kept {
    /// Server `s1` signed in to, with a token that ends at once.
    fn ended(server: &Server) -> Kept {
        let (dir, key) = (tempfile::tempdir().unwrap(), Arc::new(SafeStorage::with_random_key()));
        let own = key.clone();
        let ins = SignIns::new(dir.path().join(FILE), move |_| Some(own.clone()));
        let signed = signed_in(server, None, CAME_BACK).unwrap();
        let kept = Kept { ins: Arc::new(ins), url: server.url(), dir, key };
        kept.ins.put("s1", &kept.url, &SignIn { access_until: Some(1), ..signed }).unwrap();
        kept
    }

    fn access(&self) -> Access {
        self.ins.access("s1", &self.url, None)
    }
}

fn token(access: &Access) -> &str {
    let Access::Token { token, .. } = access else { panic!("no token: {access:?}") };
    token
}

/// The store as the next start reads it.
fn read_anew(kept: &Kept) -> SignIns {
    let key = kept.key.clone();
    SignIns::new(kept.dir.path().join(FILE), move |_| Some(key.clone()))
}

#[test]
fn a_sign_in_is_sealed_for_one_server_at_one_address() {
    let server = with_sign_in(|_, _, _| {});
    let kept = Kept::ended(&server);
    let file = kept.dir.path().join(FILE);
    let on_disk = std::fs::read_to_string(&file).unwrap();
    // With its quote and its hyphen: three letters alone turn up in sealed text by chance.
    let clear = ["access-", "\"app"].iter().any(|word| on_disk.contains(word));
    assert!(on_disk.contains("\"s1\"") && !clear, "{on_disk}");
    // Copied to another server, or its server moved to another address.
    let all: Value = serde_json::from_str(&on_disk).unwrap();
    std::fs::write(&file, json!({"s1": all["s1"], "s2": all["s1"]}).to_string()).unwrap();
    let ins = read_anew(&kept);
    assert!(ins.has("s2") && ins.of("s1", &kept.url).is_some());
    assert!(
        ins.of("s2", &kept.url).is_none() && ins.of("s1", "https://mcp.example.com/").is_none()
    );
    assert_eq!(ins.access("s1", "https://mcp.example.com/", None), Access::Over);
    assert_eq!(ins.access("s3", &kept.url, None), Access::Without);
    // Without a keystore nothing is written.
    let none = tempfile::tempdir().unwrap();
    let bare = SignIns::new(none.path().join(FILE), |_| None);
    let why = bare.put("s1", &kept.url, &kept.ins.of("s1", &kept.url).unwrap()).unwrap_err();
    assert_eq!(why, "No keystore here: the sign-in can't be kept");
    assert!(!bare.has("s1") && !none.path().join(FILE).exists());
}

/// A refresh token is good for one use: many agents that want a token at once cause one renewal.
#[test]
fn a_token_is_renewed_once_for_all_who_ask() {
    let server = with_sign_in(|_, _, _| {});
    let kept = Kept::ended(&server);
    let asking: Vec<_> = (0..4)
        .map(|_| {
            let (ins, url) = (kept.ins.clone(), kept.url.clone());
            thread::spawn(move || ins.access("s1", &url, None))
        })
        .collect();
    for one in asking {
        assert_eq!(token(&one.join().unwrap()), "access-1");
    }
    let asked = asked(&server, "/auth/token");
    assert_eq!(asked.len(), 2, "the sign-in, and one renewal");
    let renewal = form(&asked[1]);
    assert_eq!((&*renewal["refresh_token"], &renewal["resource"]), ("refresh-0", &kept.url));
    assert_eq!(token(&read_anew(&kept).access("s1", &kept.url, None)), "access-1", "it is kept");
    // A server that refuses even the new one has no use for a third.
    assert_eq!(kept.ins.access("s1", &kept.url, Some("access-0")), kept.access());
    assert_eq!(kept.ins.access("s1", &kept.url, Some("access-1")), Access::Over);
}

#[test]
fn a_refused_renewal_ends_the_sign_in_and_no_answer_ends_nothing() {
    let after = |refusal: Value| {
        let told = Arc::new(Mutex::new(Value::Null));
        let says = told.clone();
        let server = with_sign_in(move |what, _, said| {
            let refusal = says.lock().unwrap().clone();
            if what == "token" && !refusal.is_null() {
                *said = refusal;
            }
        });
        let kept = Kept::ended(&server);
        *told.lock().unwrap() = refusal;
        let access = kept.access();
        let left = kept.ins.of("s1", &kept.url).unwrap();
        (access, left, kept.ins.has("s1"))
    };
    let (access, left, has) = after(json!({"status": 400, "error": "invalid_grant"}));
    assert_eq!((access, has), (Access::Over, true));
    assert!(left.access.is_none() && left.refresh.is_none() && left.client.is_some());
    let (access, left, _) = after(json!({"status": 401, "error": "invalid_client"}));
    assert_eq!(access, Access::Over);
    assert!(left.client.is_none(), "it is another app next time");
    let unreached = json!({"status": 503, "error": "invalid_grant"});
    // It says no and not why, as a page on the way there does, or an address that is gone.
    let refused = json!({"status": 404, "detail": "Not Found"});
    for (no_answer, said) in [(unreached, Access::Unreached), (refused, Access::Refused(404))] {
        let (access, left, _) = after(no_answer);
        assert_eq!(access, said);
        assert!(left.access.is_some() && left.refresh.is_some() && left.client.is_some());
    }
}

/// A keystore that does not open now, as a keyring that is still locked, ends no sign-in.
#[test]
fn a_locked_keystore_ends_no_sign_in() {
    let server = with_sign_in(|_, _, _| {});
    let kept = Kept::ended(&server);
    let (shut, key) = (Arc::new(AtomicBool::new(true)), kept.key.clone());
    let locked = shut.clone();
    let ins = SignIns::new(kept.dir.path().join(FILE), move |_| {
        (!locked.load(Ordering::SeqCst)).then(|| key.clone())
    });
    assert_eq!(ins.access("s1", &kept.url, None), Access::Locked);
    assert_eq!(ins.access("s2", &kept.url, None), Access::Without);
    shut.store(false, Ordering::SeqCst);
    assert_eq!(token(&ins.access("s1", &kept.url, None)), "access-1");
}

/// A file that cannot be read for a moment is read at the next use, and not written before that; one
/// that is damaged is kept beside. Either way no sign-in is written over.
#[test]
fn a_file_that_does_not_read_is_not_written_over() {
    let server = with_sign_in(|_, _, _| {});
    let kept = Kept::ended(&server);
    let (file, aside) = (kept.dir.path().join(FILE), kept.dir.path().join("aside"));
    let signed = kept.ins.of("s1", &kept.url).unwrap();
    // A folder in its place reads like a file that somebody holds.
    std::fs::rename(&file, &aside).unwrap();
    std::fs::create_dir(&file).unwrap();
    let ins = read_anew(&kept);
    assert!(!ins.has("s1") && ins.take("s1").is_none());
    let why = ins.put("s2", &kept.url, &signed).unwrap_err();
    assert_eq!(why, "The stored sign-ins can't be read right now");
    std::fs::remove_dir(&file).unwrap();
    std::fs::rename(&aside, &file).unwrap();
    ins.put("s2", &kept.url, &signed).unwrap();
    let both = read_anew(&kept);
    assert!(both.has("s1") && both.has("s2"), "the sign-in from before is gone");

    let damaged = std::fs::read_to_string(&file).unwrap().replace('}', "");
    std::fs::write(&file, &damaged).unwrap();
    let ins = read_anew(&kept);
    assert!(!ins.has("s1"));
    ins.put("s3", &kept.url, &signed).unwrap();
    assert!(read_anew(&kept).has("s3"));
    let bak = kept.dir.path().join(format!("{FILE}.bak"));
    assert_eq!(std::fs::read_to_string(bak).unwrap(), damaged);
}

/// The user signs out while a renewal is on its way: signed out it stays, and what the renewal
/// brought is given back.
#[test]
fn a_sign_out_during_a_renewal_stays_one() {
    let ((came, comes), (go, goes)) = (channel(), channel());
    let (came, goes) = (Mutex::new(came), Mutex::new(goes));
    let renews = AtomicUsize::new(0);
    let server = with_sign_in(move |what, _, _| {
        if what == "token" && renews.fetch_add(1, Ordering::SeqCst) == 1 {
            came.lock().unwrap().send(()).unwrap();
            let _ = goes.lock().unwrap().recv_timeout(Duration::from_secs(5));
        }
    });
    let kept = Kept::ended(&server);
    let (ins, url) = (kept.ins.clone(), kept.url.clone());
    let renewal = thread::spawn(move || ins.access("s1", &url, None));
    comes.recv_timeout(Duration::from_secs(20)).unwrap();
    let taken = kept.ins.take("s1").unwrap();
    assert!(kept.ins.take("s1").is_none());
    go.send(()).unwrap();
    assert_eq!(renewal.join().unwrap(), Access::Without);
    taken.revoke();
    assert!(!kept.ins.has("s1") && !read_anew(&kept).has("s1"));
    let given_back: Vec<String> =
        asked(&server, "/auth/revoke").iter().map(|asked| form(asked)["token"].clone()).collect();
    assert_eq!(given_back, ["refresh-1", "refresh-0"]);
}
