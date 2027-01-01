//! Which pages there are, whoever wrote them: every page an agent wrote into an answer, with its
//! versions, who wrote it and where, and what the user made of it. The pages themselves are files
//! of their own ([`crate::page::file_name`]) in [`FOLDER`]; what is known of them is one list,
//! [`INDEX`], beside that folder and not in it: whatever lies in it can be asked for by a page.
//!
//! The same page is one title in one conversation: an agent that changes a page writes it again
//! whole. Two of one title in one answer are two pages. A version is told by its file, whose name
//! is made of what is in it, so a conversation that is read again adds nothing.
//!
//! No IO here: the app reads and writes the disk (`page_store`).

use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use trunkr_core::own_page::version_words;

use crate::model::{Kind, Thread, id_ok, line, prefix};
use crate::page;
use crate::text::{Block, Source, parse};

/// The pages' folder, below the data folder.
pub const FOLDER: &str = "chat-pages";
/// What is known of them, beside it.
pub const INDEX: &str = "chat-pages.json";
/// A list that is larger is none of the app's.
pub const MAX_INDEX: u64 = 16 << 20;
/// A page nobody has seen for so long goes, but for one that is kept; the conversation writes it
/// again. In ms.
pub const OLD: u64 = 30 * 24 * 60 * 60 * 1000;
/// So many versions of one page are known; the oldest go.
pub const VERSIONS: usize = 50;
/// So many pages that are not kept, and so many bytes of them; those not seen for longest go.
pub const MOST: usize = 1000;
pub const BYTES: u64 = 256 << 20;
/// A conversation nobody knew yet as it wrote a page is known this much later at most, in ms.
const TALK_KNOWN: u64 = 60 * 60 * 1000;
/// So many versions the user took away are remembered, so no conversation brings them back.
const GONE: usize = 5000;
const FORMAT: u64 = 1;
const MAX_TITLE: usize = 200;
const MAX_FOLDER: usize = 4096;

/// Who writes a page, and where.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Writer {
    /// The agent by its id in the catalog.
    pub agent: String,
    /// Its conversation, as far as it is known.
    pub conversation: Option<String>,
    /// The folder it works in.
    pub folder: String,
}

/// A page as it stands in an answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Written {
    /// Which of the answer's blocks it is.
    pub block: usize,
    pub title: String,
    /// The how manieth of its title in the answer, from 0.
    pub nth: usize,
    pub html: String,
    /// Unix ms; `None` where nobody said.
    pub at: Option<u64>,
}

impl Written {
    /// The name of its file.
    pub fn file(&self) -> String {
        page::file_name(&self.title, &self.html)
    }

    /// The same as what [`Pages::note`] takes, without its words.
    pub fn told(&self) -> Told {
        let Written { title, nth, at, .. } = self;
        Told { title: title.clone(), nth: *nth, file: self.file(), at: *at }
    }
}

/// What is told of a page that was written: all but its words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Told {
    pub title: String,
    pub nth: usize,
    pub file: String,
    pub at: Option<u64>,
}

/// The pages `text` has in it, whole ones only: one that breaks off is none, nor is a file the agent
/// names.
pub fn written_in(text: &str, at: Option<u64>) -> Vec<Written> {
    if page::count(text) == 0 {
        return Vec::new();
    }
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut all = Vec::new();
    for (block, it) in parse(text).into_iter().enumerate() {
        let Block::Page { title, what: Source::Html(html), open: false, .. } = it else { continue };
        let count = seen.entry(key_of(&title)).or_default();
        let nth = std::mem::replace(count, *count + 1);
        all.push(Written { block, title, nth, html, at });
    }
    all
}

/// The last entry of `thread` that has the page in `file`.
pub fn entry_with(thread: &Thread, file: &str) -> Option<u64> {
    let has = |text: &str| written_in(text, None).iter().any(|page| page.file() == file);
    let mut all = thread.entries().iter().rev();
    all.find(|e| matches!(&e.kind, Kind::Text { text, .. } if has(text))).map(|e| e.id)
}

/// What two titles of one page have in common: a model likes to write the version behind it.
pub(crate) fn key_of(title: &str) -> String {
    let title = title.to_lowercase();
    let mut words: Vec<&str> = title.split_whitespace().collect();
    let number = |word: &str| !word.is_empty() && word.bytes().all(|b| b.is_ascii_digit());
    let bare = |word: &str| word.trim_matches(['(', ')']).to_owned();
    match words[..] {
        [_, .., last] if bare(last).strip_prefix('v').is_some_and(number) => {
            words.truncate(words.len() - 1)
        }
        [_, .., word, last] if bare(word) == "version" && number(&bare(last)) => {
            words.truncate(words.len() - 2);
        }
        _ => {}
    }
    words.join(" ")
}

fn hash(parts: &[&str]) -> String {
    let sum = Sha256::digest(parts.join("\0").as_bytes());
    sum.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// What tells a page from every other one.
fn id_of(writer: &Writer, told: &Told) -> String {
    // Without a conversation the folder has to do.
    let talk = writer.conversation.as_ref().map_or(("in", &writer.folder), |id| ("of", id));
    let nth = told.nth.to_string();
    // One without a title of its own is no other's next version.
    let own = if told.title == page::UNTITLED { told.file.as_str() } else { "" };
    hash(&[&writer.agent, talk.0, talk.1, &key_of(&told.title), &nth, own])
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    /// The name of its file in [`FOLDER`].
    pub file: String,
    /// When it was written, in Unix ms.
    pub at: u64,
    /// So many times its agent had written the page by then. That is what the agent counts: a version
    /// it wrote twice is one here. 0: nobody knows.
    pub count: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Page {
    /// Letters and digits; it stays as long as the page.
    pub id: String,
    /// Empty where nobody knows: a file that is in no list.
    pub agent: String,
    pub conversation: Option<String>,
    /// Where the agent worked; it may be empty.
    pub folder: String,
    /// What the agent called it last.
    title: String,
    /// What the user calls it.
    named: Option<String>,
    /// It never goes by itself.
    pub kept: bool,
    /// The oldest first; never empty.
    versions: Vec<Version>,
}

impl Page {
    /// The page `told` by `writer` as one that is in no list: its id is the one it would have there.
    pub fn unlisted(writer: &Writer, told: &Told) -> Page {
        Page {
            id: id_of(writer, told),
            agent: writer.agent.clone(),
            conversation: writer.conversation.clone(),
            folder: writer.folder.clone(),
            title: title_of(&told.title),
            named: None,
            kept: false,
            versions: vec![Version {
                file: told.file.clone(),
                at: told.at.unwrap_or_default(),
                count: 0,
            }],
        }
    }

    /// What it is called: the user's word before the agent's.
    pub fn name(&self) -> &str {
        self.named.as_deref().unwrap_or(&self.title)
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn versions(&self) -> &[Version] {
        &self.versions
    }

    pub fn newest(&self) -> &Version {
        self.versions.last().expect("a page has a version")
    }

    /// The place of the version in `file`, from 1.
    pub fn number_of(&self, file: &str) -> Option<usize> {
        self.versions.iter().position(|v| v.file == file).map(|at| at + 1)
    }

    /// What its agent is told version `number` by, as far as that is known.
    pub fn words_for(&self, number: usize) -> Option<String> {
        let version = self.versions.get(number.checked_sub(1)?).filter(|one| one.count > 0)?;
        Some(version_words(number, version.count, self.newest().count))
    }

    /// The version `by` steps from the one in `file`.
    pub fn step(&self, file: &str, by: isize) -> Option<&Version> {
        let at = self.number_of(file)?.checked_add_signed(by)?.checked_sub(1)?;
        self.versions.get(at)
    }

    fn has(&self, file: &str) -> bool {
        self.versions.iter().any(|v| v.file == file)
    }

    fn json(&self) -> Value {
        let version = |(i, v): (usize, &Version)| {
            let mut version = json!({"file": v.file, "at": v.at});
            if v.count != i + 1 {
                version["count"] = json!(v.count);
            }
            version
        };
        let versions = self.versions.iter().enumerate().map(version);
        let mut all = json!({
            "id": self.id,
            "agent": self.agent,
            "folder": self.folder,
            "title": self.title,
            "versions": versions.collect::<Vec<_>>(),
        });
        for (key, value) in [("conversation", &self.conversation), ("name", &self.named)] {
            if let Some(value) = value {
                all[key] = json!(value);
            }
        }
        if self.kept {
            all["kept"] = json!(true);
        }
        all
    }

    /// `None`: it is no page, or has no version that may be a file's name.
    fn read(v: &Value) -> Option<Page> {
        let text = |key: &str| v.get(key).and_then(Value::as_str);
        let version = |v: &Value| {
            let file = v.get("file")?.as_str().filter(|file| page::is_file_name(file))?;
            let count = v.get("count").and_then(Value::as_u64).unwrap_or_default();
            let count = usize::try_from(count).unwrap_or_default();
            Some(Version { file: file.to_owned(), at: v.get("at")?.as_u64()?, count })
        };
        let mut versions: Vec<_> =
            v.get("versions")?.as_array()?.iter().filter_map(version).collect();
        in_order(&mut versions);
        let id = text("id").filter(|id| is_id(id))?;
        let title = |key| text(key).map(title_of).filter(|title| !title.is_empty());
        (!versions.is_empty()).then(|| Page {
            id: id.to_owned(),
            agent: line(text("agent").unwrap_or_default()),
            conversation: text("conversation").filter(|id| id_ok(id)).map(str::to_owned),
            folder: prefix(text("folder").unwrap_or_default(), MAX_FOLDER).to_owned(),
            title: title("title").unwrap_or_else(|| page::UNTITLED.into()),
            named: title("name"),
            kept: v.get("kept") == Some(&json!(true)),
            versions,
        })
    }
}

/// Each of `versions` was written after the one before it.
fn in_order(versions: &mut [Version]) {
    let mut before = 0_usize;
    for version in versions {
        version.count = version.count.max(before.saturating_add(1));
        before = version.count;
    }
}

fn is_id(id: &str) -> bool {
    (1..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn title_of(title: &str) -> String {
    prefix(&line(title), MAX_TITLE).to_owned()
}

/// A file as the folder has it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub file: String,
    /// When it was last shown, in Unix ms.
    pub used: u64,
    pub size: u64,
}

/// What came of what was told.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct News {
    /// The pages that are new or have another newest version, by their ids.
    pub pages: Vec<String>,
    /// The list is another one, and to be written.
    pub changed: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Pages {
    all: Vec<Page>,
    /// The sums of the versions the user took away, the oldest first.
    gone: Vec<String>,
}

impl Pages {
    /// The list as it was written, and whether all of it reads: what is no page is left out, and its
    /// file one of those the app looks for then ([`Pages::unknown`]). `None`: that is no list.
    pub fn read(text: &str) -> Option<(Pages, bool)> {
        let all: Value = serde_json::from_str(text).ok()?;
        let list = |key: &str| all.get(key).and_then(Value::as_array);
        let mut ids = HashSet::new();
        let told = list("pages")?;
        let pages = told.iter().filter_map(Page::read);
        let pages: Vec<Page> = pages.filter(|page| ids.insert(page.id.clone())).collect();
        let whole = pages.len() == told.len();
        let sums = list("gone").into_iter().flatten().filter_map(Value::as_str);
        let gone = sums.filter(|sum| is_id(sum)).take(GONE).map(str::to_owned).collect();
        Some((Pages { all: pages, gone }, whole))
    }

    pub fn to_json(&self) -> String {
        let pages: Vec<Value> = self.all.iter().map(Page::json).collect();
        json!({"version": FORMAT, "pages": pages, "gone": self.gone}).to_string()
    }

    /// All of them, the one written last first.
    pub fn all(&self) -> Vec<&Page> {
        let mut all: Vec<&Page> = self.all.iter().collect();
        all.sort_by_key(|page| std::cmp::Reverse(page.newest().at));
        all
    }

    pub fn is_empty(&self) -> bool {
        self.all.is_empty()
    }

    pub fn page(&self, id: &str) -> Option<&Page> {
        self.all.iter().find(|page| page.id == id)
    }

    fn page_mut(&mut self, id: &str) -> Option<&mut Page> {
        self.all.iter_mut().find(|page| page.id == id)
    }

    /// The page of conversation `talk` with the version in `file`, else any that has it: the same
    /// words may stand in two conversations.
    pub fn with_file(&self, file: &str, talk: Option<&str>) -> Option<&Page> {
        let mut has = self.all.iter().filter(|page| page.has(file));
        let its = has.clone().find(|page| talk.is_some() && page.conversation.as_deref() == talk);
        its.or_else(|| has.next())
    }

    /// The page whose next version `told` is, where it was written a moment before anybody knew the
    /// conversation of `writer`: an agent in a terminal can be that quick.
    fn of_no_talk(&self, writer: &Writer, told: &Told, now: u64) -> Option<Page> {
        writer.conversation.as_ref()?;
        let nameless = Writer { conversation: None, ..writer.clone() };
        let page = self.page(&id_of(&nameless, told))?;
        (now.saturating_sub(page.newest().at) < TALK_KNOWN).then(|| page.clone())
    }

    /// `writer` has written `told`, in this order: from one answer, or all of a conversation that is
    /// read again. `now` is for what has no time.
    pub fn note(&mut self, writer: &Writer, told: &[Told], now: u64) -> News {
        let mut order: Vec<(String, Vec<(usize, &Told)>)> = Vec::new();
        let mut times: HashMap<String, usize> = HashMap::new();
        for one in told.iter().filter(|one| page::is_file_name(&one.file)) {
            let id = id_of(writer, one);
            let count = times.entry(id.clone()).or_default();
            *count += 1;
            if self.is_gone(&one.file) {
                continue;
            }
            let of = match order.iter().position(|(its, _)| *its == id) {
                Some(at) => &mut order[at].1,
                None => {
                    order.push((id, Vec::new()));
                    &mut order.last_mut().expect("it was put there").1
                }
            };
            // Written once more it is the newest again.
            of.retain(|(_, before)| before.file != one.file);
            of.push((*count, one));
        }
        let mut news = News::default();
        for (id, told) in order {
            let (_, last) = *told.last().expect("each has one");
            let was = self.page(&id).cloned();
            let nameless = self.of_no_talk(writer, last, now).filter(|_| was.is_none());
            let moved = nameless.as_ref().map(|page| page.id.clone());
            let mut page = was.clone().or(nameless).unwrap_or_else(|| Page {
                id: id.clone(),
                agent: writer.agent.clone(),
                conversation: writer.conversation.clone(),
                folder: String::new(),
                title: String::new(),
                named: None,
                kept: false,
                versions: Vec::new(),
            });
            (page.id, page.conversation) = (id.clone(), writer.conversation.clone());
            let newest = page.versions.last().map(|v| v.file.clone());
            let mut versions: Vec<Version> = Vec::new();
            for (times, one) in told {
                let known = page.versions.iter().position(|v| v.file == one.file);
                let known = known.map(|at| page.versions.remove(at));
                // Of what is read again the first word holds: some agents name the time of now then.
                let again = one.file == last.file && newest.as_ref() != Some(&one.file);
                let count = known.as_ref().map_or(times, |known| known.count.max(times));
                let at = match known {
                    Some(known) if !again => known.at,
                    Some(known) => one.at.unwrap_or(now).max(known.at),
                    None => one.at.unwrap_or(now),
                };
                versions.push(Version { file: one.file.clone(), at, count });
            }
            page.versions.append(&mut versions);
            in_order(&mut page.versions);
            let over = page.versions.len().saturating_sub(VERSIONS);
            let old: Vec<Version> = page.versions.drain(..over).collect();
            self.forget(&old);
            page.title = title_of(&last.title);
            page.folder = prefix(&writer.folder, MAX_FOLDER).to_owned();
            // What nobody knew the writer of is found.
            let count = self.all.len();
            self.all.retain(|other| Some(&other.id) != moved.as_ref());
            self.all.retain(|other| {
                let unknown = other.agent.is_empty() && other.id != id;
                let is = unknown && page.has(&other.newest().file);
                if is {
                    page.kept |= other.kept;
                    page.named = page.named.take().or_else(|| other.named.clone());
                }
                !is
            });
            news.changed |= was.as_ref() != Some(&page) || self.all.len() != count;
            if was.as_ref() == Some(&page) {
                continue;
            }
            if newest.as_ref() != Some(&page.newest().file) {
                news.pages.push(id.clone());
            }
            match self.page_mut(&id) {
                Some(its) => *its = page,
                None => self.all.push(page),
            }
        }
        news
    }

    /// The folders the agents worked in are called as `now` says. `false`: there is nothing to change.
    pub fn move_folders(&mut self, now: impl Fn(&str) -> String) -> bool {
        let mut changed = false;
        for page in &mut self.all {
            let folder = now(&page.folder);
            changed |= folder != page.folder;
            page.folder = prefix(&folder, MAX_FOLDER).to_owned();
        }
        changed
    }

    /// Whether it stays for good. `false`: there is nothing to change.
    pub fn keep(&mut self, id: &str, kept: bool) -> bool {
        self.page_mut(id).is_some_and(|page| std::mem::replace(&mut page.kept, kept) != kept)
    }

    /// What the user calls it; nothing gives it the agent's title back. One that has a name of the
    /// user's is kept.
    pub fn rename(&mut self, id: &str, name: &str) -> bool {
        let Some(page) = self.page_mut(id) else { return false };
        let name = Some(title_of(name)).filter(|name| !name.is_empty() && *name != page.title);
        let before = page.clone();
        page.kept |= name.is_some();
        page.named = name;
        *page != before
    }

    /// Takes the page away: for [`Pages::put_back`], as long as the user may want it back. Its files
    /// go with the next [`Pages::sweep`], and no conversation brings its versions back.
    pub fn remove(&mut self, id: &str) -> Option<Page> {
        let page = self.all.remove(self.all.iter().position(|page| page.id == id)?);
        self.forget(&page.versions);
        Some(page)
    }

    /// No conversation brings `versions` back.
    fn forget(&mut self, versions: &[Version]) {
        let sums = versions.iter().filter_map(|v| page::sum_in(&v.file));
        self.gone.extend(sums.map(str::to_owned));
        let over = self.gone.len().saturating_sub(GONE);
        self.gone.drain(..over);
    }

    pub fn put_back(&mut self, mut page: Page) {
        self.gone.retain(|sum| !page.versions.iter().any(|v| page::sum_in(&v.file) == Some(sum)));
        // One that was written meanwhile is newer.
        if let Some(at) = self.all.iter().position(|its| its.id == page.id) {
            let since = self.all.remove(at);
            page.versions.retain(|v| !since.has(&v.file));
            page.versions.extend(since.versions);
            page.title = since.title;
        }
        self.all.push(page);
    }

    fn is_gone(&self, file: &str) -> bool {
        page::sum_in(file).is_none_or(|sum| self.gone.iter().any(|gone| gone == sum))
    }

    /// Those of `files` that are not in the list, for the app to look into where there was none yet, or
    /// where it was damaged. With a good list they are what is no page of an answer: one that broke
    /// off, one of a subagent.
    pub fn unknown<'a>(&self, files: &'a [Found]) -> Vec<&'a Found> {
        let known: HashSet<&str> =
            self.all.iter().flat_map(|page| &page.versions).map(|v| v.file.as_str()).collect();
        let lost = |f: &&Found| page::is_file_name(&f.file) && !known.contains(f.file.as_str());
        files.iter().filter(lost).filter(|f| !self.is_gone(&f.file)).collect()
    }

    /// The page in `file`, called `title` there, whose writer nobody knows, until its conversation is
    /// read again.
    pub fn adopt(&mut self, file: &Found, title: &str) {
        let Some(sum) = page::sum_in(&file.file) else { return };
        let id = format!("file{sum}");
        if self.page(&id).is_some() {
            return;
        }
        let title = title_of(title);
        self.all.push(Page {
            id,
            agent: String::new(),
            conversation: None,
            folder: String::new(),
            title: if title.is_empty() { page::UNTITLED.into() } else { title },
            named: None,
            kept: false,
            versions: vec![Version { file: file.file.clone(), at: file.used, count: 1 }],
        });
    }

    /// Brings the list and the folder's `files` together: a version whose file is not there goes,
    /// and what nobody has seen for long or what is too much. Which of the files are to go, those in
    /// no list by their age alone, and whether the list is another one.
    pub fn sweep(&mut self, files: &[Found], now: u64) -> (Vec<Found>, bool) {
        let there: HashMap<&str, &Found> = files.iter().map(|f| (f.file.as_str(), f)).collect();
        let before = self.all.clone();
        for page in &mut self.all {
            page.versions.retain(|v| there.contains_key(v.file.as_str()));
        }
        self.all.retain(|page| !page.versions.is_empty());
        let of = |page: &Page| {
            let its = page.versions.iter().filter_map(|v| there.get(v.file.as_str()));
            its.fold((0, 0), |(used, size), f| (f.used.max(used), f.size + size))
        };
        let mut loose: Vec<(u64, u64, String)> = self
            .all
            .iter()
            .filter(|page| !page.kept)
            .map(|page| {
                let (used, size) = of(page);
                (used, size, page.id.clone())
            })
            .collect();
        loose.sort_by_key(|(used, ..)| std::cmp::Reverse(*used));
        let (mut count, mut bytes) = (0, 0);
        let mut goes = HashSet::new();
        for (used, size, id) in loose {
            count += 1;
            bytes += size;
            if now.saturating_sub(used) > OLD || count > MOST || bytes > BYTES {
                goes.insert(id);
            }
        }
        self.all.retain(|page| !goes.contains(&page.id));
        fn names(pages: &[Page]) -> HashSet<&str> {
            pages.iter().flat_map(|page| &page.versions).map(|v| v.file.as_str()).collect()
        }
        let (was, stays) = (names(&before), names(&self.all));
        let goes = |f: &&Found| {
            let name = f.file.as_str();
            let old = now.saturating_sub(f.used) > OLD;
            // The user may have put something there.
            let ours = page::is_file_name(name) && !stays.contains(name);
            ours && (old || was.contains(name) || self.is_gone(name))
        };
        let gone = files.iter().filter(goes).cloned().collect();
        (gone, self.all != before)
    }
}

#[cfg(test)]
mod tests;
