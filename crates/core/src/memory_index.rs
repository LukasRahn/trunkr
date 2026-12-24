//! The rows of Claude Code's memory index (`MEMORY.md`), UI-free: shared by the memory panel
//! (`manifold_pulse::memory`) and memory sync (`manifold_sync::memory`, #280).

use crate::js::js_space;

/// Whether `line` is the index row of `file_name`: a list bullet whose FIRST link names exactly
/// that file. The bullet matters because `manifold_pulse::memory::remove_index_entry` deletes what
/// matches (a sentence that mentions the link stays); the whole target matters so `alpha.md` is
/// not `not-alpha.md`. A title containing `](` mis-parses, and its row can then only go stale,
/// never take another's.
pub fn index_line_matches(line: &str, file_name: &str) -> bool {
    let Some(bullet) = line.trim_start_matches(js_space).strip_prefix(['-', '*']) else {
        return false;
    };
    let item = bullet.trim_start_matches(js_space);
    let Some(mut title) = item.strip_prefix('[').filter(|_| item.len() < bullet.len()) else {
        return false;
    };
    // `\[.*?\]\(([^()]+)\)`: the first `](` whose target runs to a `)` without another paren.
    while let Some(i) = title.find("](") {
        let target = &title[i + 2..];
        let end = target.find(['(', ')']).unwrap_or(target.len());
        if end > 0 && target[end..].starts_with(')') {
            return target[..end].trim_matches(js_space) == file_name;
        }
        title = &title[i + 1..];
    }
    false
}
