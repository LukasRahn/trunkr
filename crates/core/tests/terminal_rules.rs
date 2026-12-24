//! The terminal rules (`zoom`, `osc`, `paste`, `contrast`) against the Electron app's own code and
//! xterm.js's: the generator's random inputs from `FIXTURE_SEED`, compared as JSON text with their
//! answers, frozen as hashes in `fixtures/terminal-rules-electron.json`. Electron's
//! `pastePreview` texts were frozen without their lone surrogate halves, the one documented
//! difference: `paste_preview_lines` drops a pair the cut would split.

mod common;

use common::{Rng, digest};
use std::path::{Path, PathBuf};

use manifold_config::format::to_pretty;
use manifold_core::contrast::{
    contrast_ratio, ensure_contrast_ratio, relative_luminance, treat_glyph_as_background_color,
};
use manifold_core::osc::{
    decode_osc52_payload, is_local_osc7_host, parse_osc7_cwd, should_confirm_osc52,
};
use manifold_core::palette::Rgb;
use manifold_core::paste::{needs_multiline_paste_warning, paste_line_count, paste_preview_lines};
use manifold_core::zoom::{ZoomIntent, clamp_font_size, zoom_intent};
use serde_json::{Value, json};

impl Rng {
    /// Text from pieces that matter to the rules: line breaks, spaces of every kind, emoji,
    /// %-escapes, control characters.
    fn text(&mut self, pieces: &[&str], max: usize) -> String {
        (0..self.below(max + 1)).map(|_| self.pick(pieces)).collect()
    }

    fn color(&mut self) -> [u8; 3] {
        let mut channel = || match self.below(6) {
            0 => 0,
            1 => 255,
            _ => self.below(256) as u8,
        };
        [channel(), channel(), channel()]
    }
}

const PASTE: &[&str] = &[
    "a",
    "npm test",
    " ",
    "\t",
    "\r",
    "\n",
    "\r\n",
    "\u{a0}",
    "\u{2003}",
    "\u{3000}",
    "\u{feff}",
    "\u{85}",
    "\u{b}",
    "\u{2028}",
    "\u{1f600}",
    "\u{e4}",
    "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
    "\u{1f600}\u{1f600}\u{1f600}\u{1f600}\u{1f600}\u{1f600}\u{1f600}\u{1f600}\u{1f600}\u{1f600}",
];
const URL: &[&str] = &[
    "/",
    "a",
    "home",
    "C:",
    "c:",
    "\\",
    "%20",
    "%2F",
    "%C3%A4",
    "%C3",
    "%ZZ",
    "%",
    "%0A",
    "%7F",
    "%E2%82%AC",
    "%F0%9F%98%80",
    "%ED%A0%80",
    "%C0%AF",
    "%f8%80%80%80%80",
    "\n",
    "\u{2028}",
    "\u{1}",
    "\u{e4}",
    " ",
    "file:",
];
const B64: &[&str] = &[
    "Q", "UU", "=", "==", " ", "\n", "\t", "\r", "\u{c}", "\u{b}", "+", "/", "-", "_", "*",
    "\u{e4}", "aGVsbG8", "77u/", "/w", "w6Q",
];

fn base64(bytes: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, b)| n | u32::from(*b) << (16 - 8 * i));
        for i in 0..4 {
            out.push(if i <= chunk.len() {
                A[(n >> (18 - 6 * i)) as usize & 63] as char
            } else {
                '='
            });
        }
    }
    out
}

fn random_case(r: &mut Rng) -> Value {
    match r.below(13) {
        0 => {
            json!({"fn": "clampFontSize", "current": r.below(50) as f64 + r.pick(&[0.0, 0.5]), "delta": r.pick(&[-1.0, 1.0, 0.0, -10.0, 30.0])})
        }
        1 => {
            json!({"fn": "zoomIntent", "key": r.pick(&["+", "=", "-", "_", "0", "1", "Add", "", "+="]), "primary": r.chance(80)})
        }
        2 => {
            let host = r.pick(&["", "pc", "PC", "localhost", "h\nx", "\u{c4}rger"]);
            // Mostly well-formed: a path after the host, now and then a drive in it.
            let path = format!(
                "{}{}{}",
                r.pick(&["/", "/", "/", ""]),
                r.pick(&["", "", "C:/", "c:\\", "C:", "/"]),
                r.text(URL, 8)
            );
            let mut raw = format!(
                "{}{host}{path}",
                r.pick(&["file://", "file://", "file://", "file:/", "FILE://", ""])
            );
            // Now and then right at the 4096 limit, counted in UTF-16 units: an emoji counts two.
            if r.chance(10) {
                let tail = r.pick(&["", "\u{e4}", "\u{20ac}", "\u{1f600}", "\u{1f600}\u{1f600}"]);
                let units = |s: &str| s.chars().map(char::len_utf16).sum::<usize>();
                let target = 4093 + r.below(6);
                let pad = target - "file:///".len() - units(tail);
                raw = format!("file:///{}{tail}", "a".repeat(pad));
            }
            json!({"fn": "osc7", "raw": raw})
        }
        3 => {
            json!({"fn": "localHost", "host": r.pick(&["", "pc", "PC", "LocalHost", "server", "\u{c4}rger", "\u{e4}rger"]),
            "hostname": r.pick(&["PC", "pc", "\u{c4}RGER"])})
        }
        4 | 5 => {
            let data = if r.chance(60) {
                let bytes: Vec<u8> = (0..r.below(12))
                    .map(|_| r.pick(&[b'a', 0xc3, 0xa4, 0xef, 0xbb, 0xbf, 0xff, 0x80, 0, b'\n']))
                    .collect();
                let mut b64 = base64(&bytes);
                if r.chance(20) {
                    b64 = b64.trim_end_matches('=').into();
                }
                format!("{};{b64}", r.pick(&["c", "", "pc", "0"]))
            } else if r.chance(30) {
                r.pick(&["c;?", "?", "c;", ";", "c;??", "c;?=", "pc;?"]).to_owned()
            } else {
                format!("{}{}", r.pick(&["c;", ";", "", "c;?", "p;"]), r.text(B64, 6))
            };
            json!({"fn": "osc52", "data": data})
        }
        6 => {
            let now = r.below(500) as f64 + 200.0;
            // Around the window's edge as often as anywhere else.
            let last = match r.below(5) {
                0 => Value::Null,
                1 | 2 => json!(now - r.pick(&[119.0, 120.0, 120.5, 121.0, 119.999])),
                _ => json!(r.below(700) as f64),
            };
            json!({"fn": "confirm52", "now": now, "last": last})
        }
        7 => json!({"fn": "pasteWarn", "text": r.text(PASTE, 8)}),
        8 => json!({"fn": "pasteCount", "text": r.text(PASTE, 8)}),
        9 => {
            json!({"fn": "pastePreview", "text": r.text(PASTE, 10), "max": r.below(5), "len": r.below(71)})
        }
        10 => json!({"fn": "lum", "rgb": r.color()}),
        11 => {
            json!({"fn": "contrast", "bg": r.color(), "fg": r.color(), "ratio": r.pick(&[4.5, 2.25, 1.0, 7.0, 21.0, 30.0])})
        }
        _ => {
            json!({"fn": "glyphBg", "cp": r.pick(&[0x2500u32, 0x259f, 0x25a0, 0x24ff, 0xe0a4, 0xe0d6, 0xe0d7, 0xe0a3, 0x41, 0x1f600])})
        }
    }
}

/// Corners the generator rarely reaches.
fn fixed_cases() -> Vec<Value> {
    vec![
        // Length 0: JavaScript's `slice(0, -1)`.
        json!({"fn": "pastePreview", "text": "abc\ndef", "max": 3, "len": 0}),
        json!({"fn": "pastePreview", "text": "abc", "max": 1, "len": 1}),
        // The cut through an emoji: Electron keeps half of it, taken out before comparing.
        json!({"fn": "pastePreview", "text": "ab\u{1f600}cd", "max": 1, "len": 4}),
        json!({"fn": "osc52", "data": "c;?"}),
        json!({"fn": "osc52", "data": "c;\taGk=\r\n"}),
        json!({"fn": "contrast", "bg": [26, 26, 26], "fg": [26, 26, 26], "ratio": 4.5}),
    ]
}

fn cases(seed: u64, count: usize) -> Vec<Value> {
    let mut r = Rng(seed | 1);
    let random = (0..count).map(|_| random_case(&mut r));
    fixed_cases().into_iter().chain(random).collect()
}

fn rgb(v: &Value) -> Rgb {
    let c = |i: usize| v[i].as_u64().unwrap() as u8;
    Rgb { r: c(0), g: c(1), b: c(2) }
}

/// One case through the native code.
fn run(c: &Value) -> String {
    let s = |key: &str| c[key].as_str().unwrap();
    let f = |key: &str| c[key].as_f64().unwrap();
    let out = match s("fn") {
        "clampFontSize" => json!(clamp_font_size(f("current"), f("delta"))),
        "zoomIntent" => {
            json!(zoom_intent(s("key"), c["primary"].as_bool().unwrap()).map(|z| match z {
                ZoomIntent::In => "in",
                ZoomIntent::Out => "out",
                ZoomIntent::Reset => "reset",
            }))
        }
        "osc7" => parse_osc7_cwd(s("raw"))
            .map_or(Value::Null, |c| json!({"host": c.host, "path": c.path})),
        "localHost" => json!(is_local_osc7_host(s("host"), s("hostname"))),
        "osc52" => json!(decode_osc52_payload(s("data"))),
        "confirm52" => json!(should_confirm_osc52(f("now"), c["last"].as_f64())),
        "pasteWarn" => json!(needs_multiline_paste_warning(s("text"))),
        "pasteCount" => json!(paste_line_count(s("text"))),
        "pastePreview" => {
            let (max, len) =
                (c["max"].as_u64().unwrap() as usize, c["len"].as_u64().unwrap() as usize);
            json!(paste_preview_lines(s("text"), max, len))
        }
        "lum" => json!(relative_luminance(rgb(&c["rgb"]))),
        "ratio" => json!(contrast_ratio(f("l1"), f("l2"))),
        "contrast" => ensure_contrast_ratio(rgb(&c["bg"]), rgb(&c["fg"]), f("ratio"))
            .map_or(Value::Null, |x| json!([x.r, x.g, x.b])),
        "glyphBg" => json!(treat_glyph_as_background_color(c["cp"].as_u64().unwrap() as u32)),
        other => panic!("unknown fn {other}"),
    };
    to_pretty(&out)
}

fn compare(cases: &[Value], electron: &[String], hashed: bool) {
    assert_eq!(cases.len(), electron.len());
    let mut differ = 0;
    for (case, want) in cases.iter().zip(electron) {
        let text = run(case);
        let got = if hashed { digest(&text) } else { text.clone() };
        if &got != want {
            differ += 1;
            if differ <= 5 {
                eprintln!("{case}\n--- native:\n{text}\n--- electron:\n{want}\n");
            }
        }
    }
    assert_eq!(differ, 0, "{differ} of {} cases differ from Electron", cases.len());
}

const FIXTURE_SEED: u64 = 0x1370_0011;
const FIXTURE_CASES: usize = 3000;

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("terminal-rules-electron.json")
}

#[test]
fn every_rule_answers_as_electrons() {
    let frozen: Value = serde_json::from_str(&std::fs::read_to_string(fixture()).unwrap()).unwrap();
    let cases = cases(FIXTURE_SEED, FIXTURE_CASES);
    assert_eq!(
        frozen["cases"].as_str(),
        Some(digest(&serde_json::to_string(&cases).unwrap()).as_str()),
        "the generator changed: its cases no longer match the frozen answers"
    );
    let answers: Vec<String> = serde_json::from_value(frozen["answers"].clone()).unwrap();
    compare(&cases, &answers, true);
}
