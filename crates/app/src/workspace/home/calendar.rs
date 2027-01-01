//! The activity calendar on Home (#677, flag `ACTIVITY_CALENDAR`): a year of what the agents did,
//! one square a day, darker the more its agents worked, and the current and longest streak beside
//! its title. A click on a day narrows Home's two lists to the projects and folders the agents
//! worked in that day (`Home::picked`) and unfolds it under the calendar (`super::day`): a way back
//! into the work. With the keyboard in the calendar the arrows go from one day with work to the next.
//! What a day holds and the record that keeps it are `trunkr_pulse::usage::days`; this file reads
//! them off the UI thread and draws them.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use chrono::{Duration, Local, NaiveDate};
use gpui::{App, ClickEvent, Context, Div, FontWeight, Global, Window, div, prelude::*, px};
use trunkr_core::chrome::{ChromeTheme, Rgba, tokens};
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::flags::Flags;
use trunkr_core::folder_move::Past;
use trunkr_pulse::usage::days::{self, Day, Records};
use trunkr_pulse::usage::{Transcripts, usage_roots};
use trunkr_ui::{Tip, hsla, picked_row};

use super::{CLEAR, Home, config_of, section_title};

/// The record in the data folder: device-local, never synced.
const FILE: &str = "activity-days.json";
/// A day's square, and as far as it grows where a whole year has room to spare.
const CELL: f32 = 10.0;
const CELL_MAX: f32 = 14.0;
const GAP: f32 = 3.0;
/// A year and the week it began in.
const MAX_WEEKS: u32 = 53;
/// The calendar at its widest.
pub(super) const WIDEST: f32 = MAX_WEEKS as f32 * (CELL_MAX + GAP) - GAP;
/// How strong the text colour is on a day of each shade, 1 to 4.
const SHADES: [f32; 4] = [0.3, 0.5, 0.75, 1.0];
const STREAK_TIP: &str = "Days in a row with Claude Code or Codex: now, and the most so far";
/// How long Home opens go without a read after one.
const READ_AGAIN_MS: u64 = 5 * 60_000;

/// The record as last read, app-wide: every window's Home draws it.
#[derive(Default)]
pub(super) struct Activity {
    /// `None` until the record file was looked at.
    record: Option<Arc<Records>>,
    /// Its days, as all agents had them.
    days: Arc<BTreeMap<NaiveDate, Day>>,
    reading: bool,
    /// When the last read began (`trunkr_ui::mono_ms`).
    read_at: Option<u64>,
    /// The renames the record's folders follow already.
    past: Past,
    /// Where the record is saved: `None` without a data folder, or while an unreadable one could
    /// not be kept aside.
    file: Option<PathBuf>,
}

impl Global for Activity {}

impl Activity {
    fn takes(&mut self, record: Records) {
        self.days = Arc::new(record.days());
        self.record = Some(Arc::new(record));
    }
}

pub(super) fn on() -> bool {
    Flags::this_build().activity_calendar
}

/// The record's day `date`, as last read.
pub(super) fn day(cx: &App, date: NaiveDate) -> Option<Day> {
    cx.try_global::<Activity>()?.days.get(&date).filter(|d| d.active()).cloned()
}

/// The days with work before and after `date`, as last read.
pub(super) fn beside(cx: &App, date: NaiveDate) -> (Option<NaiveDate>, Option<NaiveDate>) {
    let days = cx.try_global::<Activity>().map(|activity| activity.days.clone());
    let days = days.unwrap_or_default();
    let worked = |(date, day): (&NaiveDate, &Day)| day.active().then_some(*date);
    let before = days.range(..date).rev().find_map(worked);
    let after = days.range(date..).filter(|(at, _)| **at != date).find_map(worked);
    (before, after)
}

/// The folders the agents worked in, the last day's first, at most `max`.
pub(in crate::workspace) fn worked_folders(max: usize, cx: &mut App) -> Vec<String> {
    refresh(cx);
    let days = cx.try_global::<Activity>().map(|activity| activity.days.clone());
    let mut folders: Vec<String> = Vec::new();
    let days = days.iter().flat_map(|days| days.values().rev());
    for folder in days.flat_map(|day| &day.folders) {
        if folders.len() == max {
            break;
        }
        if !folders.contains(folder) {
            folders.push(folder.clone());
        }
    }
    folders
}

/// Reads what the agents did since the last read, off the UI thread, unless a read runs or one
/// began less than `READ_AGAIN_MS` ago (each takes the day's transcripts whole); every Home hears
/// of the answer. The first call takes the saved record in first, so the calendar
/// shows at once.
pub(super) fn refresh(cx: &mut App) {
    if !on() {
        return;
    }
    if cx.try_global::<Activity>().is_none_or(|a| a.record.is_none()) {
        let file = crate::config::data_dir(cx).map(|dir| dir.join(FILE));
        let (record, file) = load(file, keep_aside);
        let activity = cx.default_global::<Activity>();
        activity.takes(record);
        activity.file = file;
    }
    let past = config_of(cx).map(|config| Past::load(config, cfg!(windows))).unwrap_or_default();
    let activity = cx.global_mut::<Activity>();
    if activity.past != past {
        if let Some(mut record) = activity.record.as_deref().cloned() {
            record.follow(&past, &Local);
            activity.takes(record);
        }
        activity.past = past.clone();
    }
    let now = trunkr_ui::mono_ms();
    if activity.reading || activity.read_at.is_some_and(|at| now.saturating_sub(at) < READ_AGAIN_MS)
    {
        return;
    }
    (activity.reading, activity.read_at) = (true, Some(now));
    let (kept, file) = (activity.record.clone().unwrap_or_default(), activity.file.clone());
    let task = cx.background_executor().spawn(async move { read(&kept, &past, file) });
    cx.spawn(async move |cx| {
        let record = task.await;
        cx.update_global::<Activity, _>(|a, _| {
            a.reading = false;
            let Some(mut record) = record else { return };
            // A folder may have been renamed meanwhile.
            record.follow(&a.past, &Local);
            a.takes(record);
        });
    })
    .detach();
}

/// The record `file` holds. One that is no record is put aside by `keep_aside` and never saved
/// over: where it cannot be, nothing is saved in this run (the file comes back `None`). Nor is
/// one that could not be opened (another program has it): the next start tries again. A byte
/// that is no text is read as `U+FFFD`: in a folder's name it costs that name only.
fn load(
    mut file: Option<PathBuf>,
    keep_aside: impl Fn(&Path) -> std::io::Result<()>,
) -> (Records, Option<PathBuf>) {
    let bytes = match file.as_ref().map(std::fs::read) {
        None => return (Records::default(), file),
        Some(Ok(bytes)) => bytes,
        Some(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => {
            return (Records::default(), file);
        }
        Some(Err(e)) => {
            log::warn!("{FILE} could not be opened ({e}): not saved in this run");
            return (Records::default(), None);
        }
    };
    let record = Records::parse(&String::from_utf8_lossy(&bytes)).unwrap_or_else(|e| {
        log::warn!("{FILE} could not be read ({e}): kept aside, the calendar starts anew");
        if let Err(e) = file.as_deref().map_or(Ok(()), &keep_aside) {
            log::error!("{FILE} could not be kept aside ({e}): nothing is saved over it");
            file = None;
        }
        Records::default()
    });
    (record, file)
}

/// Moves an unreadable record aside as `activity-days.json.bak`, never over an earlier one.
fn keep_aside(file: &Path) -> std::io::Result<()> {
    std::fs::rename(file, trunkr_config::store::backup_path(file, ""))
}

/// `kept` with what the transcripts say since its last read, saved to `file`. `None` when Claude
/// Code's folders are not known here. Nothing of the transcripts is kept between reads: after the
/// first, a read takes about a day of them.
fn read(kept: &Records, past: &Past, file: Option<PathBuf>) -> Option<Records> {
    let homes = trunkr_config::paths::trunkr_home()?;
    let roots = usage_roots(crate::pulse::claude_dir()?, &homes.join("claude-profiles"));
    let now = epoch_now_ms() as f64;
    let (never, mut files) = (AtomicBool::new(false), Transcripts::default());
    let claude = days::read_days(&roots, kept.claude.since(now), &Local, &never, &mut files)?;
    let codex = days::codex_homes(crate::agents::system_homes().codex, &homes);
    let codex = days::codex_days(&codex, kept.codex.since(now), &Local, &never)?;
    let (mut record, today) = (kept.clone(), Local::now().date_naive());
    for (days, of) in [(claude, &mut record.claude), (codex, &mut record.codex)] {
        let mut fresh = days;
        days::follow(&mut fresh, past, &Local);
        of.merge(fresh, now, today);
    }
    if let Some(file) = file
        && let Err(e) = trunkr_config::atomic::write_atomic(&file, record.to_text().as_bytes())
    {
        log::error!("{FILE} not saved: {e}");
    }
    Some(record)
}

/// The colour of a day of shade `shade` (0: no agent worked); `own`: what the theme
/// gives the days with work (`style.calendar`).
fn shade_colour(shade: u8, own: Option<Rgba>, t: &ChromeTheme) -> Rgba {
    match shade {
        0 => t.text.mix(CLEAR, 0.07),
        n => own.unwrap_or(t.text).mix(CLEAR, SHADES[usize::from(n.min(4)) - 1]),
    }
}

impl Home {
    /// A day is picked, or the picked one again to go back to every row.
    pub(super) fn pick(&mut self, date: NaiveDate, cx: &mut Context<Self>) {
        self.unfold((self.picked != Some(date)).then_some(date), cx);
    }

    /// The keyboard in the calendar: the next day with work, or the one before.
    pub(super) fn next_day(&mut self, on: bool, cx: &mut Context<Self>) {
        let from = self.picked.unwrap_or_else(|| Local::now().date_naive());
        let (before, after) = beside(cx, from);
        if let Some(day) = if on { after } else { before } {
            self.unfold(Some(day), cx);
        }
    }

    /// `day` unfolds under the calendar, or none does.
    pub(super) fn unfold(&mut self, day: Option<NaiveDate>, cx: &mut Context<Self>) {
        self.picked = day;
        self.sel = None;
        self.navigated = false;
        self.day_begins(cx);
        if day.is_some() {
            self.glides.seek("past", "calendar");
        }
        // The day's folders may be gone on this device.
        self.probe(cx);
        cx.notify();
    }

    /// The calendar `width` wide: as many weeks as fit, up to a year, today's last. `None` where
    /// no agent ever worked; the first read on this device keeps its place until that is known,
    /// so no list moves under the pointer.
    pub(super) fn render_calendar(
        &self,
        width: f32,
        window: &Window,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let activity = cx.try_global::<Activity>()?;
        activity.record.as_ref()?;
        let worked = activity.days.clone();
        if !activity.reading && !worked.values().any(Day::active) {
            return None;
        }
        let title = section_title("Activity", None, t);
        let today = Local::now().date_naive();
        let weeks = (((width + GAP) / (CELL + GAP)).floor() as u32).clamp(1, MAX_WEEKS);
        let size = ((width + GAP) / weeks as f32 - GAP).floor().clamp(CELL, CELL_MAX);
        let first = days::first_monday(today, weeks);
        let steps = days::shade_steps(worked.range(first..=today).map(|(_, d)| d));
        let (now, best) = days::streaks(&worked, today);
        let right = Tip::new("home-streak-tip", STREAK_TIP, streak_line(now, best, t));
        let keys = self.year.is_focused(window);
        // The day the ring is on.
        let marked = self.picked.or(keys.then_some(today));
        let mut grid = div().flex().gap(px(GAP));
        for week in 0..weeks {
            let mut column = div().flex().flex_col().gap(px(GAP));
            for weekday in 0..7 {
                let date = first + Duration::days(i64::from(week * 7 + weekday));
                let cell = (date <= today).then(|| {
                    let day = worked.get(&date);
                    self.cell(
                        date,
                        day,
                        (days::shade(day, steps), marked == Some(date)),
                        size,
                        t,
                        cx,
                    )
                });
                column =
                    column.child(cell.unwrap_or_else(|| div().size(px(size)).into_any_element()));
            }
            grid = grid.child(column);
        }
        let mut months = div().relative().h(px(14.0)).mb(px(2.0));
        for (week, name) in days::month_columns(first, weeks) {
            months = months.child(
                div()
                    .absolute()
                    .left(px(week as f32 * (size + GAP)))
                    .text_size(px(tokens::UI_FONT_XS))
                    .text_color(hsla(t.text_faint))
                    .child(name),
            );
        }
        let title = title.child(div().flex_1()).child(right);
        // As wide as the grid, so the streak line ends where the weeks do.
        let block = div().flex_none().w(px(weeks as f32 * (size + GAP) - GAP)).mb(px(24.0));
        let grid = div()
            .relative()
            .debug_selector(|| "home-year".into())
            .track_focus(&self.year)
            .child(grid)
            // The page follows the keyboard here.
            .children(keys.then(|| picked_row(0)));
        Some(block.child(title).child(months).child(grid))
    }

    /// One day's square: its tooltip says what was done and where, a click unfolds it (a day without
    /// work has nothing in it). While one is unfolded the others stand back.
    fn cell(
        &self,
        date: NaiveDate,
        day: Option<&Day>,
        (shade, marked): (u8, bool),
        size: f32,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let back = self.picked.is_some_and(|picked| picked != date);
        let id = date.format("%Y-%m-%d").to_string();
        let hover = t.text_dim;
        let own = crate::theme::style(cx).calendar;
        let square = div()
            .id(gpui::ElementId::Name(format!("home-day-{id}").into()))
            .debug_selector(move || format!("home-day-{id}"))
            .size(px(size))
            .rounded(trunkr_ui::rpx(2.0))
            .border_1()
            .border_color(hsla(CLEAR))
            .bg(hsla(shade_colour(shade, own, t)))
            .when(back, |d| d.opacity(0.45))
            .when(shade > 0, |d| {
                d.cursor_pointer()
                    .hover(move |s| s.opacity(1.0).border_color(hsla(hover)))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.pick(date, cx)))
            });
        // In the gap around the square: on a light one no line would show.
        let ring = marked.then(|| {
            let ring = div().absolute().inset(px(-GAP)).border(px(1.5)).border_color(hsla(t.text));
            ring.rounded(trunkr_ui::rpx(4.0))
        });
        let square = div().relative().size(px(size)).child(square).children(ring);
        let tip = days::tooltip(date, day);
        Tip::new(gpui::ElementId::Name(format!("home-day-tip-{date}").into()), tip, square)
            .into_any_element()
    }
}

/// "Streak 5 · best 12".
fn streak_line(now: u32, best: u32, t: &ChromeTheme) -> Div {
    div()
        .debug_selector(|| "home-streak".into())
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(hsla(t.text_dim))
        .child(format!("Streak {now} \u{b7} best {best}"))
}

#[cfg(test)]
mod tests {
    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, size};
    use serde_json::json;

    use super::*;
    use trunkr_pulse::usage::days::Record;

    use crate::workspace::projects::tests::{change, tab, window};

    /// Home over two projects and two recent folders, with `record` read.
    fn home_with(
        record: Record,
        cx: &mut TestAppContext,
    ) -> (Entity<Home>, &mut VisualTestContext) {
        let project = |id: &str, name: &str, folder: &str, at: u64| {
            json!({"id": id, "name": name, "rootCwd": folder, "lastOpenedAt": at,
                "grid": {"rows": 1, "cols": 1}})
        };
        let entries = json!([
            project("app", "App", "/code/app", 2),
            project("site", "Site", "/code/site", 1)
        ]);
        let (view, cx) = window(entries, vec![tab(1, "Notes", "/elsewhere", None)], cx);
        cx.update(|_, cx| trunkr_ui::motion::set_os_reduced(cx, true));
        cx.update(|_, cx| {
            crate::config::update(cx, |config| {
                let mut config = config.clone();
                config.insert("recents".into(), json!(["/notes", "/code/site"]));
                config
            });
            // `reading`: no read of this machine's own transcripts starts.
            let mut activity = Activity { reading: true, ..Activity::default() };
            activity.takes(Records { claude: record, ..Records::default() });
            cx.set_global(activity);
        });
        cx.simulate_resize(size(px(1500.0), px(900.0)));
        change(&view, cx, |ws, window, cx| ws.show_home(window, cx));
        draw(cx);
        let home = cx.update(|_, cx| view.read(cx).home.clone());
        (home, cx)
    }

    fn draw(cx: &mut VisualTestContext) {
        for _ in 0..2 {
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            cx.run_until_parked();
        }
    }

    fn worked(folders: &[&str]) -> Day {
        let folders = folders.iter().map(|f| f.to_string()).collect();
        Day { prompts: 3, agent_ms: 60_000.0, tokens: 10.0, folders }
    }

    fn keys(home: &Entity<Home>, cx: &mut VisualTestContext) -> (Vec<String>, Vec<String>) {
        cx.update(|_, cx| (home.read(cx).project_keys.clone(), home.read(cx).folder_keys.clone()))
    }

    /// A day's square's selector (`debug_bounds` takes only a `'static` one).
    fn square(date: NaiveDate) -> &'static str {
        Box::leak(format!("home-day-{date}").into_boxed_str())
    }

    fn click(selector: &'static str, cx: &mut VisualTestContext) {
        let at = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not drawn"));
        cx.simulate_click(at.center(), Modifiers::none());
        draw(cx);
    }

    /// #677: WHEN the user opens Home THEN they see the last 12 months as a calendar, one square
    /// per day (fewer weeks when the window is narrow), with the current and longest streak.
    #[gpui::test]
    fn home_shows_a_year_of_days_and_the_streaks(cx: &mut TestAppContext) {
        let today = Local::now().date_naive();
        let a_year_ago = today - Duration::days(364);
        let days = BTreeMap::from([(today, worked(&["/code/app"]))]);
        let (_, cx) = home_with(Record { days, read_at: 1.0 }, cx);
        for date in [today, a_year_ago] {
            assert!(cx.debug_bounds(square(date)).is_some(), "{date} is drawn");
        }
        assert!(cx.debug_bounds("home-streak").is_some());
        cx.simulate_resize(size(px(800.0), px(900.0)));
        draw(cx);
        assert!(cx.debug_bounds(square(today)).is_some());
        assert!(cx.debug_bounds(square(a_year_ago)).is_none(), "fewer weeks");
    }

    /// #677: WHEN they click a day THEN Home's lists show only the projects and
    /// folders an agent worked in that day; clicking it again or Esc shows
    /// everything again, and typing a search ends it.
    #[gpui::test]
    fn a_click_on_a_day_narrows_homes_lists_to_where_claude_code_worked(cx: &mut TestAppContext) {
        let day = Local::now().date_naive().pred_opt().unwrap();
        // A worktree inside a project's folder is that project's row.
        let days =
            BTreeMap::from([(day, worked(&["/code/app/.claude/worktrees/7-x", "/scratch"]))]);
        let (home, cx) = home_with(Record { days, read_at: 1.0 }, cx);
        let all = (vec!["app".to_owned(), "site".to_owned()], vec!["/notes".to_owned()]);
        let that_day = (vec!["app".to_owned()], vec!["/scratch".to_owned()]);
        assert_eq!(keys(&home, cx), all);
        let cell = square(day);

        click(cell, cx);
        assert_eq!(keys(&home, cx), that_day);
        assert!(cx.debug_bounds("home-past").is_some(), "the day does not unfold");
        click(cell, cx);
        assert_eq!(keys(&home, cx), all, "the same day again");

        click(cell, cx);
        cx.simulate_keystrokes("escape");
        draw(cx);
        assert_eq!(keys(&home, cx), all, "Esc");

        click(cell, cx);
        click("home-past-close", cx);
        assert_eq!(keys(&home, cx), all, "the unfolded day's Close");

        click(cell, cx);
        cx.update(|_, cx| {
            home.read(cx).search.clone().update(cx, |search, cx| search.set_text("n", cx))
        });
        draw(cx);
        cx.update(|_, cx| assert_eq!(home.read(cx).picked, None, "a search ends the day"));
    }

    /// WHEN the keyboard is in the calendar THEN the arrows go from one day with work to the next,
    /// and Esc folds the day up.
    #[gpui::test]
    fn the_arrows_go_from_day_to_day(cx: &mut TestAppContext) {
        let ago = |days| Local::now().date_naive() - Duration::days(days);
        let days = [9, 3, 2].map(|days| (ago(days), worked(&["/scratch"])));
        let (home, cx) = home_with(Record { days: days.into(), read_at: 1.0 }, cx);
        cx.update(|window, cx| {
            window.activate_window();
            window.focus(&home.read(cx).year.clone(), cx)
        });
        draw(cx);
        let keys = [("left", Some(2)), ("up", Some(3)), ("left", Some(9)), ("left", Some(9))];
        let back = [("right", Some(3)), ("down", Some(2)), ("right", Some(2)), ("escape", None)];
        for (key, day) in keys.into_iter().chain(back) {
            cx.simulate_keystrokes(key);
            draw(cx);
            assert_eq!(cx.update(|_, cx| home.read(cx).picked), day.map(ago), "{key}");
        }
    }

    /// #938: WHEN a day is picked or let go THEN the calendar's days stay where they were.
    #[gpui::test]
    fn picking_a_day_moves_no_day(cx: &mut TestAppContext) {
        let day = Local::now().date_naive().pred_opt().unwrap();
        let days = BTreeMap::from([(day, worked(&["/scratch"]))]);
        let (_, cx) = home_with(Record { days, read_at: 1.0 }, cx);
        let cell = square(day);
        let at = |cx: &mut VisualTestContext| cx.debug_bounds(cell).expect("drawn").origin;
        let before = at(cx);
        click(cell, cx);
        assert!(cx.debug_bounds("home-past").is_some(), "the day does not unfold");
        assert_eq!(at(cx), before, "picked");
        click(cell, cx);
        assert!(cx.debug_bounds("home-past").is_none());
        assert_eq!(at(cx), before, "let go");
    }

    /// Where no agent ever worked there is no calendar of empty squares; its place is kept until
    /// the first read says so.
    #[gpui::test]
    fn without_a_day_of_work_there_is_no_calendar(cx: &mut TestAppContext) {
        let (_, cx) = home_with(Record { days: BTreeMap::new(), read_at: 1.0 }, cx);
        assert!(cx.debug_bounds(square(Local::now().date_naive())).is_some());
        cx.update(|_, cx| cx.global_mut::<Activity>().reading = false);
        draw(cx);
        assert!(cx.debug_bounds(square(Local::now().date_naive())).is_none());
        assert!(cx.debug_bounds("home-streak").is_none());
    }

    #[test]
    fn an_unreadable_record_is_kept_aside_and_never_saved_over() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE);
        std::fs::write(&file, "not a record").unwrap();
        let (record, save_to) = load(Some(file.clone()), keep_aside);
        assert_eq!((record, save_to.as_deref()), (Records::default(), Some(file.as_path())));
        assert!(!file.exists(), "moved aside");
        let aside = std::fs::read_dir(dir.path()).unwrap().count();
        assert_eq!(aside, 1, "the old one is kept");
        std::fs::write(&file, [0xff, b'{']).unwrap();
        let (_, save_to) = load(Some(file.clone()), keep_aside);
        assert_eq!(save_to.as_deref(), Some(file.as_path()));
        assert!(!file.exists(), "what is no text is no record: kept aside too");

        std::fs::write(&file, "still not a record").unwrap();
        let refused = |_: &Path| Err(std::io::Error::other("locked"));
        let (_, save_to) = load(Some(file.clone()), refused);
        assert_eq!(save_to, None, "what could not be kept aside is not saved over");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "still not a record");

        let (record, save_to) = load(Some(dir.path().join("none.json")), keep_aside);
        assert_eq!((record, save_to.is_some()), (Records::default(), true));

        // A file that does not open (here a folder) may be a good record another program holds.
        let held = dir.path().join("held");
        std::fs::create_dir(&held).unwrap();
        let (record, save_to) = load(Some(held.clone()), keep_aside);
        assert_eq!((record, save_to), (Records::default(), None));
        assert!(held.is_dir(), "not kept aside");
    }
}
