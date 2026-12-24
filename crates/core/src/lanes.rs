//! Agent lanes (Electron's `src/shared/agent-lanes.ts` and the pure parts of
//! `src/renderer/lane-dialog.ts` and `lane-launch.ts` at 1d9af70f): one task and a count become N
//! panes, each on its own git worktree and branch. This owns the names, the grid, which agent each
//! lane runs, the plan the launch dialog previews, and what the launch hands on; running
//! `git worktree add` and opening the tab is the caller's.

use crate::git_names::validate_branch_name;
use crate::js::js_space;
use serde_json::{Map, Value};

/// The most lanes one launch opens. Not a technical limit: each lane is a `git worktree add` and a
/// real shell, so a slip of the keyboard should not spawn thirty.
pub const MAX_LANES: usize = 8;

/// The branch namespace of every lane.
const PREFIX: &str = "mani/";

/// The branch names of `count` lanes for `task`: the first gets the bare slug, the rest a number
/// from 2 (`mani/fix-auth`, `mani/fix-auth-2`). A re-run of the same task then collides visibly on
/// the first name; `git worktree add` refuses an existing branch and that lane fails, as intended.
///
/// Everything outside `[a-z0-9]` collapses to `-` instead of being escaped: the names are
/// generated, so one that looks like the task is worth more than one that round-trips it. That
/// charset cannot produce a name [`validate_branch_name`] rejects (no `..`, `@{` or leading `-`).
pub fn lane_branch_names(task: &str, count: usize) -> Vec<String> {
    let lower = task.to_lowercase();
    let words = lower.split(|c: char| !c.is_ascii_lowercase() && !c.is_ascii_digit());
    let slug = words.filter(|w| !w.is_empty()).collect::<Vec<_>>().join("-");
    // ASCII only by now. The cut can land on a separator: a trailing `-` is legal but ugly.
    let slug = slug[..slug.len().min(40)].trim_end_matches('-');
    let base = if slug.is_empty() { "agent" } else { slug };
    let mut names = Vec::new();
    for i in 0..count {
        let name = match i {
            0 => format!("{PREFIX}{base}"),
            _ => format!("{PREFIX}{base}-{}", i + 1),
        };
        debug_assert!(validate_branch_name(&name).is_none(), "invalid lane branch {name}");
        names.push(name);
    }
    names
}

/// The grid lanes open as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LaneGrid {
    pub rows: usize,
    pub cols: usize,
}

/// The grid of `count` lanes, always exactly `count` cells: a spare cell would need a pane that
/// belongs to no lane, a shell in the source repo among the worktrees. So the columns are the
/// divisor of `count` closest to its square root from above, wider than tall, since a terminal
/// loses more to too few columns than to too few rows: 3 is 1x3, 4 is 2x2, 6 is 2x3, 8 is 2x4. A
/// prime lands in one row (5 is 1x5), which is why the dialog previews the grid before anything
/// spawns. A count of 0 is one pane.
pub fn lane_grid(count: usize) -> LaneGrid {
    let n = count.max(1);
    // `n / c <= c` is `c >= sqrt(n)` for a divisor, without squaring; `n` itself always qualifies.
    let cols = (1..=n).find(|&c| n.is_multiple_of(c) && n / c <= c).unwrap_or(n);
    LaneGrid { rows: n / cols, cols }
}

/// What the launch dialog's Agent field offers. `Default` runs the usual start command (Run on
/// open), as before the field existed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LaneAgentChoice {
    Default,
    Claude,
    Codex,
    Mixed,
}

/// The Agent field's choices and their labels, the default first.
pub const LANE_AGENT_CHOICES: [(LaneAgentChoice, &str); 4] = [
    (LaneAgentChoice::Default, "Run on open"),
    (LaneAgentChoice::Claude, "Claude Code"),
    (LaneAgentChoice::Codex, "Codex"),
    (LaneAgentChoice::Mixed, "Mixed"),
];

/// What one lane runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LaneAgent {
    Default,
    Claude,
    Codex,
}

impl LaneAgent {
    /// The lane's own start command; `None` for a lane that follows the start-command rule. Fixed
    /// words, never built from the task text.
    pub fn start_command(self) -> Option<&'static str> {
        match self {
            LaneAgent::Default => None,
            LaneAgent::Claude => Some("claude"),
            LaneAgent::Codex => Some("codex"),
        }
    }

    /// Only a Claude lane is handed the task: Pulse reports Claude Code, and a line typed into a
    /// pane nobody reports on would land in a shell (Codex has no Pulse).
    pub fn gets_task(self) -> bool {
        self == LaneAgent::Claude
    }

    /// Its name in the preview; none for Run on open.
    fn name(self) -> &'static str {
        match self {
            LaneAgent::Default => "",
            LaneAgent::Claude => "Claude",
            LaneAgent::Codex => "Codex",
        }
    }
}

/// The agent of each of `count` lanes. `Mixed` alternates, Claude first.
pub fn lane_agents(choice: LaneAgentChoice, count: usize) -> Vec<LaneAgent> {
    (0..count)
        .map(|i| match choice {
            LaneAgentChoice::Default => LaneAgent::Default,
            LaneAgentChoice::Claude => LaneAgent::Claude,
            LaneAgentChoice::Codex => LaneAgent::Codex,
            LaneAgentChoice::Mixed if i.is_multiple_of(2) => LaneAgent::Claude,
            LaneAgentChoice::Mixed => LaneAgent::Codex,
        })
        .collect()
}

/// What a launch opens. The dialog previews it before anything is created.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchPlan {
    pub task: String,
    /// One per lane, in pane order, valid branch names.
    pub branches: Vec<String>,
    pub grid: LaneGrid,
    /// The agent of each lane, parallel to `branches`.
    pub agents: Vec<LaneAgent>,
}

/// The plan for `task` and `count` lanes, `count` held to 1..=[`MAX_LANES`].
pub fn plan_for(task: &str, count: usize, choice: LaneAgentChoice) -> LaunchPlan {
    let n = count.clamp(1, MAX_LANES);
    LaunchPlan {
        task: task.trim_matches(js_space).to_owned(),
        branches: lane_branch_names(task, n),
        grid: lane_grid(n),
        agents: lane_agents(choice, n),
    }
}

/// The line under the dialog's fields: how many shells open, in what grid, on which branches, and
/// for an agent lane which agent (`2 lanes · 1×2 · mani/x (Claude), mani/x-2 (Codex)`).
pub fn preview_line(plan: &LaunchPlan) -> String {
    let n = plan.branches.len();
    let mut lanes = Vec::with_capacity(n);
    for (i, branch) in plan.branches.iter().enumerate() {
        match plan.agents.get(i).map_or("", |a| a.name()) {
            "" => lanes.push(branch.clone()),
            name => lanes.push(format!("{branch} ({name})")),
        }
    }
    let word = if n == 1 { "lane" } else { "lanes" };
    let LaneGrid { rows, cols } = plan.grid;
    format!("{n} {word} · {rows}×{cols} · {}", lanes.join(", "))
}

/// A lane whose worktree exists.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MadeLane {
    pub branch: String,
    pub path: String,
    pub agent: LaneAgent,
}

/// One worktree per planned lane through `add` (branch to its folder, or why not), one after the
/// other: `git worktree add` takes the repo's `index.lock`, so lanes added at once would mostly
/// fail on a lock they only contend for with each other. A lane keeps the agent planned for its
/// own index, so a failed sibling does not shift it. Returns the made lanes, and `branch: error`
/// for each failed one.
pub fn add_lane_worktrees(
    plan: &LaunchPlan,
    mut add: impl FnMut(&str) -> Result<String, String>,
) -> (Vec<MadeLane>, Vec<String>) {
    let mut made = Vec::new();
    let mut failed = Vec::new();
    for (i, branch) in plan.branches.iter().enumerate() {
        match add(branch) {
            Ok(path) => {
                let agent = plan.agents.get(i).copied().unwrap_or(LaneAgent::Default);
                made.push(MadeLane { branch: branch.clone(), path, agent });
            }
            Err(error) => failed.push(format!("{branch}: {error}")),
        }
    }
    (made, failed)
}

/// One cell per made lane for [`crate::tree::build_grid`]: its worktree as `cwd`, its branch as the
/// name, and its agent's command. A Run-on-open lane gets no `startCommand`, so the pane follows
/// the start-command rule.
pub fn lane_cells(made: &[MadeLane]) -> Vec<Option<Map<String, Value>>> {
    let mut cells = Vec::with_capacity(made.len());
    for lane in made {
        let mut cell = Map::new();
        cell.insert("cwd".into(), lane.path.clone().into());
        cell.insert("name".into(), lane.branch.clone().into());
        // As an agent's name with no session (#553): no title replaces the branch, and the
        // lane's agent may still name the pane without asking.
        cell.insert("nameBy".into(), crate::names::name_note("agent", &lane.branch, None));
        if let Some(command) = lane.agent.start_command() {
            cell.insert("startCommand".into(), command.into());
        }
        cells.push(Some(cell));
    }
    cells
}

/// One lane as git lists it: its branch and its worktree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lane {
    pub branch: String,
    pub path: String,
}

/// The lanes of one launch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaneGroup {
    /// The slug the launch's branches share, for telling launches apart.
    pub name: String,
    /// In launch order.
    pub lanes: Vec<Lane>,
}

/// The launches among `worktrees` (branch, folder). Nothing records a launch, so the branch names
/// are what ties its lanes together ([`lane_branch_names`]): `x`, `x-2`, `x-3`. A number only
/// counts with a sibling beside it, and a lane with numbered lanes of its own heads a launch, so
/// tasks called "phase 2" and "phase 3" stay two launches.
///
/// shortcut: a task really called "x 2" beside a task "x", or two one-lane launches `x-2` and
/// `x-3`, read as one launch. They only show in one view, and each lane is discarded on its own.
pub fn lane_groups<'a>(worktrees: impl IntoIterator<Item = (&'a str, &'a str)>) -> Vec<LaneGroup> {
    let lanes: Vec<(&str, &str, &str)> = worktrees
        .into_iter()
        .filter_map(|(branch, path)| Some((branch.strip_prefix(PREFIX)?, branch, path)))
        .collect();
    let heads =
        |slug: &str| lanes.iter().any(|&(o, ..)| numbered(o).is_some_and(|(b, _)| b == slug));
    let mut groups: Vec<LaneGroup> = Vec::new();
    for &(slug, branch, path) in &lanes {
        let name = numbered(slug)
            .map(|(base, _)| base)
            .filter(|_| !heads(slug))
            .filter(|&base| {
                let sibling = |&(other, ..): &(&str, &str, &str)| {
                    other != slug
                        && (other == base || numbered(other).is_some_and(|(b, _)| b == base))
                };
                lanes.iter().any(sibling)
            })
            .unwrap_or(slug);
        let lane = Lane { branch: branch.to_owned(), path: path.to_owned() };
        match groups.iter_mut().find(|group| group.name == name) {
            Some(group) => group.lanes.push(lane),
            None => groups.push(LaneGroup { name: name.to_owned(), lanes: vec![lane] }),
        }
    }
    for group in &mut groups {
        let order = |lane: &Lane| {
            let slug = lane.branch.strip_prefix(PREFIX).unwrap_or(&lane.branch);
            numbered(slug).filter(|&(base, _)| base == group.name).map_or(1, |(_, number)| number)
        };
        group.lanes.sort_by_key(order);
    }
    groups.sort_by(|a, b| a.name.cmp(&b.name));
    groups
}

/// `x-3` as (`x`, 3): a lane's number is 2 to [`MAX_LANES`], so `fix-253` has none.
fn numbered(slug: &str) -> Option<(&str, usize)> {
    let (base, number) = slug.rsplit_once('-')?;
    let number = number.parse().ok().filter(|n| (2..=MAX_LANES).contains(n))?;
    (!base.is_empty()).then_some((base, number))
}

/// The one toast a launch ends with: how many lanes opened, the failed ones, and `note` (Claude
/// lanes while Pulse is off: the task was not typed).
pub fn lanes_ready_toast(
    planned: usize,
    made: usize,
    failed: &[String],
    note: Option<&str>,
) -> String {
    let ready = if failed.is_empty() {
        format!("{made} lanes ready")
    } else {
        format!("{made} of {planned} lanes ready · {}", failed.join(" · "))
    };
    match note {
        Some(note) => format!("{ready} · {note}"),
        None => ready,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn first_lane_bare_the_rest_numbered_from_2() {
        assert_eq!(
            lane_branch_names("Fix the auth tests", 3),
            ["mani/fix-the-auth-tests", "mani/fix-the-auth-tests-2", "mani/fix-the-auth-tests-3"]
        );
        assert!(lane_branch_names("x", 0).is_empty());
    }

    #[test]
    fn a_task_with_nothing_slug_able_still_produces_a_usable_name() {
        for junk in ["", "   ", "???", "...", "---", "äöü"] {
            assert_eq!(lane_branch_names(junk, 1), ["mani/agent"], "{junk:?}");
        }
    }

    #[test]
    fn caps_the_slug_and_never_leaves_a_separator_where_the_cut_landed() {
        // 39 a's, then a space: the `-` it becomes is the 40th character, the last one the cut
        // keeps. 40 a's would push it past the cut and never exercise the trim.
        let names = lane_branch_names(&format!("{} tail", "a".repeat(39)), 1);
        assert_eq!(names, [format!("mani/{}", "a".repeat(39))]);
    }

    // The load-bearing property: whatever the task text, every name handed to `git worktree add`
    // passes the validator, so no lane the preview promised dies inside git.
    #[test]
    fn every_generated_name_passes_validate_branch_name_for_hostile_task_text() {
        let dots = ".".repeat(80);
        let nasty = [
            "-leading dash",
            "trailing dot.",
            "ends.lock",
            "a..b",
            "a@{0}b",
            r"back\slash",
            "tilde~caret^colon:question?star*bracket[]",
            "tab\there",
            "nul\u{0}byte",
            "del\u{7f}byte",
            "/slash/",
            "//double//",
            "ümläute 漢字",
            "😀 emoji",
            "\u{212a}elvin",
            &dots,
        ];
        for task in nasty {
            for name in lane_branch_names(task, MAX_LANES) {
                assert_eq!(validate_branch_name(&name), None, "task {task:?}: {name}");
            }
        }
    }

    #[test]
    fn the_grid_has_exactly_count_cells() {
        for n in 1..=MAX_LANES {
            let LaneGrid { rows, cols } = lane_grid(n);
            assert_eq!(rows * cols, n, "{n} lanes produced {rows}x{cols}");
        }
    }

    #[test]
    fn the_grid_is_wider_than_tall_and_the_squarest_such_split() {
        let grid = |rows, cols| LaneGrid { rows, cols };
        assert_eq!(lane_grid(1), grid(1, 1));
        assert_eq!(lane_grid(2), grid(1, 2));
        assert_eq!(lane_grid(3), grid(1, 3));
        assert_eq!(lane_grid(4), grid(2, 2));
        assert_eq!(lane_grid(6), grid(2, 3));
        assert_eq!(lane_grid(8), grid(2, 4));
        // A prime lands in one row: documented, and what the preview exists to show.
        assert_eq!(lane_grid(5), grid(1, 5));
        assert_eq!(lane_grid(7), grid(1, 7));
        // No lanes is one pane, not a panic.
        assert_eq!(lane_grid(0), grid(1, 1));
    }

    #[test]
    fn a_fixed_choice_gives_every_lane_that_agent() {
        use LaneAgent::*;
        assert_eq!(lane_agents(LaneAgentChoice::Default, 3), [Default, Default, Default]);
        assert_eq!(lane_agents(LaneAgentChoice::Claude, 2), [Claude, Claude]);
        assert_eq!(lane_agents(LaneAgentChoice::Codex, 2), [Codex, Codex]);
        assert!(lane_agents(LaneAgentChoice::Claude, 0).is_empty());
    }

    #[test]
    fn mixed_alternates_claude_first() {
        use LaneAgent::*;
        assert_eq!(lane_agents(LaneAgentChoice::Mixed, 1), [Claude]);
        assert_eq!(lane_agents(LaneAgentChoice::Mixed, 2), [Claude, Codex]);
        assert_eq!(lane_agents(LaneAgentChoice::Mixed, 5), [Claude, Codex, Claude, Codex, Claude]);
        assert!(lane_agents(LaneAgentChoice::Mixed, 0).is_empty());
    }

    #[test]
    fn only_an_agent_lane_has_its_own_command_and_only_claude_gets_the_task() {
        assert_eq!(LaneAgent::Default.start_command(), None);
        assert_eq!(LaneAgent::Claude.start_command(), Some("claude"));
        assert_eq!(LaneAgent::Codex.start_command(), Some("codex"));
        assert!(LaneAgent::Claude.gets_task());
        assert!(!LaneAgent::Codex.gets_task());
        assert!(!LaneAgent::Default.gets_task());
    }

    #[test]
    fn offers_run_on_open_first_and_the_four_choices() {
        use LaneAgentChoice::*;
        let values: Vec<_> = LANE_AGENT_CHOICES.iter().map(|c| c.0).collect();
        assert_eq!(values, [Default, Claude, Codex, Mixed]);
        assert_eq!(LANE_AGENT_CHOICES[0].1, "Run on open");
    }

    #[test]
    fn run_on_open_previews_branches_alone() {
        let plan = plan_for("fix auth", 2, LaneAgentChoice::Default);
        assert_eq!(plan.agents, [LaneAgent::Default, LaneAgent::Default]);
        assert_eq!(preview_line(&plan), "2 lanes · 1×2 · mani/fix-auth, mani/fix-auth-2");
    }

    #[test]
    fn mixed_names_the_agent_of_every_lane() {
        let plan = plan_for("fix", 3, LaneAgentChoice::Mixed);
        assert_eq!(
            preview_line(&plan),
            "3 lanes · 1×3 · mani/fix (Claude), mani/fix-2 (Codex), mani/fix-3 (Claude)"
        );
        let plan = plan_for("x", 1, LaneAgentChoice::Codex);
        assert_eq!(preview_line(&plan), "1 lane · 1×1 · mani/x (Codex)");
    }

    #[test]
    fn the_plan_holds_the_count_to_one_through_max_and_trims_the_task() {
        let plan = plan_for("  fix auth \n", 0, LaneAgentChoice::Default);
        assert_eq!(plan.task, "fix auth");
        assert_eq!(plan.branches, ["mani/fix-auth"]);
        let plan = plan_for("x", 20, LaneAgentChoice::Mixed);
        assert_eq!((plan.branches.len(), plan.agents.len()), (MAX_LANES, MAX_LANES));
        assert_eq!(plan.grid, LaneGrid { rows: 2, cols: 4 });
    }

    #[test]
    fn worktrees_are_added_in_order_and_a_failed_lane_shifts_no_agent() {
        let plan = plan_for("x", 3, LaneAgentChoice::Mixed);
        let mut asked = Vec::new();
        let (made, failed) = add_lane_worktrees(&plan, |branch| {
            asked.push(branch.to_owned());
            match branch {
                "mani/x-2" => Err("exists".into()),
                _ => Ok(format!("/w/{branch}")),
            }
        });
        assert_eq!(asked, ["mani/x", "mani/x-2", "mani/x-3"]);
        assert_eq!(failed, ["mani/x-2: exists"]);
        let agents: Vec<_> = made.iter().map(|m| (m.branch.as_str(), m.agent)).collect();
        assert_eq!(agents, [("mani/x", LaneAgent::Claude), ("mani/x-3", LaneAgent::Claude)]);
        assert_eq!(made[1].path, "/w/mani/x-3");
    }

    #[test]
    fn each_lane_gets_its_own_command_and_run_on_open_none() {
        let lane = |n: u8, agent| MadeLane {
            branch: format!("mani/x-{n}"),
            path: format!("/w/{n}"),
            agent,
        };
        let cells = lane_cells(&[
            lane(1, LaneAgent::Claude),
            lane(2, LaneAgent::Codex),
            lane(3, LaneAgent::Default),
        ]);
        let cells: Vec<Value> = cells.into_iter().map(|c| Value::Object(c.unwrap())).collect();
        // The branch stays the pane's name over its session's title, and its agent may name
        // the pane unasked (#553).
        let by = |name: &str| json!({"by": "agent", "name": name});
        assert_eq!(
            cells,
            [
                json!({"cwd": "/w/1", "name": "mani/x-1", "nameBy": by("mani/x-1"),
                    "startCommand": "claude"}),
                json!({"cwd": "/w/2", "name": "mani/x-2", "nameBy": by("mani/x-2"),
                    "startCommand": "codex"}),
                json!({"cwd": "/w/3", "name": "mani/x-3", "nameBy": by("mani/x-3")}),
            ]
        );
    }

    fn grouped(branches: &[&str]) -> Vec<(String, Vec<String>)> {
        let worktrees = branches.iter().map(|b| (*b, "/w"));
        let lanes = |g: LaneGroup| g.lanes.into_iter().map(|lane| lane.branch).collect();
        lane_groups(worktrees).into_iter().map(|g| (g.name.clone(), lanes(g))).collect()
    }

    #[test]
    fn a_launchs_lanes_group_in_launch_order_and_other_branches_stay_out() {
        assert_eq!(
            grouped(&["main", "mani/fix-3", "mani/add", "feat/fix", "mani/fix", "mani/fix-2"]),
            [
                ("add".to_owned(), vec!["mani/add".to_owned()]),
                (
                    "fix".to_owned(),
                    vec!["mani/fix".to_owned(), "mani/fix-2".to_owned(), "mani/fix-3".to_owned()]
                ),
            ]
        );
        assert!(grouped(&["main"]).is_empty());
    }

    #[test]
    fn the_lanes_left_after_the_first_went_stay_together() {
        assert_eq!(
            grouped(&["mani/fix-2", "mani/fix-3"]),
            [("fix".to_owned(), vec!["mani/fix-2".to_owned(), "mani/fix-3".to_owned()])]
        );
    }

    #[test]
    fn a_number_in_the_task_is_no_lane_number() {
        // Alone it is the task's own name, past 8 it cannot be a lane's.
        assert_eq!(
            grouped(&["mani/phase-2"]),
            [("phase-2".to_owned(), vec!["mani/phase-2".to_owned()])]
        );
        assert_eq!(
            grouped(&["mani/phase-2", "mani/phase-2-2"]),
            [("phase-2".to_owned(), vec!["mani/phase-2".to_owned(), "mani/phase-2-2".to_owned()])]
        );
        // Two launches of two lanes each, both numbered.
        assert_eq!(
            grouped(&["mani/phase-2", "mani/phase-2-2", "mani/phase-3", "mani/phase-3-2"]),
            [
                (
                    "phase-2".to_owned(),
                    vec!["mani/phase-2".to_owned(), "mani/phase-2-2".to_owned()]
                ),
                (
                    "phase-3".to_owned(),
                    vec!["mani/phase-3".to_owned(), "mani/phase-3-2".to_owned()]
                ),
            ]
        );
        let grouped = grouped(&["mani/fix", "mani/fix-253"]);
        assert_eq!(grouped.len(), 2, "{grouped:?}");
    }

    #[test]
    fn the_launch_toast_counts_lists_the_failed_and_keeps_the_note() {
        let note = Some("Pulse off");
        let exists = ["mani/x-2: exists".to_owned()];
        assert_eq!(lanes_ready_toast(2, 2, &[], note), "2 lanes ready · Pulse off");
        assert_eq!(
            lanes_ready_toast(2, 1, &exists, note),
            "1 of 2 lanes ready · mani/x-2: exists · Pulse off"
        );
        assert_eq!(lanes_ready_toast(3, 3, &[], None), "3 lanes ready");
        assert_eq!(lanes_ready_toast(2, 1, &exists, None), "1 of 2 lanes ready · mani/x-2: exists");
    }
}
