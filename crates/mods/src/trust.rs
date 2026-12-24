//! Who a mod came from and what holds it back (#1020 in
//! #797). Every mod runs with the user's full rights, so nothing here guards a call: it only
//! decides whether a mod runs at once, waits for one notice of what it reaches (a mod from
//! someone else, once per version) or waits for the user's confirm on this device (a mod that
//! came through Settings Sync).

use std::collections::BTreeSet;

use crate::folder::ModFiles;
use crate::manifest::Needs;

/// Where a mod came from, as the device-local `settings.modsFrom` names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    /// The user or their agent wrote it into the mods folder: no entry.
    Own,
    /// Installed from the gallery.
    Gallery,
    /// Installed from a folder behind a link.
    Link,
    /// Came through Settings Sync from another device.
    Sync,
    /// A Customise run wrote or changed it (#1020): it waits for the user's yes in the
    /// Customise drawer, then counts as the user's own. The app sets this from what the run
    /// wrote, never the agent.
    Customise,
    /// The settings that said where it came from are gone (#1145): someone else's until the
    /// user's yes, as one from a link.
    Unknown,
}

impl Origin {
    /// An entry's word. An entry that names no origin Manifold knows counts as a link: someone
    /// else's mod, shown before it runs.
    pub fn parse(word: Option<&str>) -> Origin {
        match word {
            None => Origin::Own,
            Some("gallery") => Origin::Gallery,
            Some("sync") => Origin::Sync,
            Some("customise") => Origin::Customise,
            Some("unknown") => Origin::Unknown,
            Some(_) => Origin::Link,
        }
    }

    pub fn word(self) -> Option<&'static str> {
        match self {
            Origin::Own => None,
            Origin::Gallery => Some("gallery"),
            Origin::Link => Some("link"),
            Origin::Sync => Some("sync"),
            Origin::Customise => Some("customise"),
            Origin::Unknown => Some("unknown"),
        }
    }
}

/// What a mod's code can reach beyond drawing, as its notice lists it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Reach {
    /// `manifold.fetch` or `manifold.open`.
    pub network: bool,
    /// `manifold.run`.
    pub programs: bool,
    /// `manifold.files`.
    pub files: bool,
}

impl Reach {
    pub const ALL: Reach = Reach { network: true, programs: true, files: true };

    /// One short line each, as the notice and Settings show them; none for a mod that reaches
    /// nothing.
    pub fn lines(self) -> Vec<&'static str> {
        let mut lines = Vec::new();
        if self.network {
            lines.push("Reaches the network");
        }
        if self.programs {
            lines.push("Runs programs");
        }
        if self.files {
            lines.push("Reads and writes files outside its folder");
        }
        lines
    }
}

/// What a mod's code can reach: what its `mod.json` names, and each of `manifold`'s calls its
/// files mention as a word (`fetch`, `open`, `run`, `files`), strings and comments included, so
/// it lists too much rather than too little. Code that could build or hide a call's name
/// (`manifold[`, `eval`, `Function(`, `constructor`, a `\u` or `\x` escape) can reach everything,
/// and so can code that names the raw `__call`. A hint all the same: an alias
/// (`const m = manifold; m[name]`) still gets past it.
///
/// The notice lists what this scan finds (#1020), over only
/// `needs` in `mod.json` (a mod can leave a call out) and over always all three (which says
/// nothing about the mod).
pub fn reach(files: &ModFiles, needs: &Needs) -> Reach {
    let mut reach = Reach {
        network: !needs.network.is_empty(),
        programs: !needs.commands.is_empty(),
        files: !needs.read.is_empty() || !needs.write.is_empty(),
    };
    for (path, text) in &files.files {
        if path == "mod.json" {
            continue;
        }
        let words: BTreeSet<&str> =
            text.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$')).collect();
        let squeezed: String = text.chars().filter(|c| !c.is_whitespace()).collect();
        let built = ["manifold[", "manifold?.[", "Function(", "Reflect.", "\\u", "\\x"]
            .iter()
            .any(|p| squeezed.contains(p))
            || ["eval", "constructor", "__call"].iter().any(|w| words.contains(w));
        if built {
            return Reach::ALL;
        }
        reach.network |= words.contains("fetch") || words.contains("open");
        reach.programs |= words.contains("run");
        reach.files |= words.contains("files");
    }
    reach
}

/// What this device holds for a mod.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Held {
    /// The user switched it off here.
    pub off: bool,
    /// The user saw the notice for exactly this version (its hash) here.
    pub seen: bool,
    /// The user confirmed it on this device, any version.
    pub confirmed: bool,
    /// The settings that hold all this did not read (#1145), and it is no shipped mod as
    /// shipped: nobody knows whose it is, nor whether it is off.
    pub unread: bool,
}

/// What a mod does now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gate {
    Run,
    /// Held back for this run of the app ([`Held::unread`]).
    Unread,
    /// Switched off by the user: it does not run and draws nothing.
    Off,
    /// Someone else's, and this version's notice was not seen here: its notice shows first.
    Notice,
    /// It came through Settings Sync and was not confirmed here: it waits for that.
    Confirm,
    /// A Customise run wrote it: it waits for the user's yes in the Customise drawer.
    Drawer,
}

pub fn gate(origin: Origin, held: Held) -> Gate {
    if held.unread {
        return Gate::Unread;
    }
    if held.off {
        return Gate::Off;
    }
    match origin {
        Origin::Own => Gate::Run,
        Origin::Gallery | Origin::Link | Origin::Unknown if held.seen => Gate::Run,
        Origin::Gallery | Origin::Link | Origin::Unknown => Gate::Notice,
        Origin::Sync if held.confirmed => Gate::Run,
        Origin::Sync => Gate::Confirm,
        // Whatever the device holds: only the drawer's yes, which removes the mark, runs it.
        Origin::Customise => Gate::Drawer,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::Host;

    fn code(main: &str) -> ModFiles {
        let mut files = ModFiles::default();
        files.files.insert("mod.json".into(), "{ \"name\": \"fetch run files\" }".into());
        files.files.insert("main.js".into(), main.into());
        files
    }

    /// Acceptance: a new mod the user or their agent put into the folder runs at once, with no
    /// card.
    #[test]
    fn a_mod_of_the_users_own_runs_at_once() {
        assert_eq!(gate(Origin::Own, Held::default()), Gate::Run);
        assert_eq!(gate(Origin::parse(None), Held::default()), Gate::Run);
    }

    /// Acceptance: a mod from the gallery or a link shows its notice before it first runs, and
    /// never again for that version.
    #[test]
    fn someone_elses_mod_shows_its_notice_once_per_version() {
        for origin in [Origin::Gallery, Origin::Link, Origin::Unknown] {
            assert_eq!(gate(origin, Held::default()), Gate::Notice);
            assert_eq!(gate(origin, Held { seen: true, ..Held::default() }), Gate::Run);
            // A sync's confirm is no notice of this version.
            assert_eq!(gate(origin, Held { confirmed: true, ..Held::default() }), Gate::Notice);
        }
    }

    /// Acceptance: a mod that came through Settings Sync runs only once confirmed on this
    /// device.
    #[test]
    fn a_synced_mod_waits_for_its_confirm_here() {
        assert_eq!(gate(Origin::Sync, Held::default()), Gate::Confirm);
        assert_eq!(gate(Origin::Sync, Held { seen: true, ..Held::default() }), Gate::Confirm);
        assert_eq!(gate(Origin::Sync, Held { confirmed: true, ..Held::default() }), Gate::Run);
    }

    /// Acceptance: a mod the user switched off does not run, whatever its origin.
    #[test]
    fn off_wins() {
        let held = Held { off: true, seen: true, confirmed: true, unread: false };
        for origin in [Origin::Own, Origin::Gallery, Origin::Link, Origin::Sync, Origin::Customise]
        {
            assert_eq!(gate(origin, held), Gate::Off);
        }
    }

    #[test]
    fn an_unknown_origin_counts_as_someone_elses() {
        assert_eq!(Origin::parse(Some("somewhere")), Origin::Link);
        for origin in
            [Origin::Gallery, Origin::Link, Origin::Sync, Origin::Customise, Origin::Unknown]
        {
            assert_eq!(Origin::parse(origin.word()), origin);
        }
    }

    /// Acceptance: a mod a Customise run wrote or changed does not run until the user's yes in
    /// the drawer, whatever a notice or confirm said before.
    #[test]
    fn a_mod_customise_wrote_waits_for_the_drawer() {
        let held = Held { seen: true, confirmed: true, ..Held::default() };
        assert_eq!(gate(Origin::Customise, Held::default()), Gate::Drawer);
        assert_eq!(gate(Origin::Customise, held), Gate::Drawer);
    }

    #[test]
    fn reach_lists_each_call_the_code_mentions() {
        assert_eq!(reach(&code("manifold.show('hi');"), &Needs::default()), Reach::default());
        let all = "manifold.fetch(u); manifold.run('gh', []); manifold.files.read(p);";
        assert_eq!(reach(&code(all), &Needs::default()), Reach::ALL);
        let net = reach(&code("const { open } = manifold;"), &Needs::default());
        assert_eq!(net, Reach { network: true, ..Reach::default() });
        // A word inside another counts for nothing; mod.json's text never counts.
        assert_eq!(reach(&code("const running = 1;"), &Needs::default()), Reach::default());
    }

    #[test]
    fn code_that_builds_a_calls_name_reaches_everything() {
        for main in [
            "manifold['fe' + 'tch'](u);",
            "manifold [x]()",
            "eval(s);",
            "new Function (s)",
            r"manifold.f\u0065tch(u);",
            r"manifold.f\u{65}tch(u);",
            r"const name = '\x66etch';",
            "__call(JSON.stringify({ op: 'r' + 'un' }));",
            "(() => {}).constructor('return 1')();",
        ] {
            assert_eq!(reach(&code(main), &Needs::default()), Reach::ALL, "{main}");
        }
    }

    #[test]
    fn what_mod_json_names_counts_too() {
        let needs = Needs { network: vec![Host::parse("github.com").unwrap()], ..Needs::default() };
        let reach = reach(&code("manifold.show('x');"), &needs);
        assert_eq!(reach, Reach { network: true, ..Reach::default() });
        assert_eq!(reach.lines(), ["Reaches the network"]);
    }
}
