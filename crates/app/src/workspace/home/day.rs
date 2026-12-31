//! The days of the agents on Home: today over the calendar, a day picked in the calendar unfolded
//! under it, so that the calendar stays where it is. A lane for each conversation of Claude Code and
//! Codex, a stroke for each turn, amber where the agent waited for the user, and what the day comes
//! to. A lane leads into its conversation: to the pane that has it, else on with it in a new tab.
//!
//! What the agents wrote down is read off the UI thread while Home shows, as it comes up and a moment
//! after an agent changes its state (`trunkr_pulse::day`). A permission that was asked for stands in
//! no file of theirs: the app notes how long that took ([`Workspace::note_wait`]). After the user was
//! away for a while the stretch is shaded, and what was done in it is the first line of the page, until
//! Home comes up again.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{Local, NaiveDate, TimeZone};
use gpui::{AnyElement, App, Context, Div, Global, SharedString, Task, div, prelude::*, px};
use trunkr_config::atomic::write_atomic;
use trunkr_core::agents::find;
use trunkr_core::chrome::{ChromeTheme, Rgba, tokens};
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::layout::{PaneId, leaf_id};
use trunkr_core::path_links::is_network_path;
use trunkr_core::picker::label_from_cwd;
use trunkr_core::sftp::visible_name;
use trunkr_pulse::agent_session::Thread;
use trunkr_pulse::day::band::{self, Stroke, Sum};
use trunkr_pulse::day::{Lane, Reader, Span, Turn, Waits, joined};
use trunkr_pulse::earlier::Talk;
use trunkr_pulse::state::AgentState;
use trunkr_pulse::usage::days::agent_time;
use trunkr_ui::{Button, ButtonVariant, HoverLook, Tip, hovering, hsla, mono_ms};

use super::super::Workspace;
use super::super::sidebar::BUTTON;
use super::{CLEAR, Home, calendar, section_title};
use crate::icons::{self, PaneMark, icon};

/// The app's note of the agents' waits, in the data folder: device-local, never synced.
const FILE: &str = "agent-waits.jsonl";
const SAVE_AFTER: Duration = Duration::from_secs(2);
/// So long after an agent's state changed the day is read again: it writes its rows a moment later.
const READ_AFTER: Duration = Duration::from_secs(2);
/// The days that are drawn at once when they are picked again.
const KEPT: usize = 12;
/// So many lanes stand there until the user asks for the rest.
const LANES: usize = 6;
const LANE: f32 = 26.0;
const STROKE: f32 = 10.0;
/// The hours over the lanes.
const HOURS: f32 = 18.0;
/// Whose lane it is, and the same in a page narrower than `NARROW`.
const NAME: f32 = 200.0;
const NAME_NARROW: f32 = 132.0;
pub(super) const NARROW: f32 = 560.0;
/// Between the names and the lanes.
const NAME_GAP: f32 = 12.0;
/// From here on the user was away, and so long after they came back that shows.
const AWAY_MS: u64 = 10 * 60_000;
const BACK_MS: u64 = 60 * 60_000;
const CLOSE_TIP: &str = "Close the day and show every project again (Esc)";
/// How wide the names stand in a page `width` wide.
pub(super) fn name_width(width: f32) -> f32 {
    if width < NARROW { NAME_NARROW } else { NAME }
}

/// A state this soon after a turn's end is that turn's.
const NEAR: u64 = 10_000;

/// A conversation's day as it was read, and whether the folder it was in is there.
type Read = (Lane, bool);

/// What all windows know of the days.
pub(in crate::workspace) struct Days {
    reader: Arc<Mutex<Reader>>,
    read: HashMap<NaiveDate, Rc<Vec<Read>>>,
    waits: Waits,
    file: Option<PathBuf>,
    /// The waits changed since they were written.
    changed: bool,
    saving: Task<()>,
    /// Since when no window of the app is in front.
    gone: Option<u64>,
    away: Option<Away>,
    #[cfg(test)]
    pub(super) homes: Vec<trunkr_pulse::earlier::Home>,
}

/// The last time the user was away.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Away {
    span: Span,
    /// What the agents did meanwhile, once that is read.
    sum: Option<Sum>,
    /// Home has said so.
    told: bool,
}

impl Away {
    fn over(from: u64, to: u64) -> Self {
        Away { span: Span { from, to }, sum: None, told: false }
    }
}

impl Global for Days {}

fn days(cx: &mut App) -> &mut Days {
    if !cx.has_global::<Days>() {
        let file = crate::config::data_dir(cx).map(|folder| folder.join(FILE));
        let text = file.as_ref().and_then(|file| std::fs::read(file).ok()).unwrap_or_default();
        cx.set_global(Days {
            reader: Arc::default(),
            read: HashMap::new(),
            waits: Waits::parse(&String::from_utf8_lossy(&text)),
            file,
            changed: false,
            saving: Task::ready(()),
            gone: None,
            away: away_for_a_look(),
            #[cfg(test)]
            homes: Vec::new(),
        });
        cx.on_app_quit(|cx| {
            if let Some(unsaved) = days(cx).unsaved() {
                save(unsaved);
            }
            std::future::ready(())
        })
        .detach();
    }
    cx.global_mut::<Days>()
}

impl Days {
    fn unsaved(&mut self) -> Option<(PathBuf, String)> {
        let file = self.file.clone()?;
        std::mem::take(&mut self.changed).then(|| (file, self.waits.to_text()))
    }

    /// Whether a window of the app is in front (`here`) at `now` (ms since the epoch); `true`: the
    /// user is back from a while away.
    fn presence(&mut self, here: bool, now: u64) -> bool {
        if !here {
            self.gone.get_or_insert(now);
            return false;
        }
        let Some(from) = self.gone.take().filter(|from| now.saturating_sub(*from) >= AWAY_MS)
        else {
            return false;
        };
        self.away = Some(Away::over(from, now));
        true
    }

    /// The last time away while it is still of interest at `now`.
    fn away_at(&self, now: u64) -> Option<Away> {
        self.away.filter(|away| now.saturating_sub(away.span.to) < BACK_MS)
    }
}

/// A debug build can be started as if the user had been away for `TRUNKR_AWAY` minutes, to look at that.
fn away_for_a_look() -> Option<Away> {
    let minutes = std::env::var("TRUNKR_AWAY").ok().filter(|_| cfg!(debug_assertions))?;
    let (now, long) = (epoch_now_ms(), minutes.parse::<u64>().ok()? * 60_000);
    Some(Away::over(now.saturating_sub(long), now))
}

fn save((file, text): (PathBuf, String)) {
    if let Err(e) = write_atomic(&file, text.as_bytes()) {
        log::error!("{FILE} not saved: {e}");
    }
}

/// What a Home knows of the days it shows.
#[derive(Default)]
pub(super) struct Shows {
    reading: Option<Task<()>>,
    /// Something changed while they were read.
    again: bool,
    soon: Option<Task<()>>,
    /// Every lane of today shows, and every one of the unfolded day.
    all: [bool; 2],
    /// The rows of the unfolded day as it was drawn last: the next one keeps the room while it is read.
    rows: std::cell::Cell<usize>,
}

/// Today over the calendar, or a day unfolded under it.
#[derive(Clone, Copy)]
struct Band {
    date: NaiveDate,
    unfolded: bool,
}

impl Band {
    /// What a part of it is called.
    fn name(self, part: impl std::fmt::Display) -> String {
        format!("home-{}{part}", if self.unfolded { "past" } else { "day" })
    }

    /// The number of a part `n`, which is another one in the other band.
    fn id(self, n: usize) -> usize {
        usize::from(self.unfolded) << 40 | n
    }
}

/// Where the lanes stand in the band: the time across them, the width of the names, and of the lanes.
#[derive(Clone, Copy)]
struct Place {
    scale: Span,
    name: f32,
    track: f32,
}

/// A lane as it stands there.
struct Shown {
    name: SharedString,
    folder: String,
    icon: PaneMark,
    turns: Vec<Turn>,
    waits: Vec<Span>,
    /// The pane that has the conversation.
    pane: Option<PaneId>,
    /// Its agent is in its last turn.
    runs: bool,
    talk: Talk,
    there: bool,
}

impl Shown {
    /// The order of the lanes: whoever is at work, then what was done last.
    fn order(&self) -> (bool, std::cmp::Reverse<u64>, u64) {
        let (first, last) = (self.turns.first(), self.turns.last());
        let from = first.map_or(0, |turn| turn.span.from);
        let to = last.map_or(0, |turn| turn.span.to);
        (!self.runs, std::cmp::Reverse(if self.runs { 0 } else { to }), from)
    }
}

impl Workspace {
    /// The agent of pane `id`, in conversation `thread`, waits for the user no more: it did since
    /// `since` (`mono_ms`).
    pub(in crate::workspace) fn note_wait(&self, thread: Thread, since: i64, cx: &mut App) {
        let (now, long) = (epoch_now_ms(), (mono_ms() as i64 - since).max(0) as u64);
        if !days(cx).waits.add(thread, Span { from: now.saturating_sub(long), to: now }) {
            return;
        }
        let saving = cx.spawn(async move |cx| {
            cx.background_executor().timer(SAVE_AFTER).await;
            if let Some(unsaved) = cx.update(|cx| days(cx).unsaved()) {
                // Apart from this task: a change while it writes must not end it.
                cx.background_executor().spawn(async move { save(unsaved) }).detach();
            }
        });
        let days = days(cx);
        (days.changed, days.saving) = (true, saving);
    }

    /// Looks whether the user is there: once in a while, and as the window comes to the front.
    pub(in crate::workspace) fn note_presence(&self, cx: &mut Context<Self>) {
        let here = cx.active_window().is_some() && crate::global_key::app_in_front();
        if days(cx).presence(here, epoch_now_ms()) {
            self.day_goes_on(cx);
        }
    }

    /// The last words of the agent of pane `id`, which is done, as far as its day was read since.
    pub(super) fn said_today(&self, id: PaneId, cx: &App) -> Option<String> {
        let thread = self.panes.get(&id)?.agent.remembered.as_ref()?;
        let lanes = cx.try_global::<Days>()?.read.get(&Local::now().date_naive())?;
        let (lane, _) = lanes.iter().find(|(lane, _)| lane.talk.log.thread == *thread)?;
        let done = epoch_now_ms().saturating_sub(self.held_ms(id, mono_ms())?);
        let said = lane.turns.last().is_some_and(|turn| turn.span.to + NEAR >= done);
        lane.said.clone().filter(|_| said)
    }

    /// An agent's state changed: Home's day has more by now.
    pub(in crate::workspace) fn day_goes_on(&self, cx: &mut Context<Self>) {
        if self.on_home() {
            self.home.update(cx, |home, cx| home.read_soon(cx));
        }
    }
}

/// `days` of the conversations in `homes`; what was done in `away`, too.
fn read(
    reader: &Mutex<Reader>,
    homes: &[trunkr_pulse::earlier::Home],
    days: &[Span],
    away: Option<Span>,
    waits: &Waits,
) -> (Vec<Vec<Read>>, Option<Sum>) {
    let never = AtomicBool::new(false);
    let mut reader = reader.lock().unwrap_or_else(|e| e.into_inner());
    let days: Vec<Vec<Lane>> =
        days.iter().map(|day| reader.day(homes, *day, &never).unwrap_or_default()).collect();
    let sum = away.and_then(|away| {
        let mut lanes = reader.day(homes, away, &never)?;
        for lane in &mut lanes {
            lane.waits.extend(waits.of(&lane.talk.log.thread, away));
        }
        Some(Sum::of(lanes.iter().map(|lane| (&*lane.turns, &*lane.waits)), away))
    });
    let there = |lane: Lane| {
        let folder = &lane.talk.folder;
        // A network path is never looked at: it counts as there.
        let there = is_network_path(folder) || Path::new(folder).is_dir();
        (lane, there)
    };
    (days.into_iter().map(|lanes| lanes.into_iter().map(there).collect()).collect(), sum)
}

/// "14:05", on the user's clock.
fn clock(at: u64) -> String {
    let at = Local.timestamp_millis_opt(at as i64).single();
    at.map_or_else(String::new, |at| at.format("%H:%M").to_string())
}

fn from_to(span: Span) -> String {
    let long = agent_time(span.ms() as f64);
    match (clock(span.from), clock(span.to)) {
        (from, to) if from == to => format!("{from}, {long}"),
        (from, to) => format!("{from} to {to}, {long}"),
    }
}

fn counted(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// What a stroke says of the turns it stands for; the last one of a lane that `runs` goes on.
fn says(turns: &[Turn], runs: bool) -> String {
    const NAMED: usize = 5;
    let Some((first, last)) = turns.first().zip(turns.last()) else { return String::new() };
    let asked = turns.iter().filter_map(|turn| turn.asked.as_deref());
    let mut lines: Vec<String> = asked.map(visible_name).collect();
    let more = lines.len().saturating_sub(NAMED);
    lines.truncate(NAMED);
    if more > 0 {
        lines.push(format!("and {more} more"));
    }
    if lines.is_empty() {
        lines.push("It went on by itself".into());
    }
    let span = Span { from: first.span.from, to: last.span.to };
    let long = agent_time(span.ms() as f64);
    let turns = if turns.len() > 1 { format!("{} turns, ", turns.len()) } else { String::new() };
    lines.push(match runs {
        true => format!("{turns}since {}, {long}", clock(span.from)),
        false => format!("{turns}{}", from_to(span)),
    });
    lines.join("\n")
}

impl Home {
    /// The days that show: today, and the unfolded one.
    fn days(&self) -> Vec<NaiveDate> {
        let today = Local::now().date_naive();
        std::iter::once(today).chain(self.picked.filter(|date| *date != today)).collect()
    }

    /// Another day unfolds or folds up, or Home is looked at anew.
    pub(super) fn day_begins(&mut self, cx: &mut Context<Self>) {
        self.shows.all[1] = false;
        if self.picked.is_none() {
            self.shows.rows.set(0);
        }
        // The window may be what brings Home up, and is busy until then.
        self.read_next(cx);
    }

    /// Reads the days once what goes on now is through.
    fn read_next(&self, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        cx.defer(move |cx| _ = this.update(cx, |home, cx| home.read_day(cx)));
    }

    /// Reads the days in a moment.
    fn read_soon(&mut self, cx: &mut Context<Self>) {
        if self.shows.soon.is_some() {
            return;
        }
        self.shows.soon = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(READ_AFTER).await;
            let _ = this.update(cx, |home, cx| {
                home.shows.soon = None;
                home.read_day(cx);
            });
        }));
    }

    fn read_day(&mut self, cx: &mut Context<Self>) {
        if self.shows.reading.is_some() {
            self.shows.again = true;
            return;
        }
        let Some(ws) = self.workspace.upgrade() else { return };
        let dates = self.days();
        let spans: Option<Vec<Span>> = dates.iter().map(|at| band::day_of(*at, &Local)).collect();
        let Some(spans) = spans else { return };
        let homes = ws.read(cx).conversation_homes();
        // Never this computer's own.
        #[cfg(test)]
        let homes = Some(homes).and(Some(days(cx).homes.clone())).unwrap();
        let days = days(cx);
        let away = days.away_at(epoch_now_ms()).map(|away| away.span);
        let (reader, waits) = (days.reader.clone(), days.waits.clone());
        let look = cx
            .background_executor()
            .spawn(async move { read(&reader, &homes, &spans, away, &waits) });
        self.shows.reading = Some(cx.spawn(async move |this, cx| {
            let (read, sum) = look.await;
            let _ = this.update(cx, |home, cx| {
                let days = self::days(cx);
                // Until now it was one line that says that it is read.
                if home.picked.is_some_and(|date| !days.read.contains_key(&date)) {
                    home.glides.seek("past", "calendar");
                }
                if days.read.len() >= KEPT {
                    days.read.retain(|date, _| dates.contains(date));
                }
                days.read.extend(dates.iter().copied().zip(read.into_iter().map(Rc::new)));
                if let Some(was) = days.away.as_mut().filter(|was| Some(was.span) == away) {
                    (was.sum, was.told) = (sum, sum.is_some());
                }
                home.shows.reading = None;
                if std::mem::take(&mut home.shows.again)
                    || home.days().iter().any(|date| !dates.contains(date))
                {
                    home.read_day(cx);
                }
                cx.notify();
            });
        }));
    }

    /// The lanes of `lanes`, those of agents that are at work up to `now`.
    fn shown_lanes(
        ws: &Workspace,
        lanes: &[Read],
        (day, now): (Span, Option<u64>),
        cx: &App,
    ) -> Vec<Shown> {
        let waits = cx.try_global::<Days>().map(|days| &days.waits);
        let shown = |(lane, there): &Read| {
            let thread = &lane.talk.log.thread;
            let pane = ws.pane_in_talk(thread);
            let mut turns = lane.turns.clone();
            turns.sort_by_key(|turn| turn.span.from);
            let mut waited = lane.waits.clone();
            waited.extend(waits.into_iter().flat_map(|waits| waits.of(thread, day)));
            let state = pane.and_then(|id| ws.pane_state(id, cx));
            let at_work = matches!(state, Some(AgentState::Working | AgentState::NeedsYou));
            let now = now.filter(|_| at_work);
            if let (Some(now), Some(id)) = (now, pane) {
                let since = now.saturating_sub(ws.held_ms(id, mono_ms()).unwrap_or(0));
                let since = since.max(day.from);
                match turns.last_mut() {
                    Some(last) if !last.over || last.span.to + NEAR >= since => last.span.to = now,
                    _ => turns.push(Turn::running(Span { from: since, to: now })),
                }
                if state == Some(AgentState::NeedsYou) {
                    waited.push(Span { from: since, to: now });
                }
            }
            let agent = thread.agent.name();
            Shown {
                name: pane.map_or_else(
                    || visible_name(&lane.talk.title).into(),
                    |id| ws.pane_label(id, cx),
                ),
                folder: visible_name(&label_from_cwd(&lane.talk.folder)),
                icon: match pane {
                    Some(id) => ws.pane_mark(id, cx),
                    None => find(agent)
                        .map_or(PaneMark::Icon(icons::AGENT), |def| PaneMark::Agent(def.id)),
                },
                turns,
                waits: joined(waited),
                pane,
                runs: now.is_some(),
                talk: lane.talk.clone(),
                there: *there,
            }
        };
        let mut shown: Vec<Shown> = lanes.iter().map(shown).collect();
        shown.sort_by_key(Shown::order);
        shown
    }

    /// Today, and the day that is unfolded, `width` wide.
    pub(super) fn render_days(
        &self,
        width: f32,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> [Option<Div>; 2] {
        let today = Local::now().date_naive();
        // Midnight came while Home was up: a day nobody has read yet.
        let known = cx.try_global::<Days>().is_some_and(|days| days.read.contains_key(&today));
        if !known && self.shows.reading.is_none() {
            self.read_next(cx);
        }
        let of_today = self.render_day(Band { date: today, unfolded: false }, width, t, cx);
        // A today with nothing in it has no band that could say it is picked.
        let past = self.picked.filter(|date| *date != today || of_today.is_none());
        let past = past.map(|date| Band { date, unfolded: true });
        [of_today, past.and_then(|band| self.render_day(band, width, t, cx))]
    }

    /// One day; nothing for a today on which nobody did anything yet.
    fn render_day(
        &self,
        band: Band,
        width: f32,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let ws = self.workspace.upgrade()?;
        let Band { date, unfolded } = band;
        let day = band::day_of(date, &Local)?;
        let clock = epoch_now_ms();
        let now = (date == Local::now().date_naive()).then_some(clock);
        let days = cx.try_global::<Days>()?;
        let read = days.read.get(&date).cloned();
        let away = days.away_at(clock).filter(|_| !unfolded);
        let away = away.filter(|away| away.sum.is_some_and(|sum| sum.turns > 0));
        let lanes = read.as_ref().map_or(&[][..], |lanes| lanes);
        let lanes = Self::shown_lanes(ws.read(cx), lanes, (day, now), cx);
        if lanes.is_empty() && !unfolded {
            return None;
        }
        let spans = lanes.iter().flat_map(|lane| lane.turns.iter().map(|turn| turn.span));
        let scale = band::shown(day, spans, now);
        let sum = Sum::of(lanes.iter().map(|lane| (&*lane.turns, &*lane.waits)), day);
        let (narrow, name) = (width < NARROW, name_width(width));
        let at = Place { scale, name, track: (width - name - NAME_GAP).max(80.0) };
        let mut least = 0.0;
        let body = if lanes.is_empty() {
            if read.is_none() {
                least = HOURS + self.shows.rows.get() as f32 * LANE;
            }
            Self::empty_day(read.is_some(), calendar::day(cx, date).is_some(), t)
        } else {
            let shade = away.and_then(|away| away.span.within(scale));
            let shade = shade.filter(|away| away.ms() > 0);
            let mut list = div()
                .relative()
                .flex()
                .flex_col()
                .child(self.ground(at, shade, t))
                .child(div().h(px(HOURS)));
            let folds = lanes.len() > LANES + 1;
            let all = !folds || self.shows.all[usize::from(unfolded)];
            let count = if all { lanes.len() } else { LANES };
            for (i, lane) in lanes.iter().take(count).enumerate() {
                list = list.child(self.lane((band, i), lane, at, t, cx));
            }
            if unfolded {
                self.shows.rows.set(count + usize::from(folds));
            }
            let more = folds.then(|| self.more_lanes(band, lanes.len() - LANES, t, cx));
            list.children(more).into_any_element()
        };
        let keys = if unfolded { &self.past_keys } else { &self.day_keys };
        Some(
            div()
                .debug_selector(move || band.name(""))
                .track_focus(keys)
                .tab_group()
                .tab_index(if unfolded { 5 } else { 3 })
                .flex()
                .flex_col()
                .flex_none()
                .mb(px(tokens::SPACE_XL))
                .child(self.day_title(band, sum, narrow, t, cx))
                .child(div().min_h(px(least)).child(body)),
        )
    }

    /// What an unfolded day says that has no lanes: it is being `read` still, or no conversation of
    /// it is there, though agents did work (`worked`).
    fn empty_day(read: bool, worked: bool, t: &ChromeTheme) -> AnyElement {
        let (says, tip) = match (read, worked) {
            (false, _) => ("Reading the conversations of that day\u{2026}", None),
            (true, true) => (
                "The conversations of that day are gone",
                Some("Claude Code deletes one 30 days after its last use"),
            ),
            (true, false) => ("Nothing from Claude Code or Codex that day", None),
        };
        let note = super::empty_note(says, t);
        let note = div().debug_selector(|| "home-past-empty".into()).child(note);
        match tip {
            Some(tip) => Tip::new("home-past-empty-tip", tip, note).into_any_element(),
            None => note.into_any_element(),
        }
    }

    /// Which day it is and what it comes to; of an unfolded one the ways to the days with work before
    /// and after it, too.
    fn day_title(
        &self,
        band: Band,
        sum: Sum,
        narrow: bool,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let date = band.date;
        let name: SharedString = match (Local::now().date_naive() - date).num_days() {
            0 => "Today".into(),
            1 => "Yesterday".into(),
            _ => date.format("%a %-d %b").to_string().into(),
        };
        let step = |name: &'static str, glyph, tip: &'static str, to: Option<NaiveDate>| {
            let look = trunkr_ui::HoverLook::bg(CLEAR, t.button());
            let colour = if to.is_some() { t.text_dim } else { t.text_faint };
            let button = div()
                .id(name)
                .debug_selector(move || name.into())
                .flex()
                .items_center()
                .justify_center()
                .size(px(BUTTON))
                .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
                .when(to.is_none(), |d| d.opacity(0.4))
                .child(icon(glyph, tokens::ICON).text_color(hsla(colour)));
            let Some(to) = to else { return button.into_any_element() };
            let go = cx.listener(move |this: &mut Self, _: &trunkr_ui::Pressed, _, cx| {
                this.unfold(Some(to), cx)
            });
            let button = hovering(name, button, look).on_press(tokens::RADIUS_XS, go);
            Tip::new((name, 1usize), tip, button).into_any_element()
        };
        let steps = band.unfolded.then(|| {
            let (before, after) = calendar::beside(cx, date);
            div()
                .flex()
                .ml(px(tokens::SPACE_XS))
                .child(step("home-past-before", icons::LEFT, "The day before", before))
                .child(step("home-past-after", icons::RIGHT, "The day after", after))
        });
        let close = (self.picked == Some(date)).then(|| {
            let close = Button::new("home-past-close", "Close").variant(ButtonVariant::Text);
            let close = close.on_press(cx.listener(|this, _, _, cx| this.unfold(None, cx)));
            div()
                .debug_selector(|| "home-past-close".into())
                .flex_none()
                .ml(px(tokens::SPACE_SM))
                .child(Tip::new("home-past-close-tip", CLOSE_TIP, close))
        });
        let mut parts = Vec::new();
        if sum.turns > 0 {
            if !narrow {
                parts.push(counted(sum.agents, "agent", "agents"));
            }
            // A narrow title of an unfolded day has the ways to other days, too.
            if sum.messages > 0 && !(narrow && band.unfolded) {
                parts.push(counted(sum.messages, "message", "messages"));
            }
            parts.push(format!("{} of work", agent_time(sum.worked as f64)));
        }
        let waited = (sum.waited >= 60_000).then(|| {
            let amber = t.state(AgentState::NeedsYou.color());
            let dot = div().size(px(6.0)).rounded(trunkr_ui::rpx(2.0)).bg(hsla(amber));
            let long = agent_time(sum.waited as f64);
            let waited = div().flex().items_center().gap(px(6.0)).child(dot).child(long);
            let waited = waited.debug_selector(move || band.name("-waited"));
            Tip::new(("home-day-waited", band.id(0)), "How long agents waited for you", waited)
                .flex_none()
        });
        section_title(name, None, t).children(steps).children(close).child(div().flex_1()).child(
            div()
                .debug_selector(move || band.name("-sum"))
                .font_weight(gpui::FontWeight::NORMAL)
                .flex()
                .gap(px(tokens::SPACE_MD))
                .text_color(hsla(t.text_dim))
                .child(parts.join(" \u{b7} "))
                .children(waited),
        )
    }

    /// What the agents did while the user was away, first on the page, over the names and the lines of
    /// what goes on now; nothing where they did nothing.
    pub(super) fn render_away(&self, width: f32, t: &ChromeTheme, cx: &App) -> Option<Div> {
        let away = cx.try_global::<Days>()?.away_at(epoch_now_ms())?;
        let sum = away.sum.filter(|sum| sum.turns > 0)?;
        let mut says = vec![
            agent_time(away.span.ms() as f64),
            counted(sum.turns, "turn", "turns"),
            format!("{} of work", agent_time(sum.worked as f64)),
        ];
        if sum.waited >= 60_000 {
            says.push(format!("{} waiting for you", agent_time(sum.waited as f64)));
        }
        let title = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .when(width >= NARROW, |d| d.w(px(NAME - tokens::SPACE_SM)))
            .child(icon(icons::MOON, tokens::ICON).flex_none().text_color(hsla(t.text_dim)))
            .child("While you were away");
        let line = div()
            .debug_selector(|| "home-day-away".into())
            .flex()
            .flex_none()
            .items_center()
            .gap(px(NAME_GAP))
            .h(px(LANE))
            .mb(px(tokens::SPACE_MD))
            .px(px(tokens::SPACE_SM))
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text))
            .child(title);
        let says = trunkr_ui::cut_text("home-day-away-says", says.join(" \u{b7} "));
        Some(line.child(says.min_w(px(0.0)).text_color(hsla(t.text_dim))))
    }

    /// Home comes up again: what it said of the time away is known by now.
    pub(super) fn away_is_known(&self, cx: &mut App) {
        if cx.has_global::<Days>() {
            let days = days(cx);
            days.away = days.away.filter(|away| !away.told);
        }
    }

    /// The hours behind the lanes, and the time the user was away.
    fn ground(&self, at: Place, away: Option<Span>, t: &ChromeTheme) -> Div {
        let Place { scale, name, track } = at;
        let line = t.text.mix(CLEAR, 0.08);
        let hours = band::hours(scale, track, &Local).into_iter().map(|(at, name)| {
            // The last ones' names would stand over the edge.
            let name = (at + 34.0 <= track).then(|| div().ml(px(4.0)).child(name));
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(px(at))
                .border_l_1()
                .border_color(hsla(line))
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.text_faint))
                .children(name)
        });
        let away = away.map(|away| {
            let at = band::strokes(&[away], scale, track).remove(0);
            div()
                .absolute()
                .top(px(HOURS))
                .bottom_0()
                .left(px(at.left))
                .w(px(at.width))
                .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
                .bg(hsla(t.text.mix(CLEAR, 0.05)))
        });
        let ground = div().absolute().top_0().bottom_0().left(px(name + NAME_GAP)).w(px(track));
        ground.children(away).children(hours)
    }

    /// The `i`th conversation of `band`: whose it is, and a stroke for each of its turns.
    fn lane(
        &self,
        (band, i): (Band, usize),
        lane: &Shown,
        Place { scale, name, track }: Place,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let own = crate::theme::style(cx).calendar.unwrap_or(t.text);
        let of_turn = |turn: &Turn| own.mix(CLEAR, if turn.asked.is_some() { 0.55 } else { 0.3 });
        let spans: Vec<Span> = lane.turns.iter().map(|turn| turn.span).collect();
        let mut strokes = Vec::new();
        for Stroke { left, width, of } in band::strokes(&spans, scale, track) {
            let turns = &lane.turns[of.clone()];
            let last = of.end == lane.turns.len();
            let runs = lane.runs && last;
            let colour = match runs {
                true => t.state(AgentState::Working.color()),
                false => of_turn(turns.iter().find(|t| t.asked.is_some()).unwrap_or(&turns[0])),
            };
            let id = ("home-day-turn", band.id(i << 20 | of.start));
            strokes.push(stroke(id, (left, width), colour, says(turns, runs)));
        }
        let waits = band::strokes(&lane.waits, scale, track);
        for Stroke { left, width, of } in waits {
            let colour = t.state(AgentState::NeedsYou.color());
            let spans = &lane.waits[of.clone()];
            let waited = Span { from: spans[0].from, to: spans[spans.len() - 1].to };
            let tip = format!("It waited for you\n{}", from_to(waited));
            let id = ("home-day-wait", band.id(i << 20 | of.start));
            strokes.push(stroke(id, (left, width), colour, tip));
        }
        let what = match lane.pane {
            Some(_) => "Click to go there",
            None => "Click to go on with it",
        };
        let tip = format!("{}\n{}\n{what}", lane.name, lane.folder);
        let label = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .pl(px(tokens::SPACE_SM))
            .w(px(name))
            .child(div().flex_none().child(lane.icon.draw_own(tokens::ICON, t.text_dim, t)))
            .child(
                div()
                    .min_w(px(0.0))
                    .truncate()
                    .text_size(px(tokens::UI_FONT_SM))
                    .text_color(hsla(t.text))
                    .child(lane.name.clone()),
            );
        let row = div()
            .id(("home-day-lane", band.id(i)))
            .debug_selector(move || band.name(format_args!("-lane-{i}")))
            .relative()
            .flex()
            .items_center()
            .gap(px(NAME_GAP))
            .h(px(LANE))
            // The hover's ground stands a little out of the lane, the names do not.
            .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
            .child(Tip::new(("home-day-name", band.id(i)), tip, label).flex_none())
            .child(div().relative().flex_none().w(px(track)).h(px(STROKE)).children(strokes));
        let (ws, pane) = (self.workspace.clone(), lane.pane);
        let (talk, there) = (lane.talk.clone(), lane.there);
        let hover = HoverLook::bg(CLEAR, t.text.mix(CLEAR, 0.06));
        hovering(("home-day-lane", band.id(i)), row, hover)
            .on_press(tokens::RADIUS_XS, move |_, window, cx| {
                let _ = ws.update(cx, |ws, cx| match pane.filter(|id| ws.panes.contains_key(id)) {
                    Some(id) => ws.show_pane_of(&leaf_id(id), window, cx),
                    None => ws.picked_talk(&talk, there, window, cx),
                });
            })
            .into_any_element()
    }

    /// The line that stands for the lanes of `band` that do not show, or folds them up again.
    fn more_lanes(
        &self,
        band: Band,
        more: usize,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let which = usize::from(band.unfolded);
        let all = self.shows.all[which];
        let says = if all { "Fewer".to_owned() } else { format!("{more} more") };
        super::fold_line(["home-day-more", "home-past-more"][which], says, all, LANE, t, cx)
            .on_press(
                tokens::RADIUS_SM,
                cx.listener(move |this, _, _, cx| {
                    this.shows.all[which] ^= true;
                    cx.notify();
                }),
            )
            .into_any_element()
    }
}

/// A stroke in a lane, `width` wide from `left` on, that says `tip`.
fn stroke(
    id: (&'static str, usize),
    (left, width): (f32, f32),
    colour: Rgba,
    tip: String,
) -> AnyElement {
    let stroke = div()
        .debug_selector(move || format!("{}-{}", id.0, id.1))
        .w(px(width))
        .h(px(STROKE))
        .rounded(trunkr_ui::rpx(3.0f32.min(width / 2.0)))
        .bg(hsla(colour));
    div().absolute().top_0().left(px(left)).child(Tip::new(id, tip, stroke)).into_any_element()
}

#[cfg(test)]
mod tests;
