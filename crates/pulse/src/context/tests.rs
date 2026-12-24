//! Electron's `context-fill.test.ts`, `context-reader.test.ts` and `context-schedule.test.ts` at
//! 1d9af70f, ported. The reader runs against real files in a temp folder: what is under test is
//! the reading itself (chunks, the cap, names on disk), and a fake file system would only prove
//! that it was called.

use super::*;
use serde_json::json;
use std::sync::Arc;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::SystemTime;

// --- Transcript lines, in the shapes Claude Code 2.1.x writes them (`transcript-lines.ts`). ---

/// The usage numbers of an assistant line: each key only when given.
#[derive(Default)]
struct U {
    input: Option<Value>,
    read: Option<Value>,
    creation: Option<Value>,
    output: Option<Value>,
}

impl U {
    fn input(self, v: impl Into<Value>) -> U {
        U { input: Some(v.into()), ..self }
    }
    fn read(self, v: impl Into<Value>) -> U {
        U { read: Some(v.into()), ..self }
    }
    fn creation(self, v: impl Into<Value>) -> U {
        U { creation: Some(v.into()), ..self }
    }
    fn output(self, v: impl Into<Value>) -> U {
        U { output: Some(v.into()), ..self }
    }
}

fn usage() -> U {
    U::default()
}

/// An assistant line. `extra` is laid over the top level (`isSidechain: true`, …).
fn assistant_with(u: U, model: Value, extra: Value) -> String {
    let mut counts =
        json!({"output_tokens": u.output.unwrap_or(json!(120)), "service_tier": "standard"});
    for (key, v) in [
        ("input_tokens", u.input),
        ("cache_read_input_tokens", u.read),
        ("cache_creation_input_tokens", u.creation),
    ] {
        if let Some(v) = v {
            counts[key] = v;
        }
    }
    let mut line = json!({
        "parentUuid": "0f6f6f55-1c1c-4c53-9e0b-0d6a1a4c3f11", "isSidechain": false,
        "userType": "external", "sessionId": "7c1e5a3b-2d4f-4a6e-9b8c-1f0e3d5a7b92",
        "version": "2.1.294",
        "message": {"model": model, "id": "msg_01", "type": "message", "role": "assistant",
            "content": [{"type": "text", "text": "ok"}], "usage": counts},
        "requestId": "req_01", "type": "assistant", "uuid": "3d0f2d0e-6f0e-4a55-8c57-3f5d7f0e2a10",
        "timestamp": "2026-10-13T10:00:00.000Z"
    });
    for (key, v) in extra.as_object().cloned().unwrap_or_default() {
        line[key] = v;
    }
    line.to_string()
}

fn assistant(u: U) -> String {
    assistant_with(u, json!("claude-opus-5"), json!({}))
}

fn assistant_by(u: U, model: impl Into<Value>) -> String {
    assistant_with(u, model.into(), json!({}))
}

fn default_meta() -> Value {
    json!({"trigger": "auto", "preTokens": 966463, "postTokens": 37105})
}

/// A compaction marker. `metadata` REPLACES compactMetadata (also `null` or a string).
fn boundary_with(metadata: Value, extra: Value) -> String {
    let mut line = json!({
        "parentUuid": null, "isSidechain": false, "type": "system", "subtype": "compact_boundary",
        "content": "Conversation compacted", "isMeta": false,
        "timestamp": "2026-10-13T10:05:00.000Z", "uuid": "9a1c7b1e-2f43-4a0d-9c11-5b8f0e7d6a21",
        "level": "info", "compactMetadata": metadata
    });
    for (key, v) in extra.as_object().cloned().unwrap_or_default() {
        line[key] = v;
    }
    line.to_string()
}

fn boundary() -> String {
    boundary_with(default_meta(), json!({}))
}

/// A user line: says nothing about the context. `text` pads it to any size.
fn user_line(text: &str) -> String {
    json!({
        "parentUuid": null, "isSidechain": false, "type": "user",
        "message": {"role": "user", "content": text},
        "uuid": "5c2e8f0a-7d1b-4e6c-8a39-1f0b2c3d4e5f", "timestamp": "2026-10-13T09:59:00.000Z"
    })
    .to_string()
}

fn by(tokens: u64, model: &str) -> ContextReading {
    ContextReading { tokens, model: Some(model.to_owned()), compacted: false }
}

fn reading(tokens: u64) -> ContextReading {
    by(tokens, "claude-opus-5")
}

fn says(tokens: u64) -> Option<Verdict> {
    Some(Verdict::Reading(reading(tokens)))
}

fn unnamed(tokens: u64) -> Option<Verdict> {
    Some(Verdict::Reading(ContextReading { tokens, model: None, compacted: false }))
}

fn compacted(tokens: u64) -> ContextReading {
    ContextReading { tokens, model: None, compacted: true }
}

// Control characters as ESCAPES, never literals.
const BEL: &str = "\u{7}";
const RTL_OVERRIDE: &str = "\u{202e}";

// --- contextFromLine: a main-chain assistant line ---

#[test]
fn an_answer_is_what_the_request_read_input_cache_read_and_cache_creation() {
    let line = assistant(usage().input(3).read(98_000).creation(1_200));
    assert_eq!(context_from_line(&line), says(99_203));
}

#[test]
fn each_of_the_three_counts_so_dropping_any_one_changes_the_answer() {
    assert_eq!(context_from_line(&assistant(usage().input(7))), says(7));
    assert_eq!(context_from_line(&assistant(usage().read(11))), says(11));
    assert_eq!(context_from_line(&assistant(usage().creation(13))), says(13));
}

#[test]
fn what_the_response_wrote_does_not_count() {
    assert_eq!(context_from_line(&assistant(usage().input(100).output(50_000))), says(100));
}

#[test]
fn a_missing_or_null_count_is_zero() {
    assert_eq!(context_from_line(&assistant(usage().input(5).read(Value::Null))), says(5));
    assert_eq!(context_from_line(&assistant(usage())), says(0));
}

#[test]
fn a_fractional_sum_is_rounded_to_a_whole_count() {
    assert_eq!(context_from_line(&assistant(usage().input(10.4).read(0.2))), says(11));
}

#[test]
fn a_count_that_is_not_a_finite_number_of_at_least_zero_says_nothing() {
    for bad in [json!(-1), json!("5000"), json!({}), json!([5]), json!(true)] {
        let lines = [
            assistant(usage().input(100).read(bad.clone())),
            assistant(usage().input(bad.clone())),
            assistant(usage().input(1).creation(bad.clone())),
        ];
        for line in lines {
            assert_eq!(context_from_line(&line), None, "{bad}");
        }
    }
    // JSON has no Infinity, but 1e999 parses to it.
    let overflowing =
        assistant(usage().input(1)).replace("\"input_tokens\":1", "\"input_tokens\":1e999");
    assert!(overflowing.contains("1e999"), "the replacement really happened");
    assert_eq!(context_from_line(&overflowing), None);
}

#[test]
fn a_subagent_line_says_nothing_it_has_a_window_of_its_own() {
    let u = usage().input(5).read(40_000);
    let line = assistant_with(u, json!("claude-opus-5"), json!({"isSidechain": true}));
    assert_eq!(context_from_line(&line), None);
    // Negative control: the very same line on the main chain IS a reading.
    let main = line.replace("\"isSidechain\":true", "\"isSidechain\":false");
    assert_eq!(context_from_line(&main), says(40_005));
}

#[test]
fn the_api_error_placeholder_says_nothing() {
    let line = assistant_by(usage().input(0).read(0).creation(0), "<synthetic>");
    assert_eq!(context_from_line(&line), None);
    // Negative control: it is the model marker that drops it, not the zeros.
    assert_eq!(context_from_line(&line.replace("<synthetic>", "claude-opus-5")), says(0));
    // …and it is dropped with real numbers in it too.
    assert_eq!(context_from_line(&assistant_by(usage().input(9), "<synthetic>")), None);
}

#[test]
fn without_a_usage_object_a_line_says_nothing() {
    let parsed: Value = serde_json::from_str(&assistant(usage().input(5))).unwrap();
    for u in [None, Some(json!(null)), Some(json!(5)), Some(json!("usage")), Some(json!([1, 2]))] {
        let mut line = parsed.clone();
        match &u {
            Some(v) => line["message"]["usage"] = v.clone(),
            None => {
                line["message"].as_object_mut().unwrap().remove("usage");
            }
        }
        assert_eq!(context_from_line(&line.to_string()), None, "{u:?}");
    }
    let mut text = parsed.clone();
    text["message"] = json!("text");
    assert_eq!(context_from_line(&text.to_string()), None);
    let mut gone = parsed;
    gone.as_object_mut().unwrap().remove("message");
    assert_eq!(context_from_line(&gone.to_string()), None);
}

#[test]
fn the_model_found_on_disk_is_cleaned_and_left_out_when_nothing_is_left() {
    let dirty = format!("claude{BEL}-opus{RTL_OVERRIDE}");
    let line = assistant_by(usage().input(5), dirty);
    assert_eq!(context_from_line(&line), Some(Verdict::Reading(by(5, "claude-opus"))));
    let long = assistant_by(usage().input(5), "X".repeat(500));
    assert_eq!(context_from_line(&long), Some(Verdict::Reading(by(5, &"X".repeat(64)))));
    for none in [json!(""), json!(42), json!(null), json!({"a": 1})] {
        let line = assistant_with(usage().input(5), none.clone(), json!({}));
        assert_eq!(context_from_line(&line), unnamed(5), "{none}");
    }
    let mut parsed: Value = serde_json::from_str(&assistant(usage().input(5))).unwrap();
    parsed["message"].as_object_mut().unwrap().remove("model");
    assert_eq!(context_from_line(&parsed.to_string()), unnamed(5));
}

// --- contextFromLine: a compaction marker ---

#[test]
fn a_compaction_is_what_it_left_marked_as_such() {
    assert_eq!(context_from_line(&boundary()), Some(Verdict::Reading(compacted(37_105))));
}

#[test]
fn a_compaction_never_answers_with_the_fill_from_before_it() {
    let meta = json!({"trigger": "manual", "preTokens": 966_463, "postTokens": 12});
    assert_eq!(
        context_from_line(&boundary_with(meta, json!({}))),
        Some(Verdict::Reading(compacted(12)))
    );
}

#[test]
fn a_compaction_without_a_usable_post_count_decides_no_reading() {
    let metas = [
        json!({"trigger": "auto", "preTokens": 966_463}),
        json!({"postTokens": "37105"}),
        json!({"postTokens": null}),
        json!({"postTokens": -1}),
        json!({}),
        json!(null),
        json!("meta"),
    ];
    for meta in metas {
        let line = boundary_with(meta.clone(), json!({}));
        assert_eq!(context_from_line(&line), Some(Verdict::Unknown), "{meta}");
    }
    let mut bare: Value = serde_json::from_str(&boundary()).unwrap();
    bare.as_object_mut().unwrap().remove("compactMetadata");
    assert_eq!(context_from_line(&bare.to_string()), Some(Verdict::Unknown));
    // An overflowing count is Infinity in JavaScript: no reading either.
    let huge = boundary().replace("\"postTokens\":37105", "\"postTokens\":1e999");
    assert!(huge.contains("1e999"), "the replacement really happened");
    assert_eq!(context_from_line(&huge), Some(Verdict::Unknown));
    // Negative control: the same line WITH its metadata is a reading.
    assert_ne!(context_from_line(&boundary()), Some(Verdict::Unknown));
}

#[test]
fn a_marker_is_one_only_as_a_system_line_with_that_subtype_on_the_main_chain() {
    for extra in
        [json!({"isSidechain": true}), json!({"subtype": "turn_duration"}), json!({"type": "user"})]
    {
        assert_eq!(
            context_from_line(&boundary_with(default_meta(), extra.clone())),
            None,
            "{extra}"
        );
    }
}

// --- contextFromLine: everything else says nothing ---

#[test]
fn a_line_that_is_not_json_says_nothing() {
    let whole = assistant(usage().input(5).read(40_000));
    assert_eq!(context_from_line(&whole[..whole.len() - 20]), None);
    assert_eq!(context_from_line(""), None);
    assert_eq!(context_from_line("not json"), None);
}

#[test]
fn json_that_is_not_an_object_says_nothing() {
    for line in ["null", "42", "\"assistant\"", "[]", "[{\"type\":\"assistant\"}]", "1e999"] {
        assert_eq!(context_from_line(line), None, "{line}");
    }
}

#[test]
fn a_user_line_says_nothing_also_one_that_carries_a_usage_of_its_own() {
    assert_eq!(context_from_line(&user_line("hello")), None);
    let with_usage = json!({"type": "user", "message": {"role": "user", "usage": {"input_tokens": 9}},
        "toolUseResult": {"usage": {"input_tokens": 9}}});
    assert_eq!(context_from_line(&with_usage.to_string()), None);
}

#[test]
fn a_line_ending_in_a_carriage_return_still_parses() {
    assert_eq!(context_from_line(&format!("{}\r", assistant(usage().input(5)))), says(5));
}

// --- contextWindow: only what the count proves ---

#[test]
fn up_to_200k_proves_no_window() {
    for n in [0, 1, 136_105, STANDARD_WINDOW - 1, STANDARD_WINDOW] {
        assert_eq!(context_window(n), None, "{n}");
    }
}

#[test]
fn past_200k_proves_the_1m_window() {
    for n in [STANDARD_WINDOW + 1, 232_300, 966_463, LARGE_WINDOW] {
        assert_eq!(context_window(n), Some(LARGE_WINDOW), "{n}");
    }
}

#[test]
fn past_1m_proves_nothing() {
    assert_eq!(context_window(LARGE_WINDOW + 1), None);
    assert_eq!(context_window(5_000_000), None);
}

// --- contextReadout ---

fn readout(tokens: u64, model: Option<&str>) -> ContextReadout {
    context_readout(&ContextReading { tokens, model: model.map(str::to_owned), compacted: false })
}

#[test]
fn the_readout_is_one_short_value_and_the_exact_count_in_the_tooltip() {
    let r = readout(232_300, Some("claude-opus-5"));
    assert_eq!(r.text, "Ctx 232.3K");
    assert_eq!(
        r.title.split('\n').collect::<Vec<_>>(),
        ["Context: 232,300 tokens", "23% of 1M", "Model: Opus"]
    );
    assert_eq!(r.level, ReadoutLevel::Normal);
}

#[test]
fn without_a_proven_window_the_count_stands_alone() {
    // 199,999 would be a full 200k window, which is exactly why nothing may be claimed about it.
    for tokens in [999, 136_105, 199_999, 200_000] {
        let r = readout(tokens, Some("claude-opus-5"));
        assert!(!r.title.contains('%'), "{tokens}");
        assert_eq!(r.level, ReadoutLevel::Normal, "{tokens}");
    }
    let plain = ContextReadout {
        text: "Ctx 999".into(),
        title: "Context: 999 tokens".into(),
        level: ReadoutLevel::Normal,
    };
    assert_eq!(readout(999, None), plain);
    assert_eq!(
        readout(136_105, Some("claude-opus-5")).title,
        "Context: 136,105 tokens\nModel: Opus"
    );
}

#[test]
fn past_1m_the_readout_claims_nothing_either() {
    let want = ContextReadout {
        text: "Ctx 1.2M".into(),
        title: "Context: 1,200,000 tokens".into(),
        level: ReadoutLevel::Normal,
    };
    assert_eq!(readout(1_200_000, None), want);
}

#[test]
fn the_readout_is_amber_from_75_and_red_from_90_percent_of_the_proven_window() {
    let at = |tokens: u64| {
        let r = readout(tokens, None);
        (r.level, r.title.split('\n').nth(1).unwrap_or_default().to_owned())
    };
    assert_eq!(at(749_999), (ReadoutLevel::Normal, "74% of 1M".into()));
    assert_eq!(at(750_000), (ReadoutLevel::Warn, "75% of 1M".into()));
    assert_eq!(at(899_999), (ReadoutLevel::Warn, "89% of 1M".into()));
    assert_eq!(at(900_000), (ReadoutLevel::Critical, "90% of 1M".into()));
    assert_eq!(at(1_000_000), (ReadoutLevel::Critical, "100% of 1M".into()));
    // 0.57 * 100 is 56.99999999999999 in floating point: the percentage is integer arithmetic.
    assert_eq!(at(570_000).1, "57% of 1M");
    assert_eq!([CONTEXT_WARN_PERCENT, CONTEXT_CRITICAL_PERCENT], [75, 90]);
}

#[test]
fn the_readout_says_when_the_count_is_what_a_compaction_left() {
    let want = ContextReadout {
        text: "Ctx 37.1K".into(),
        title: "Context: 37,105 tokens\nJust compacted".into(),
        level: ReadoutLevel::Normal,
    };
    assert_eq!(context_readout(&compacted(37_105)), want);
    assert!(!readout(37_105, None).title.contains("compacted"));
}

#[test]
fn the_readout_names_the_model_by_its_label_an_unknown_one_as_it_is() {
    assert_eq!(readout(5, Some("claude-sonnet-4-5")).title, "Context: 5 tokens\nModel: Sonnet");
    assert_eq!(readout(5, Some("gpt-x")).title, "Context: 5 tokens\nModel: gpt-x");
    assert_eq!(readout(5, None).title, "Context: 5 tokens");
}

// --- readContextTail ---

struct Dir {
    tmp: tempfile::TempDir,
    n: AtomicUsize,
}

impl Dir {
    fn new() -> Dir {
        Dir { tmp: tempfile::tempdir().unwrap(), n: AtomicUsize::new(0) }
    }

    fn path(&self) -> &Path {
        self.tmp.path()
    }

    /// A file holding `text` exactly as given.
    fn file_with(&self, text: &str) -> PathBuf {
        let n = self.n.fetch_add(1, Ordering::Relaxed);
        let file = self.path().join(format!("t-{n}.jsonl"));
        fs::write(&file, text).unwrap();
        file
    }

    /// A transcript: one line each, every line ended by a newline.
    fn transcript(&self, lines: &[String]) -> PathBuf {
        self.file_with(&lines.iter().map(|l| format!("{l}\n")).collect::<String>())
    }
}

/// `<root>/projects/<project>/<name>` with `text`.
fn in_project(root: &Path, project: &str, name: &str, text: &str) -> PathBuf {
    let dir = root.join("projects").join(project);
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join(name);
    fs::write(&file, text).unwrap();
    file
}

fn answer(tokens: u64) -> String {
    assistant(usage().input(1).read(tokens - 1))
}

fn tail(file: &Path) -> Option<ContextReading> {
    read_context_tail(file, TailLimits::default()).unwrap()
}

fn tail_by(file: &Path, chunk: u64, cap: u64) -> Option<ContextReading> {
    read_context_tail(file, TailLimits { chunk, cap }).unwrap()
}

#[test]
fn the_last_main_chain_answer_decides_with_whatever_follows_it() {
    let d = Dir::new();
    let file = d.transcript(&[
        user_line("hello"),
        answer(40_000),
        user_line("next"),
        answer(99_203),
        user_line("a tool result"),
    ]);
    assert_eq!(tail(&file), Some(reading(99_203)));
}

#[test]
fn a_subagent_line_after_it_is_skipped() {
    let d = Dir::new();
    let u = || usage().input(5).read(7_000);
    let sub = assistant_with(u(), json!("claude-haiku-4-5"), json!({"isSidechain": true}));
    assert_eq!(
        tail(&d.transcript(&[answer(120_000), sub.clone(), sub.clone()])),
        Some(reading(120_000))
    );
    // Negative control: on the main chain the same line WOULD decide.
    let main = sub.replace("\"isSidechain\":true", "\"isSidechain\":false");
    assert_eq!(tail(&d.transcript(&[answer(120_000), main])), Some(by(7_005, "claude-haiku-4-5")));
}

#[test]
fn the_placeholder_after_it_is_skipped() {
    let d = Dir::new();
    let placeholder = assistant_by(usage().input(0).read(0).creation(0), "<synthetic>");
    assert_eq!(tail(&d.transcript(&[answer(120_000), placeholder])), Some(reading(120_000)));
}

#[test]
fn a_compaction_after_the_last_answer_is_what_it_left() {
    let d = Dir::new();
    let file = d.transcript(&[answer(966_463), boundary(), user_line("the summary")]);
    assert_eq!(tail(&file), Some(compacted(37_105)));
}

#[test]
fn an_answer_after_a_compaction_is_the_answer() {
    let d = Dir::new();
    let file =
        d.transcript(&[answer(966_463), boundary(), user_line("the summary"), answer(136_105)]);
    assert_eq!(tail(&file), Some(reading(136_105)));
}

#[test]
fn a_mute_compaction_is_no_reading_although_an_older_answer_is_in_reach() {
    let d = Dir::new();
    let mute = boundary_with(json!({"trigger": "auto", "preTokens": 966_463}), json!({}));
    assert_eq!(tail(&d.transcript(&[answer(966_463), mute])), None);
    // Negative control: without that marker the older answer is exactly what would be read.
    assert_eq!(tail(&d.transcript(&[answer(966_463)])), Some(reading(966_463)));
}

#[test]
fn a_transcript_without_an_answer_has_no_reading() {
    let d = Dir::new();
    assert_eq!(tail(&d.transcript(&[user_line("hello"), user_line("again")])), None);
}

#[test]
fn a_half_written_last_line_is_skipped() {
    let d = Dir::new();
    let growing = answer(999_999);
    let file = d.file_with(&format!("{}\n{}", answer(120_000), &growing[..growing.len() - 25]));
    assert_eq!(tail(&file), Some(reading(120_000)));
}

#[test]
fn a_complete_last_line_without_a_break_after_it_counts() {
    let d = Dir::new();
    let file = d.file_with(&format!("{}\n{}", answer(120_000), answer(130_000)));
    assert_eq!(tail(&file), Some(reading(130_000)));
}

#[test]
fn a_crlf_file_reads() {
    let d = Dir::new();
    let lines = [user_line("hello"), answer(120_000), user_line("x")];
    let file = d.file_with(&lines.iter().map(|l| format!("{l}\r\n")).collect::<String>());
    assert_eq!(tail(&file), Some(reading(120_000)));
}

#[test]
fn an_empty_file_or_one_of_blank_lines_has_no_reading() {
    let d = Dir::new();
    assert_eq!(tail(&d.file_with("")), None);
    assert_eq!(tail(&d.file_with("\n\n\r\n\n")), None);
}

#[test]
fn a_file_that_is_not_there_is_an_error_not_a_panic() {
    let d = Dir::new();
    assert!(read_context_tail(&d.path().join("gone.jsonl"), TailLimits::default()).is_err());
    let deeper = d.path().join("no-such-folder").join("gone.jsonl");
    assert!(read_context_tail(&deeper, TailLimits::default()).is_err());
}

// A deciding line far larger than a chunk, between an older answer and a newer line that says
// nothing. Read without carrying the cut-off head of each chunk, the big line never becomes one
// line again and the OLDER answer would be reported.
fn big() -> String {
    assistant_with(
        usage().input(1).read(232_299),
        json!("claude-opus-5"),
        json!({"pad": "x".repeat(3_000)}),
    )
}

#[test]
fn a_line_across_several_chunk_boundaries_is_put_back_together() {
    let d = Dir::new();
    let file = d.transcript(&[answer(50_000), big(), user_line("after")]);
    assert_eq!(tail_by(&file, 64, TAIL_CAP_BYTES), Some(reading(232_300)));
}

#[test]
fn every_chunk_size_gives_the_same_answer() {
    let d = Dir::new();
    let file = d.transcript(&[answer(50_000), user_line("q"), big(), user_line("after")]);
    let size = fs::metadata(&file).unwrap().len();
    for chunk in [1, 2, 3, 7, 61, 64, 1_000, size - 1, size, size + 1, TAIL_CHUNK_BYTES] {
        assert_eq!(tail_by(&file, chunk, TAIL_CAP_BYTES), Some(reading(232_300)), "chunk {chunk}");
    }
}

#[test]
fn no_character_is_cut_in_two_bytes_split_at_line_breaks_only() {
    // Two-, three- and four-byte characters in the model string itself, and chunks small enough
    // that a boundary falls inside every one of them at some size.
    let model = "opus-\u{fc}\u{20ac}\u{1f600}-\u{fc}\u{20ac}\u{1f600}";
    let d = Dir::new();
    let line = assistant_by(usage().input(1).read(9), model);
    let file = d.transcript(&[answer(50_000), line, user_line("\u{fc}\u{20ac} after")]);
    for chunk in 1..=9 {
        assert_eq!(tail_by(&file, chunk, TAIL_CAP_BYTES), Some(by(10, model)), "chunk {chunk}");
    }
}

#[test]
fn the_cap_stops_the_read() {
    let d = Dir::new();
    let mut lines = vec![answer(120_000)];
    lines.extend((0..40).map(|i| user_line(&format!("filler {i} {}", "y".repeat(100)))));
    let file = d.transcript(&lines);
    assert_eq!(tail_by(&file, 512, 2_048), None);
    // Negative control: the answer IS there, and a cap that reaches it finds it.
    assert_eq!(tail_by(&file, 512, 1 << 20), Some(reading(120_000)));
    assert_eq!(tail(&file), Some(reading(120_000)));
}

#[test]
fn the_head_the_cap_cut_off_a_line_is_not_taken() {
    // One line that is NOT JSON as a whole, but whose END is a complete answer. With the cap
    // landing exactly where that end begins, a reader that parsed the cut-off head would report it.
    let d = Dir::new();
    let end = format!("{}\n{}\n", answer(120_000), user_line("after"));
    let file = d.file_with(&format!("garbage-in-front-of-it {end}"));
    let cap = end.len() as u64;
    assert_eq!(tail_by(&file, TAIL_CHUNK_BYTES, cap), None);
    assert_eq!(tail_by(&file, 16, cap), None);
    // Negative control: those same bytes as a file of their own are a reading.
    assert_eq!(tail(&d.file_with(&end)), Some(reading(120_000)));
}

#[test]
fn the_first_line_of_a_file_inside_the_cap_counts() {
    // The mirror image of the test above: at the START of the file nothing was cut off.
    let d = Dir::new();
    assert_eq!(
        tail_by(&d.transcript(&[answer(120_000)]), 16, TAIL_CAP_BYTES),
        Some(reading(120_000))
    );
}

#[test]
fn the_defaults_stay_where_the_reasoning_put_them() {
    assert_eq!([TAIL_CHUNK_BYTES, TAIL_CAP_BYTES], [256 * 1024, 4 * 1024 * 1024]);
    assert_eq!(TailLimits::default(), TailLimits { chunk: TAIL_CHUNK_BYTES, cap: TAIL_CAP_BYTES });
}

// --- findTranscript: by name, never by a path built from the id ---

const SID: &str = "7c1e5a3b-2d4f-4a6e-9b8c-1f0e3d5a7b92";
const OTHER: &str = "11111111-2222-4333-8444-555555555555";

#[test]
fn the_transcript_is_found_in_any_project_folder_of_any_root() {
    let d = Dir::new();
    let (a, b) = (d.path().join("a"), d.path().join("b"));
    in_project(&a, "C--one", &format!("{OTHER}.jsonl"), "");
    let file = in_project(&b, "C--two", &format!("{SID}.jsonl"), "");
    assert_eq!(find_transcript(&[a.clone(), b.clone()], SID), Some(file.clone()));
    assert_eq!(find_transcript(&[b, a], SID), Some(file));
}

#[test]
fn only_the_whole_name_matches() {
    let d = Dir::new();
    let root = d.path().join("r");
    for name in ["abcdef.jsonl", "abc.jsonl.bak", "xabc.jsonl", "abc.json", "abc"] {
        in_project(&root, "p", name, "");
    }
    assert_eq!(find_transcript(std::slice::from_ref(&root), "abc"), None);
    // Negative control: the exact name next to them is found.
    let file = in_project(&root, "q", "abc.jsonl", "");
    assert_eq!(find_transcript(&[root], "abc"), Some(file));
}

#[test]
fn a_differently_cased_name_is_another_file() {
    let d = Dir::new();
    let root = d.path().join("r");
    in_project(&root, "p", "ABC.jsonl", "");
    assert_eq!(find_transcript(&[root], "abc"), None);
}

#[test]
fn a_folder_of_that_name_is_not_the_transcript() {
    let d = Dir::new();
    let root = d.path().join("r");
    fs::create_dir_all(root.join("projects").join("p").join(format!("{SID}.jsonl"))).unwrap();
    assert_eq!(find_transcript(&[root], SID), None);
}

#[test]
fn an_id_that_names_a_folder_finds_nothing() {
    let d = Dir::new();
    let root = d.path().join("r");
    // The project folder itself, the session's own subagent folder, and `memory` beside them.
    in_project(&root, "C--Users-me-repo", &format!("{SID}.jsonl"), "");
    fs::create_dir_all(root.join("projects").join("C--Users-me-repo").join(SID).join("subagents"))
        .unwrap();
    fs::create_dir_all(root.join("projects").join("C--Users-me-repo").join("memory")).unwrap();
    for id in ["C--Users-me-repo", "memory", "projects", "subagents"] {
        assert_eq!(find_transcript(std::slice::from_ref(&root), id), None, "{id}");
    }
}

#[test]
fn only_the_project_folders_are_looked_in() {
    let d = Dir::new();
    let root = d.path().join("r");
    fs::create_dir_all(root.join("projects").join("p").join("deeper")).unwrap();
    let name = format!("{SID}.jsonl");
    fs::write(root.join(&name), "").unwrap();
    fs::write(root.join("projects").join(&name), "").unwrap();
    fs::write(root.join("projects").join("p").join("deeper").join(&name), "").unwrap();
    assert_eq!(find_transcript(&[root], SID), None);
}

fn touch(file: &Path, secs: u64) {
    let at = SystemTime::UNIX_EPOCH + Duration::from_secs(secs);
    File::options().write(true).open(file).unwrap().set_modified(at).unwrap();
}

#[test]
fn of_two_profiles_holding_the_session_the_most_recently_modified_wins() {
    let d = Dir::new();
    let (a, b) = (d.path().join("a"), d.path().join("b"));
    let older = in_project(&a, "p", &format!("{SID}.jsonl"), "");
    let newer = in_project(&b, "p", &format!("{SID}.jsonl"), "");
    touch(&older, 1_790_000_000);
    touch(&newer, 1_790_900_000);
    assert_eq!(find_transcript(&[a.clone(), b.clone()], SID), Some(newer.clone()));
    assert_eq!(find_transcript(&[b.clone(), a.clone()], SID), Some(newer));
    // …and it is the time that decides, not the root: swap the times and the other one wins.
    touch(&older, 1_791_000_000);
    assert_eq!(find_transcript(&[a.clone(), b.clone()], SID), Some(older.clone()));
    assert_eq!(find_transcript(&[b, a], SID), Some(older));
}

#[test]
fn of_two_equally_recent_the_first_found_wins() {
    let d = Dir::new();
    let (a, b) = (d.path().join("a"), d.path().join("b"));
    let in_a = in_project(&a, "p", &format!("{SID}.jsonl"), "");
    let in_b = in_project(&b, "p", &format!("{SID}.jsonl"), "");
    touch(&in_a, 1_790_000_000);
    touch(&in_b, 1_790_000_000);
    assert_eq!(find_transcript(&[a.clone(), b.clone()], SID), Some(in_a));
    assert_eq!(find_transcript(&[b, a], SID), Some(in_b));
}

#[test]
fn a_root_that_is_missing_empty_or_a_file_is_passed_over() {
    let d = Dir::new();
    let good = d.path().join("good");
    let file = in_project(&good, "p", &format!("{SID}.jsonl"), "");
    fs::create_dir(d.path().join("empty")).unwrap();
    fs::write(d.path().join("a-file"), "").unwrap();
    let roots = [d.path().join("missing"), d.path().join("empty"), d.path().join("a-file"), good];
    assert_eq!(find_transcript(&roots, SID), Some(file));
    assert_eq!(find_transcript(&[], SID), None);
}

// --- ContextReader ---

/// A reader over `roots`, and how often it asked for them.
fn reader_over(roots: Vec<PathBuf>) -> (ContextReader, Arc<AtomicUsize>) {
    let asked = Arc::new(AtomicUsize::new(0));
    let counter = asked.clone();
    let reader = ContextReader::new(move || {
        counter.fetch_add(1, Ordering::SeqCst);
        roots.clone()
    });
    (reader, asked)
}

fn asked(n: &AtomicUsize) -> usize {
    n.load(Ordering::SeqCst)
}

#[test]
fn a_session_is_read_by_its_id() {
    let d = Dir::new();
    let root = d.path().join("r");
    in_project(
        &root,
        "C--repo",
        &format!("{SID}.jsonl"),
        &format!("{}\n{}\n", user_line("hi"), answer(232_300)),
    );
    let (reader, _) = reader_over(vec![root]);
    assert_eq!(reader.read(SID), Some(reading(232_300)));
}

#[test]
fn an_id_that_is_not_one_is_refused_before_anything_is_looked_at() {
    let d = Dir::new();
    let root = d.path().join("r");
    in_project(&root, "p", &format!("{SID}.jsonl"), &format!("{}\n", answer(232_300)));
    let (reader, roots) = reader_over(vec![root]);
    let hostile = [
        "..".to_owned(),
        ".".into(),
        "../x".into(),
        "..\\x".into(),
        format!("p/{SID}"),
        format!("p\\{SID}"),
        format!("{SID}.jsonl"),
        format!("{SID}/"),
        String::new(),
        " ".into(),
        "-x".into(),
        "a".repeat(65),
    ];
    for id in &hostile {
        assert_eq!(reader.read(id), None, "{id:?}");
    }
    assert_eq!(asked(&roots), 0);
    // Negative control: the same reader DOES look, and find, for a real id.
    assert_eq!(reader.read(SID), Some(reading(232_300)));
    assert_eq!(asked(&roots), 1);
}

#[test]
fn a_well_formed_id_that_names_a_folder_or_nothing_has_no_reading() {
    let d = Dir::new();
    let root = d.path().join("r");
    in_project(
        &root,
        "C--Users-me-repo",
        &format!("{SID}.jsonl"),
        &format!("{}\n", answer(232_300)),
    );
    let (reader, _) = reader_over(vec![root]);
    assert_eq!(reader.read("C--Users-me-repo"), None);
    assert_eq!(reader.read(OTHER), None);
}

#[test]
fn a_session_is_looked_for_once_and_its_file_read_from_then_on() {
    let d = Dir::new();
    let root = d.path().join("r");
    let file = in_project(&root, "p", &format!("{SID}.jsonl"), &format!("{}\n", answer(100_000)));
    let (reader, roots) = reader_over(vec![root]);
    assert_eq!(reader.read(SID), Some(reading(100_000)));
    let mut text = fs::read_to_string(&file).unwrap();
    text.push_str(&format!("{}\n", answer(140_000)));
    fs::write(&file, text).unwrap();
    assert_eq!(reader.read(SID), Some(reading(140_000)));
    assert_eq!(reader.read(SID), Some(reading(140_000)));
    assert_eq!(asked(&roots), 1);
}

#[test]
fn a_remembered_file_that_is_gone_is_looked_for_again() {
    let d = Dir::new();
    let root = d.path().join("r");
    let name = format!("{SID}.jsonl");
    let file = in_project(&root, "old", &name, &format!("{}\n", answer(100_000)));
    let (reader, roots) = reader_over(vec![root.clone()]);
    assert_eq!(reader.read(SID), Some(reading(100_000)));
    fs::remove_file(&file).unwrap();
    let moved = in_project(&root, "new", &name, &format!("{}\n", answer(150_000)));
    assert_eq!(reader.read(SID), Some(reading(150_000)));
    assert_eq!(asked(&roots), 2);
    // …and when it is gone for good, that is no reading and no error.
    fs::remove_file(moved).unwrap();
    assert_eq!(reader.read(SID), None);
}

#[test]
fn a_session_without_a_transcript_yet_is_not_remembered() {
    let d = Dir::new();
    let root = d.path().join("r");
    fs::create_dir_all(root.join("projects").join("p")).unwrap();
    let (reader, roots) = reader_over(vec![root.clone()]);
    assert_eq!(reader.read(SID), None);
    in_project(&root, "p", &format!("{SID}.jsonl"), &format!("{}\n", answer(100_000)));
    assert_eq!(reader.read(SID), Some(reading(100_000)));
    assert_eq!(asked(&roots), 2);
}

#[test]
fn a_found_transcript_is_remembered_even_without_a_reading_yet() {
    let d = Dir::new();
    let root = d.path().join("r");
    let file = in_project(&root, "p", &format!("{SID}.jsonl"), &format!("{}\n", user_line("hi")));
    let (reader, roots) = reader_over(vec![root]);
    assert_eq!(reader.read(SID), None);
    fs::write(&file, format!("{}\n{}\n", user_line("hi"), answer(100_000))).unwrap();
    assert_eq!(reader.read(SID), Some(reading(100_000)));
    assert_eq!(asked(&roots), 1);
}

#[test]
fn the_oldest_session_is_forgotten_past_the_bound() {
    let d = Dir::new();
    let root = d.path().join("r");
    let id = |i: usize| format!("session-{i}");
    for i in 0..=PATH_CACHE_MAX {
        in_project(
            &root,
            "p",
            &format!("{}.jsonl", id(i)),
            &format!("{}\n", answer(1_000 + i as u64)),
        );
    }
    let (reader, roots) = reader_over(vec![root]);
    for i in 0..=PATH_CACHE_MAX {
        assert_eq!(reader.read(&id(i)), Some(reading(1_000 + i as u64)));
    }
    assert_eq!(asked(&roots), PATH_CACHE_MAX + 1);
    // The newest ones are still remembered…
    reader.read(&id(PATH_CACHE_MAX));
    reader.read(&id(1));
    assert_eq!(asked(&roots), PATH_CACHE_MAX + 1);
    // …the very first one is not.
    reader.read(&id(0));
    assert_eq!(asked(&roots), PATH_CACHE_MAX + 2);
}

#[test]
fn the_reader_passes_its_limits_on_to_the_read() {
    let d = Dir::new();
    let root = d.path().join("r");
    let mut lines = vec![answer(120_000)];
    lines.extend((0..40).map(|i| user_line(&format!("filler {i} {}", "y".repeat(100)))));
    let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
    in_project(&root, "p", &format!("{SID}.jsonl"), &text);
    let (capped, _) = reader_over(vec![root.clone()]);
    let capped = capped.with_limits(TailLimits { chunk: TAIL_CHUNK_BYTES, cap: 2_048 });
    assert_eq!(capped.read(SID), None);
    let (plain, _) = reader_over(vec![root]);
    assert_eq!(plain.read(SID), Some(reading(120_000)));
}

/// The session's title (#553): the last `ai-title` line in the end of the transcript the read
/// found, and none before that read, from a line cut off by the span, or from other lines.
#[test]
fn the_title_is_the_last_one_in_the_transcripts_end() {
    let title = |t: &str| json!({"type": "ai-title", "aiTitle": t, "sessionId": SID}).to_string();
    let d = Dir::new();
    let root = d.path().join("r");
    let said = user_line(r#"she said {"type":"ai-title","aiTitle":"quoted"}"#);
    let after = (said.len() + "{half".len() + 2) as u64;
    let lines = [title("First"), answer(1_000), title(" Fix login "), said, "{half".to_owned()];
    let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
    let file = in_project(&root, "p", &format!("{SID}.jsonl"), &text);
    let (reader, _) = reader_over(vec![root]);
    assert_eq!(reader.title(SID), None, "no transcript found for it yet");
    assert_eq!(reader.read(SID), Some(reading(1_000)));
    assert_eq!(reader.title(SID).as_deref(), Some("Fix login"));
    // A span that starts inside the title's line reads no title out of its rest.
    assert_eq!(read_title_tail(&file, after + 10), None);
    assert_eq!(read_title_tail(&file, 0), None);
    assert_eq!(read_title_tail(&d.path().join("missing"), 1_000), None);
}

#[test]
fn roots_that_hold_nothing_are_no_reading() {
    let d = Dir::new();
    let (reader, _) = reader_over(vec![d.path().join("missing"), d.path().to_owned()]);
    assert_eq!(reader.read(SID), None);
    let (none, _) = reader_over(Vec::new());
    assert_eq!(none.read(SID), None);
}

// --- ContextSchedule ---

const A: &str = "aaaaaaaa-0000-4000-8000-000000000001";
const B: &str = "bbbbbbbb-0000-4000-8000-000000000002";

/// `ms` milliseconds into the test, on a monotonic clock.
fn t(ms: u64) -> Instant {
    static BASE: OnceLock<Instant> = OnceLock::new();
    *BASE.get_or_init(Instant::now) + Duration::from_millis(ms)
}

const INTERVAL_MS: u64 = WORKING_READ_INTERVAL.as_millis() as u64;

fn line(status: Status, sid: Option<&str>, key: Option<Key>) -> PulseInfo {
    PulseInfo { status, sid: sid.map(str::to_owned), key, ..PulseInfo::default() }
}

fn on(status: Status, sid: &str) -> PulseInfo {
    line(status, Some(sid), None)
}

fn status(s: &ContextSchedule, info: &PulseInfo, ms: u64) -> ContextStep {
    s.on_status(Some(info), t(ms))
}

fn initial() -> ContextSchedule {
    ContextSchedule::default()
}

/// A pane on session A whose first read has landed with `r`, at time 0.
fn settled(r: Option<ContextReading>) -> ContextSchedule {
    let asked = status(&initial(), &on(Status::Working, A), 0);
    assert_eq!(asked.read.as_deref(), Some(A), "premise of every test that starts here");
    asked.state.on_answer(A, r, t(0)).state
}

#[test]
fn the_first_line_of_a_session_reads_whatever_its_status() {
    for st in [Status::Working, Status::Done, Status::Waiting, Status::Idle] {
        let step = status(&initial(), &on(st, A), 5);
        assert_eq!(step.read.as_deref(), Some(A), "{st:?}");
        assert_eq!(step.state.sid.as_deref(), Some(A));
        assert_eq!(step.state.flight.as_deref(), Some(A));
        assert_eq!(step.state.last_read_at, Some(t(5)));
        assert_eq!(step.state.reading, None);
    }
}

#[test]
fn every_turn_end_reads_also_a_millisecond_after_the_last_read() {
    for st in [Status::Done, Status::Waiting, Status::Idle] {
        let step = status(&settled(Some(reading(100))), &on(st, A), 1);
        assert_eq!(step.read.as_deref(), Some(A), "{st:?}");
    }
}

#[test]
fn while_the_agent_works_it_reads_at_most_once_per_interval() {
    let s = settled(Some(reading(100)));
    assert_eq!(status(&s, &on(Status::Working, A), 1).read, None);
    assert_eq!(status(&s, &on(Status::Working, A), INTERVAL_MS - 1).read, None);
    let due = status(&s, &on(Status::Working, A), INTERVAL_MS);
    assert_eq!(due.read.as_deref(), Some(A));
    // …and the interval starts again from THAT read.
    let landed = due.state.on_answer(A, Some(reading(200)), t(INTERVAL_MS + 50)).state;
    assert_eq!(status(&landed, &on(Status::Working, A), 2 * INTERVAL_MS - 1).read, None);
    assert_eq!(status(&landed, &on(Status::Working, A), 2 * INTERVAL_MS).read.as_deref(), Some(A));
}

#[test]
fn the_interval_counts_from_when_a_read_started_also_one_a_turn_end_started() {
    let turn_end = status(&settled(Some(reading(100))), &on(Status::Done, A), 10_000);
    let landed = turn_end.state.on_answer(A, Some(reading(300)), t(19_000)).state;
    assert_eq!(status(&landed, &on(Status::Working, A), 10_000 + INTERVAL_MS - 1).read, None);
    assert_eq!(
        status(&landed, &on(Status::Working, A), 10_000 + INTERVAL_MS).read.as_deref(),
        Some(A)
    );
}

#[test]
fn a_line_that_reads_nothing_changes_nothing() {
    let s = settled(Some(reading(100)));
    assert_eq!(status(&s, &on(Status::Working, A), 1).state, s);
}

fn in_flight() -> ContextSchedule {
    status(&initial(), &on(Status::Working, A), 0).state
}

#[test]
fn no_second_read_starts_while_one_is_in_the_air() {
    let s = in_flight();
    for st in [Status::Working, Status::Done, Status::Waiting, Status::Idle] {
        assert_eq!(status(&s, &on(st, A), INTERVAL_MS * 2).read, None, "{st:?}");
    }
}

#[test]
fn turn_ends_meanwhile_are_owed_exactly_one_follow_up_read() {
    let mut s = in_flight();
    s = status(&s, &on(Status::Done, A), 10).state;
    s = status(&s, &on(Status::Waiting, A), 20).state;
    s = status(&s, &on(Status::Done, A), 30).state;
    let first = s.on_answer(A, Some(reading(100)), t(40));
    assert_eq!(first.read.as_deref(), Some(A));
    assert_eq!(first.state.flight.as_deref(), Some(A));
    assert!(!first.state.again);
    assert_eq!(first.state.last_read_at, Some(t(40)));
    assert_eq!(first.state.reading, Some(reading(100)));
    let second = first.state.on_answer(A, Some(reading(150)), t(50));
    assert_eq!(second.read, None);
    assert_eq!(second.state.flight, None);
    assert!(!second.state.again);
    assert_eq!(second.state.reading, Some(reading(150)));
}

#[test]
fn a_working_line_meanwhile_is_owed_none() {
    let s = status(&in_flight(), &on(Status::Working, A), INTERVAL_MS * 3).state;
    let landed = s.on_answer(A, Some(reading(100)), t(INTERVAL_MS * 3 + 1));
    assert_eq!(landed.read, None);
    assert_eq!(landed.state.flight, None);
}

#[test]
fn without_a_turn_end_in_between_a_landing_read_starts_nothing() {
    assert_eq!(in_flight().on_answer(A, Some(reading(100)), t(5)).read, None);
}

#[test]
fn the_reading_for_the_session_the_pane_is_on_is_shown() {
    assert_eq!(settled(Some(reading(232_300))).reading, Some(reading(232_300)));
}

#[test]
fn a_read_that_found_nothing_shows_nothing_also_over_an_earlier_reading() {
    let again = status(&settled(Some(reading(100))), &on(Status::Done, A), 5);
    assert_eq!(again.state.on_answer(A, None, t(6)).state.reading, None);
}

#[test]
fn an_answer_for_a_session_the_pane_left_is_dropped() {
    // Asked for A; before it lands the pane is on B.
    let asked = status(&initial(), &on(Status::Done, A), 0);
    let moved = status(&asked.state, &on(Status::Working, B), 1);
    assert_eq!(moved.read, None, "A's read is still in the air");
    let landed = moved.state.on_answer(A, Some(reading(999_999)), t(2));
    assert_eq!(landed.state.reading, None);
    assert_eq!(landed.state.sid.as_deref(), Some(B));
    // Negative control: the same answer, had the pane stayed on A, IS shown.
    let stayed = asked.state.on_answer(A, Some(reading(999_999)), t(2));
    assert_eq!(stayed.state.reading, Some(reading(999_999)));
}

#[test]
fn the_new_session_is_read_as_soon_as_the_old_read_landed() {
    let asked = status(&initial(), &on(Status::Done, A), 0);
    let moved = status(&asked.state, &on(Status::Working, B), 1);
    let landed = moved.state.on_answer(A, Some(reading(5)), t(2));
    assert_eq!(landed.read.as_deref(), Some(B));
    let next = landed.state.on_answer(B, Some(reading(7)), t(3)).state;
    assert_eq!(next.sid.as_deref(), Some(B));
    assert_eq!(next.reading, Some(reading(7)));
    assert_eq!(next.flight, None);
}

#[test]
fn another_session_clears_what_was_shown_at_once() {
    let step = status(&settled(Some(reading(100))), &on(Status::Working, B), 1);
    assert_eq!(step.state.reading, None);
    assert_eq!(step.state.sid.as_deref(), Some(B));
    // Its first line reads at once, although the old session read a millisecond ago.
    assert_eq!(step.read.as_deref(), Some(B));
}

#[test]
fn no_session_shows_nothing_and_reads_nothing() {
    let cases = [
        ("no status at all (the pane may not read)", None),
        ("the shell-exited badge", Some(line(Status::Exited, None, None))),
        ("the exited badge, even with a session id", Some(line(Status::Exited, Some(A), None))),
        ("a line that names no session", Some(line(Status::Done, None, None))),
        ("a working line that names no session", Some(line(Status::Working, None, None))),
    ];
    for (name, info) in cases {
        let step = settled(Some(reading(100))).on_status(info.as_ref(), t(1));
        assert_eq!(step.read, None, "{name}");
        assert_eq!(step.state, initial(), "{name}");
    }
}

#[test]
fn the_end_of_the_session_takes_the_reading_down() {
    let step =
        status(&settled(Some(reading(100))), &line(Status::Idle, Some(A), Some(Key::Idle)), 1);
    assert_eq!(step.read, None);
    assert_eq!(step.state, initial());
}

#[test]
fn the_start_of_a_session_is_live_and_reads() {
    let step =
        status(&settled(Some(reading(100))), &line(Status::Idle, Some(A), Some(Key::Ready)), 1);
    assert_eq!(step.read.as_deref(), Some(A));
    assert_eq!(step.state.reading, Some(reading(100)));
}

#[test]
fn an_answer_after_the_pane_lost_its_status_is_dropped_and_nothing_follows() {
    let mut s = status(&initial(), &on(Status::Working, A), 0).state;
    s = status(&s, &on(Status::Done, A), 1).state; // a follow-up is owed…
    assert!(s.again);
    s = s.on_status(None, t(2)).state; // …until the pane has no session any more
    assert_eq!((s.sid.as_deref(), s.flight.as_deref(), s.again), (None, Some(A), false));
    let landed = s.on_answer(A, Some(reading(100)), t(3));
    assert_eq!(landed.read, None);
    assert_eq!(landed.state, initial());
}

#[test]
fn the_same_session_back_after_an_exit_starts_from_nothing_and_reads() {
    let gone = status(&settled(Some(reading(100))), &line(Status::Exited, None, None), 1).state;
    let back = status(&gone, &on(Status::Working, A), 2);
    assert_eq!(back.state.reading, None);
    assert_eq!(back.read.as_deref(), Some(A));
}
