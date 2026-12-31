//! What tells a project's folder from every other one whatever it is called: the number the system gave it,
//! noted while the folder is there. By that it is found again after it was renamed or moved without the
//! app. A file of its own in the data folder: the numbers are this device's alone, so they never sync.

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

/// The longest number that is one: that of the drive and that of the folder.
const LONGEST: usize = 64;

/// What was noted of a folder at the last look at it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Mark {
    pub number: String,
    /// It was a repository the user vouched for, whole.
    pub trusted: bool,
}

/// The marks, by the [`listing_key`](crate::projects::listing_key) of the project's folder.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Marks(BTreeMap<String, Mark>);

impl Marks {
    /// What does not read is no mark: the next look at the folder notes it anew.
    pub fn parse(text: &str) -> Marks {
        let all: Value = serde_json::from_str(text).unwrap_or_default();
        let all = all["folders"].as_object().filter(|_| all["version"] == 1);
        let mark = |(folder, it): (&String, &Value)| {
            let number =
                it["number"].as_str().filter(|it| !it.is_empty() && it.len() <= LONGEST)?;
            let trusted = it["trusted"] == true;
            Some((folder.clone(), Mark { number: number.to_owned(), trusted }))
        };
        Marks(all.into_iter().flatten().filter_map(mark).collect())
    }

    pub fn to_json(&self) -> String {
        let all = self.0.iter().map(|(folder, mark)| {
            let mut json = json!({ "number": mark.number });
            if mark.trusted {
                json["trusted"] = true.into();
            }
            (folder.clone(), json)
        });
        let all: Map<String, Value> = all.collect();
        json!({ "version": 1, "folders": all }).to_string()
    }

    pub fn get(&self, key: &str) -> Option<&Mark> {
        self.0.get(key)
    }

    /// The folder `key` has `mark` now. Whether that is news.
    pub fn note(&mut self, key: &str, mark: Mark) -> bool {
        if self.0.get(key) == Some(&mark) {
            return false;
        }
        self.0.insert(key.to_owned(), mark);
        true
    }

    /// Those of folders that are no project's go.
    pub fn keep(&mut self, is_project: impl Fn(&str) -> bool) {
        self.0.retain(|key, _| is_project(key));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mark(number: &str, trusted: bool) -> Mark {
        Mark { number: number.into(), trusted }
    }

    #[test]
    fn marks_read_back_as_they_were_written_and_only_news_is_noted() {
        let mut marks = Marks::default();
        assert!(marks.note("e:/code/shop", mark("1a-2b", true)));
        assert!(marks.note("e:/notes", mark("1a-3c", false)));
        assert!(!marks.note("e:/notes", mark("1a-3c", false)));
        assert_eq!(Marks::parse(&marks.to_json()), marks);
        assert!(marks.note("e:/notes", mark("1a-4d", false)), "another folder in its place");
        marks.keep(|key| key == "e:/notes");
        assert_eq!(
            (marks.get("e:/code/shop"), marks.get("e:/notes")),
            (None, Some(&mark("1a-4d", false)))
        );
    }

    #[test]
    fn what_is_no_mark_is_none() {
        for text in [
            "",
            "[]",
            r#"{"version":2,"folders":{"a":{"number":"1-2"}}}"#,
            r#"{"version":1,"folders":{"a":{"number":""},"b":{"number":7},"c":3}}"#,
        ] {
            assert_eq!(Marks::parse(text), Marks::default(), "{text}");
        }
        let text =
            format!(r#"{{"version":1,"folders":{{"a":{{"number":"{}"}}}}}}"#, "1".repeat(65));
        assert_eq!(Marks::parse(&text), Marks::default());
        let odd = r#"{"version":1,"folders":{"a":{"number":"1-2","trusted":"true"}}}"#;
        assert_eq!(
            Marks::parse(odd).get("a"),
            Some(&mark("1-2", false)),
            "only a plain yes counts"
        );
    }
}
