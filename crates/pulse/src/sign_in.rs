//! Signing in to an agent without its terminal: its own program does it and opens the browser, and
//! this reads what it says, line by line and without IO. Trunkr sees neither the password nor the
//! token; a code the page shows goes to the program as the user typed it and is kept nowhere.
//! OpenCode asks which provider in a menu of its own: that one stays a terminal's.

use serde_json::{Value, json};

use crate::codex::plan;

/// The longest link taken from a program, and the longest code given to it.
const MOST: usize = 4096;
const HELLO: u64 = 1;
const LOGIN: u64 = 3;

/// Where a sign-in stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// The program is on its way up.
    Starts,
    /// The page is open in the browser, and the program waits for it.
    Waits,
    /// The user gave the page's code.
    Checks,
    Done,
    Failed(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Way {
    Claude,
    Codex,
}

pub struct SignIn {
    way: Way,
    step: Step,
    link: Option<String>,
    /// The app has to open the link itself.
    opens: bool,
    out: Vec<String>,
}

/// Whether `agent` can be signed in to this way.
pub fn has(agent: &str) -> bool {
    way(agent).is_some()
}

fn way(agent: &str) -> Option<Way> {
    match agent {
        "claude" => Some(Way::Claude),
        "codex" => Some(Way::Codex),
        _ => None,
    }
}

impl SignIn {
    pub fn new(agent: &str, version: &str) -> Option<SignIn> {
        let way = way(agent)?;
        let out = match way {
            Way::Claude => Vec::new(),
            Way::Codex => vec![plan::hello(version)],
        };
        Some(SignIn { way, step: Step::Starts, link: None, opens: false, out })
    }

    /// What the agent's program is started with.
    pub fn args(&self) -> &'static [&'static str] {
        match self.way {
            Way::Claude => &["auth", "login", "--claudeai"],
            Way::Codex => &plan::ARGS,
        }
    }

    pub fn step(&self) -> &Step {
        &self.step
    }

    /// The page to sign in on.
    pub fn link(&self) -> Option<&str> {
        self.link.as_deref()
    }

    /// Whether the page may show a code to bring back here.
    pub fn takes_code(&self) -> bool {
        self.way == Way::Claude && self.step == Step::Waits
    }

    /// Whether it is over, well or not.
    pub fn over(&self) -> bool {
        matches!(self.step, Step::Done | Step::Failed(_))
    }

    /// The lines to write to the program.
    pub fn take_out(&mut self) -> Vec<String> {
        std::mem::take(&mut self.out)
    }

    /// The link the app has to open now, once.
    pub fn take_open(&mut self) -> Option<String> {
        std::mem::take(&mut self.opens).then(|| self.link.clone())?
    }

    pub fn receive(&mut self, line: &str) {
        if self.over() {
            return;
        }
        match self.way {
            Way::Claude => {
                if let Some(link) = line.split_whitespace().find_map(|w| page(self.way, w)) {
                    self.link = Some(link);
                    self.step = Step::Waits;
                }
            }
            Way::Codex => self.codex(line),
        }
    }

    fn codex(&mut self, line: &str) {
        let Ok(said) = serde_json::from_str::<Value>(line) else { return };
        let why = |error: &Value| {
            let words = error.as_str().or_else(|| error["message"].as_str());
            Step::Failed(short(words.unwrap_or_default()))
        };
        if said["method"] == "account/login/completed" {
            let done = said["params"]["success"].as_bool() == Some(true);
            self.step = if done { Step::Done } else { why(&said["params"]["error"]) };
            return;
        }
        match said["id"].as_u64().filter(|_| said["method"].is_null()) {
            Some(HELLO | LOGIN) if !said["error"].is_null() => self.step = why(&said["error"]),
            Some(HELLO) => self.out.extend([
                json!({"jsonrpc": "2.0", "method": "initialized"}).to_string(),
                json!({"jsonrpc": "2.0", "id": LOGIN, "method": "account/login/start",
                    "params": {"type": "chatgpt"}})
                .to_string(),
            ]),
            Some(LOGIN) => match said["result"]["authUrl"].as_str().and_then(|u| page(self.way, u))
            {
                Some(link) => {
                    (self.link, self.opens, self.step) = (Some(link), true, Step::Waits);
                }
                None => self.step = Step::Failed("It named no page to sign in on".into()),
            },
            _ => {}
        }
    }

    /// Gives the program the code the page showed. `false`: that is none.
    pub fn code(&mut self, code: &str) -> bool {
        let code = code.trim();
        let plain = !code.is_empty()
            && code.len() <= MOST
            && !code.contains(|c: char| c.is_whitespace() || c.is_control());
        if !plain || !self.takes_code() {
            return false;
        }
        self.out.push(code.to_owned());
        self.step = Step::Checks;
        true
    }

    /// The program ended, `well` or with these last words.
    pub fn ended(&mut self, well: bool, why: &str) {
        if self.over() {
            return;
        }
        self.step = match (well, self.way) {
            (true, Way::Claude) => Step::Done,
            // Codex says so before it ends.
            _ => Step::Failed(short(why)),
        };
    }
}

/// `word` as the page `way`'s agent signs in on: https, and one of its own hosts. A program's
/// output opens nothing else.
fn page(way: Way, word: &str) -> Option<String> {
    let hosts: &[&str] = match way {
        Way::Claude => &["claude.ai", "claude.com", "platform.claude.com", "console.anthropic.com"],
        Way::Codex => &["auth.openai.com", "chatgpt.com"],
    };
    let rest = word.strip_prefix("https://")?;
    let host = rest.split(['/', '?', '#']).next()?;
    let clean = word.len() <= MOST && word.bytes().all(|b| b.is_ascii_graphic() && b != b'"');
    (clean && hosts.contains(&host)).then(|| word.to_owned())
}

/// What went wrong, without the program's exit code and in one line.
fn short(why: &str) -> String {
    let why = match why.strip_prefix("exited with code ").and_then(|w| w.split_once(": ")) {
        Some((_, words)) => words,
        None => why,
    };
    let line = why.lines().next().unwrap_or_default().trim();
    // An address in it could carry what belongs to the sign-in.
    let words: Vec<&str> = line.split(' ').filter(|w| !w.contains("://")).collect();
    let line: String = words.join(" ").chars().take(200).collect();
    if line.is_empty() { "It did not work".to_owned() } else { line }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = "https://claude.ai/oauth/authorize?code=true&state=s1";

    fn claude() -> SignIn {
        let mut s = SignIn::new("claude", "1").unwrap();
        s.receive("Opening browser to sign in\u{2026}");
        assert_eq!(s.step(), &Step::Starts);
        s.receive("If the browser didn't open, visit:");
        s.receive(PAGE);
        s
    }

    /// WHEN the browser is done THEN the program ends well and nobody typed a thing.
    #[test]
    fn claude_code_waits_for_its_browser_and_is_done() {
        let mut s = claude();
        assert_eq!((s.step(), s.link()), (&Step::Waits, Some(PAGE)));
        assert_eq!(s.take_open(), None, "it opens the page itself");
        s.ended(true, "ended");
        assert_eq!(s.step(), &Step::Done);
        assert!(s.take_out().is_empty());
    }

    #[test]
    fn a_code_goes_to_the_program_once() {
        let mut s = claude();
        assert!(!s.code("  "));
        assert!(!s.code("a\nb"), "that would be two lines");
        assert!(s.code(" c1#s1 "));
        assert_eq!((s.take_out(), s.step()), (vec!["c1#s1".to_owned()], &Step::Checks));
        assert!(!s.code("again"));
        s.ended(false, "exited with code 1: Couldn't log in: see https://x.test/?a=1 now");
        assert_eq!(s.step(), &Step::Failed("Couldn't log in: see now".into()));
    }

    #[test]
    fn codex_names_its_page_and_says_when_it_is_done() {
        let mut s = SignIn::new("codex", "1").unwrap();
        assert_eq!(s.take_out().len(), 1);
        s.receive(r#"{"id":1,"result":{}}"#);
        assert!(s.take_out()[1].contains("account/login/start"));
        let link = "https://auth.openai.com/oauth/authorize?x=1";
        s.receive(&json!({"id": 3, "result": {"authUrl": link, "loginId": "l"}}).to_string());
        assert_eq!(s.take_open().as_deref(), Some(link));
        assert_eq!((s.take_open(), s.takes_code()), (None, false));
        let done = |ok: bool| json!({"method": "account/login/completed", "params": {"success": ok, "error": "No"}});
        let mut other = SignIn::new("codex", "1").unwrap();
        other.receive(&done(false).to_string());
        assert_eq!(other.step(), &Step::Failed("No".into()));
        s.receive(&done(true).to_string());
        s.ended(false, "was stopped");
        assert_eq!(s.step(), &Step::Done);
    }

    /// WHEN a program names a page of somebody else's THEN it is not one to sign in on.
    #[test]
    fn only_the_agents_own_page_is_opened() {
        for bad in [
            "http://claude.ai/oauth",
            "https://claude.ai.evil.test/oauth",
            "https://claude.ai@evil.test/",
            "https://claude.ai:1/",
            "https://evil.test/claude.ai",
            "https://auth.openai.com/",
        ] {
            assert_eq!(page(Way::Claude, bad), None, "{bad}");
        }
        assert!(!has("opencode") && SignIn::new("gemini", "1").is_none());
    }
}
