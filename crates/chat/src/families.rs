//! An agent's list of models as families: the newest of each leads, and the ones before it hang
//! under it. A list of fifteen names is four choices and their past.

use crate::model::Model;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Family {
    /// `Opus`, `GPT mini`.
    pub name: String,
    /// Places in the list, the newest first; never empty.
    pub models: Vec<usize>,
}

/// A name as its family and its version: `Opus 5.6` is `Opus` and 5, 6. `None`: it has none.
fn split(name: &str) -> Option<(String, Vec<u32>)> {
    let digit = |c: char| c.is_ascii_digit();
    let begins = |i: usize| i == 0 || matches!(name.as_bytes()[i - 1], b' ' | b'-' | b'/');
    let from = name.match_indices(digit).map(|(i, _)| i).find(|i| begins(*i))?;
    let rest = &name[from..];
    let to = rest.find(|c: char| !digit(c) && c != '.').unwrap_or(rest.len());
    let version = rest[..to].split('.').filter(|p| !p.is_empty());
    let version: Option<Vec<u32>> = version.map(|p| p.parse().ok()).collect();
    let trimmed = |s: &str| s.trim_matches([' ', '-']).to_owned();
    let (head, tail) = (trimmed(&name[..from]), trimmed(&rest[to..]));
    let family = [head, tail].into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" ");
    (!family.is_empty()).then_some((family, version?))
}

/// What a name says beside its family: `5.5` under `Opus`.
pub fn version(model: &Model) -> String {
    match split(&model.name) {
        Some((_, version)) => version.iter().map(u32::to_string).collect::<Vec<_>>().join("."),
        None => model.name.clone(),
    }
}

/// Whether `model` only stands for another one of the list, which says more.
fn stands_in(model: &Model, all: &[Model]) -> bool {
    model.id == "default" && all.iter().any(|m| m.id != "default" && m.resolved == model.resolved)
}

/// The families of `all`, in the order the agent names their newest.
pub fn families(all: &[Model]) -> Vec<Family> {
    let mut out: Vec<(Family, Vec<Vec<u32>>)> = Vec::new();
    for (i, model) in all.iter().enumerate().filter(|(_, m)| !stands_in(m, all)) {
        let (name, version) = split(&model.name).unwrap_or((model.name.clone(), Vec::new()));
        match out.iter_mut().find(|(f, _)| f.name == name) {
            Some((family, versions)) => {
                // Behind those of the same version: the agent's own order.
                let at = versions.partition_point(|v| *v >= version);
                family.models.insert(at, i);
                versions.insert(at, version);
            }
            None => out.push((Family { name, models: vec![i] }, vec![version])),
        }
    }
    out.into_iter().map(|(family, _)| family).collect()
}

/// The model the agent would take by itself, where it says so.
pub fn default(all: &[Model]) -> Option<usize> {
    let resolved = &all.iter().find(|m| m.id == "default")?.resolved;
    all.iter().position(|m| m.id != "default" && m.resolved == *resolved)
}

/// The models whose names hold every word of `find`.
pub fn search(all: &[Model], find: &str) -> Vec<usize> {
    let words: Vec<String> = find.split_whitespace().map(str::to_lowercase).collect();
    let fits = |m: &Model| {
        let name = format!("{} {}", m.name, m.id).to_lowercase();
        words.iter().all(|w| name.contains(w.as_str()))
    };
    let shown = all.iter().enumerate().filter(|(_, m)| !stands_in(m, all));
    shown.filter(|(_, m)| fits(m)).map(|(i, _)| i).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn models(names: &[&str]) -> Vec<Model> {
        let model = |name: &&str| Model {
            id: name.to_lowercase().replace(' ', "-"),
            resolved: name.to_lowercase(),
            name: (*name).to_owned(),
            about: String::new(),
            efforts: Vec::new(),
        };
        names.iter().map(model).collect()
    }

    /// WHEN an agent lists fifteen models THEN four lead, each the newest of its family.
    #[test]
    fn the_newest_of_each_family_leads() {
        let mut all = models(&[
            "Default (recommended)",
            "Opus 5.6",
            "Fable 5.2",
            "Sonnet 5.6",
            "Haiku 5.5",
            "Opus 5.5",
            "Fable 5.1",
            "Haiku 4.5",
            "Opus 5",
            "Opus 4.8",
            "Opus 4.10",
        ]);
        (all[0].id, all[0].resolved) = ("default".into(), "opus 5.6".into());
        let families = families(&all);
        let lead: Vec<&str> = families.iter().map(|f| all[f.models[0]].name.as_str()).collect();
        assert_eq!(lead, ["Opus 5.6", "Fable 5.2", "Sonnet 5.6", "Haiku 5.5"]);
        let opus: Vec<String> = families[0].models.iter().map(|i| version(&all[*i])).collect();
        assert_eq!(opus, ["5.6", "5.5", "5", "4.10", "4.8"]);
        assert_eq!(default(&all), Some(1));
        assert_eq!(search(&all, "opus 4").len(), 2);
    }

    #[test]
    fn other_names_make_families_too() {
        let all = models(&["GPT-5.5", "GPT-5.4", "GPT-5.4 mini", "GPT-5.5 mini", "Kimi", "o3"]);
        let names: Vec<(String, usize)> =
            families(&all).into_iter().map(|f| (f.name, f.models.len())).collect();
        let want = [("GPT", 2), ("GPT mini", 2), ("Kimi", 1), ("o3", 1)];
        assert_eq!(names, want.map(|(n, c)| (n.to_owned(), c)));
        // A default that nothing else stands for is a choice of its own.
        let mut alone = models(&["Default", "Kimi"]);
        alone[0].id = "default".into();
        assert_eq!((families(&alone).len(), default(&alone)), (2, None));
    }
}
