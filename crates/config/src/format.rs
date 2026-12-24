//! The text of a config file, byte for byte what Electron's `JSON.stringify(config, null, 2)`
//! writes: two-space indent, keys in their order, non-ASCII as is.
//!
//! serde_json's own pretty printer matches that except for some floats: it writes `1.5e-6` where
//! JavaScript writes `0.0000015`. So the numbers go through [`js_number`]; the rest is serde_json.
//! Reading goes through [`parse`], which takes two things `JSON.parse` takes and serde_json not.

use serde::Serialize;
use serde_json::Value;
use serde_json::ser::{Formatter, PrettyFormatter, Serializer};
use std::io::{self, Write};

/// `JSON.parse(text)`, also where serde_json alone refuses what JavaScript reads:
/// - An escaped lone surrogate reads as U+FFFD. Electron cuts a pane name with `slice(0, 32)`,
///   which can split an emoji, and `JSON.stringify` writes the half that is left as `\ud83d`.
/// - A number beyond f64 (`1e400`, Infinity in JavaScript) reads as `null`. That is what
///   `JSON.stringify` writes for it, and Electron's repair treats both alike (`Number.isFinite`).
pub fn parse(text: &str) -> serde_json::Result<Value> {
    serde_json::from_str(&lenient(text, "null"))
}

/// [`parse`], but a number beyond f64 reads as `[]`, for a reader that must tell Infinity from a
/// missing value the way `Number.isFinite` does (a transcript's token counts, where `null` counts
/// as 0 and Infinity drops the line). An array is neither a number, nor a string, nor an object,
/// so every check that refuses Infinity refuses it too.
pub fn parse_overflow_as_array(text: &str) -> serde_json::Result<Value> {
    serde_json::from_str(&lenient(text, "[]"))
}

/// `text` with those two spelled the way serde_json takes them, a number beyond f64 as
/// `overflow`; everything else as is.
fn lenient(text: &str, overflow: &str) -> String {
    let b = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let (mut i, mut copied, mut in_string) = (0, 0, false);
    while i < b.len() {
        let start = i;
        let mut with = None;
        match b[i] {
            b'"' => {
                in_string = !in_string;
                i += 1;
            }
            b'\\' if in_string => match unit_at(b, i) {
                // A pair is one character, which serde_json reads.
                Some(0xD800..=0xDBFF) if matches!(unit_at(b, i + 6), Some(0xDC00..=0xDFFF)) => {
                    i += 12
                }
                Some(0xD800..=0xDFFF) => {
                    i += 6;
                    with = Some("\\ufffd");
                }
                // Any other escape, `\"` and `\\` too: the escaped character is skipped.
                _ => i += 2,
            },
            b'-' | b'0'..=b'9' if !in_string => {
                while b.get(i).is_some_and(|c| b"0123456789.eE+-".contains(c)) {
                    i += 1;
                }
                let token = &text[start..i];
                if is_json_number(token) && token.parse::<f64>().is_ok_and(f64::is_infinite) {
                    with = Some(overflow);
                }
            }
            _ => i += 1,
        }
        if let Some(with) = with {
            out.push_str(&text[copied..start]);
            out.push_str(with);
            copied = i;
        }
    }
    out.push_str(&text[copied..]);
    out
}

/// Whether `t` is a number as JSON spells it, `-?(0|[1-9]\d*)(\.\d+)?([eE][+-]?\d+)?`. Rust's
/// float parser also takes `01e400`, `1.e400` and `-.5e400`, which `JSON.parse` refuses.
fn is_json_number(t: &str) -> bool {
    let digits = |s: &str| s.len() - s.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let t = t.strip_prefix('-').unwrap_or(t);
    let int = digits(t);
    if int == 0 || (int > 1 && t.starts_with('0')) {
        return false;
    }
    let mut rest = &t[int..];
    if let Some(r) = rest.strip_prefix('.') {
        let frac = digits(r);
        if frac == 0 {
            return false;
        }
        rest = &r[frac..];
    }
    if let Some(r) = rest.strip_prefix(['e', 'E']) {
        let r = r.strip_prefix(['+', '-']).unwrap_or(r);
        let exp = digits(r);
        if exp == 0 {
            return false;
        }
        rest = &r[exp..];
    }
    rest.is_empty()
}

/// The UTF-16 code unit of a `\uXXXX` escape starting at `at`.
fn unit_at(b: &[u8], at: usize) -> Option<u32> {
    let hex = b.get(at..at + 6)?.strip_prefix(b"\\u")?;
    if !hex.iter().all(u8::is_ascii_hexdigit) {
        return None; // from_str_radix would take a sign too
    }
    u32::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()
}

/// `JSON.stringify(v, null, 2)` of a JSON value or object.
pub fn to_pretty<T: Serialize + ?Sized>(v: &T) -> String {
    let mut out = Vec::new();
    let mut ser = Serializer::with_formatter(&mut out, JsFormatter(PrettyFormatter::new()));
    js_key_order(v).serialize(&mut ser).expect("a JSON value always serializes into memory");
    String::from_utf8(out).expect("serde_json writes UTF-8")
}

/// `JSON.stringify(v)`: no whitespace, numbers as JavaScript writes them.
pub fn to_compact<T: Serialize + ?Sized>(v: &T) -> String {
    let mut out = Vec::new();
    js_key_order(v)
        .serialize(&mut Serializer::with_formatter(&mut out, JsCompact))
        .expect("a JSON value always serializes into memory");
    String::from_utf8(out).expect("serde_json writes UTF-8")
}

/// `v` with every object's keys in the order a JavaScript object enumerates them, which is the
/// order `JSON.stringify` writes: array indices first and ascending, then the other keys as they
/// were inserted. serde_json keeps insertion order only, so `{"2":…,"1":…}` would stay as it is.
///
/// Made for JSON (`Value`, `Map`), which every caller passes. Any other `Serialize` goes through
/// `serde_json::to_value` first, so it reads as that `Value` would: an `f32` widened to `f64`, and
/// a `u128` beyond `u64` refused (a panic).
fn js_key_order<T: Serialize + ?Sized>(v: &T) -> Value {
    fn reorder(v: Value) -> Value {
        match v {
            Value::Object(map) => {
                let (mut index, rest): (Vec<_>, Vec<_>) = map
                    .into_iter()
                    .map(|(k, v)| (k, reorder(v)))
                    .partition(|(k, _)| array_index(k).is_some());
                index.sort_by_key(|(k, _)| array_index(k));
                Value::Object(index.into_iter().chain(rest).collect())
            }
            Value::Array(items) => Value::Array(items.into_iter().map(reorder).collect()),
            other => other,
        }
    }
    reorder(serde_json::to_value(v).expect("a JSON value always serializes into memory"))
}

/// The index a key stands for when ECMAScript counts it as an array index: the decimal of a
/// number below 2^32 - 1, without a sign or leading zeros (`"01"`, `"-1"` and `"4294967295"` are
/// ordinary keys).
fn array_index(key: &str) -> Option<u32> {
    let n: u32 = key.parse().ok()?;
    (n != u32::MAX && n.to_string() == key).then_some(n)
}

/// serde_json's compact output with JavaScript's numbers.
struct JsCompact;

impl Formatter for JsCompact {
    fn write_f64<W: ?Sized + Write>(&mut self, w: &mut W, value: f64) -> io::Result<()> {
        w.write_all(js_number(value).as_bytes())
    }

    // An integer as JavaScript holds it: a double, so past 2^53 the nearest one (`as f64` rounds
    // ties to even, as JavaScript reads the digits). serde_json would keep 9007199254740993 exact
    // where JSON.stringify writes 9007199254740992; below 2^53 both write the same digits.
    fn write_u64<W: ?Sized + Write>(&mut self, w: &mut W, value: u64) -> io::Result<()> {
        w.write_all(js_number(value as f64).as_bytes())
    }

    fn write_i64<W: ?Sized + Write>(&mut self, w: &mut W, value: i64) -> io::Result<()> {
        w.write_all(js_number(value as f64).as_bytes())
    }
}

/// A float as JavaScript's `Number.prototype.toString` writes it: the shortest digits that read
/// back as the same number, plain from 1e-6 up to below 1e21, with an exponent outside that range.
pub fn js_number(v: f64) -> String {
    if !v.is_finite() {
        return "null".into(); // what JSON.stringify writes for NaN and Infinity
    }
    if v == 0.0 {
        return "0".into(); // -0 included
    }
    // ryu picks the same shortest digits as JavaScript, ties to the even one included (Rust's own
    // `{:e}` rounds those up: 807126141181427.3 where JavaScript writes .2). Its text, "1.5e-7" or
    // "0.3" or "123.0", is taken apart into the digits and where the decimal point goes.
    let mut buf = ryu::Buffer::new();
    let text = buf.format_finite(v.abs());
    let (mantissa, exp) = text.split_once('e').unwrap_or((text, "0"));
    let (int, frac) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let all = format!("{int}{frac}");
    let digits = all.trim_start_matches('0').trim_end_matches('0');
    let trailing = all.trim_start_matches('0').len() - digits.len();
    let k = digits.len() as i32;
    // value = digits x 10^(n - k): the decimal point sits after the first `n` digits.
    let exp: i32 = exp.parse().expect("ryu writes an integer exponent");
    let n = exp - frac.len() as i32 + trailing as i32 + k;
    let body = if k <= n && n <= 21 {
        format!("{digits}{}", "0".repeat((n - k) as usize))
    } else if 0 < n && n <= 21 {
        format!("{}.{}", &digits[..n as usize], &digits[n as usize..])
    } else if -6 < n && n <= 0 {
        format!("0.{}{digits}", "0".repeat(-n as usize))
    } else {
        let e = n - 1;
        let sign = if e < 0 { '-' } else { '+' };
        if k == 1 {
            format!("{digits}e{sign}{}", e.abs())
        } else {
            format!("{}.{}e{sign}{}", &digits[..1], &digits[1..], e.abs())
        }
    };
    if v < 0.0 { format!("-{body}") } else { body }
}

/// serde_json's pretty printer (its default indent is two spaces) with JavaScript's floats.
struct JsFormatter<'a>(PrettyFormatter<'a>);

impl Formatter for JsFormatter<'_> {
    fn write_f64<W: ?Sized + Write>(&mut self, w: &mut W, value: f64) -> io::Result<()> {
        w.write_all(js_number(value).as_bytes())
    }

    // An integer as JavaScript holds it: a double, so past 2^53 the nearest one (`as f64` rounds
    // ties to even, as JavaScript reads the digits). serde_json would keep 9007199254740993 exact
    // where JSON.stringify writes 9007199254740992; below 2^53 both write the same digits.
    fn write_u64<W: ?Sized + Write>(&mut self, w: &mut W, value: u64) -> io::Result<()> {
        w.write_all(js_number(value as f64).as_bytes())
    }

    fn write_i64<W: ?Sized + Write>(&mut self, w: &mut W, value: i64) -> io::Result<()> {
        w.write_all(js_number(value as f64).as_bytes())
    }

    fn begin_array<W: ?Sized + Write>(&mut self, w: &mut W) -> io::Result<()> {
        self.0.begin_array(w)
    }

    fn end_array<W: ?Sized + Write>(&mut self, w: &mut W) -> io::Result<()> {
        self.0.end_array(w)
    }

    fn begin_array_value<W: ?Sized + Write>(&mut self, w: &mut W, first: bool) -> io::Result<()> {
        self.0.begin_array_value(w, first)
    }

    fn end_array_value<W: ?Sized + Write>(&mut self, w: &mut W) -> io::Result<()> {
        self.0.end_array_value(w)
    }

    fn begin_object<W: ?Sized + Write>(&mut self, w: &mut W) -> io::Result<()> {
        self.0.begin_object(w)
    }

    fn end_object<W: ?Sized + Write>(&mut self, w: &mut W) -> io::Result<()> {
        self.0.end_object(w)
    }

    fn begin_object_key<W: ?Sized + Write>(&mut self, w: &mut W, first: bool) -> io::Result<()> {
        self.0.begin_object_key(w, first)
    }

    fn begin_object_value<W: ?Sized + Write>(&mut self, w: &mut W) -> io::Result<()> {
        self.0.begin_object_value(w)
    }

    fn end_object_value<W: ?Sized + Write>(&mut self, w: &mut W) -> io::Result<()> {
        self.0.end_object_value(w)
    }
}

#[cfg(test)]
mod tests {
    use super::{js_number, parse, parse_overflow_as_array, to_compact, to_pretty};
    use serde_json::{Value, json};

    #[test]
    fn compact_is_json_stringify() {
        let v = json!({"b": [1, 0.0000015, 2.5e21, -0.0, 14.0], "a": {"s": "x\"y"}, "n": null});
        assert_eq!(to_compact(&v), r#"{"b":[1,0.0000015,2.5e+21,0,14],"a":{"s":"x\"y"},"n":null}"#);
    }

    #[test]
    fn integer_keys_come_first_and_ascending_as_in_javascript() {
        // Written by Electron 43: JSON.stringify(JSON.parse(text)) of this very text. "01", "-1"
        // and 2^32 - 1 are no array indices and keep their place.
        let text = r#"{"b":1,"2":2,"a":3,"1":4,"01":5,"4294967295":6,"4294967294":7,"-1":8,"0":{"z":1,"10":2,"9":3},"x":[{"3":1,"c":2,"0":3}]}"#;
        let electron = r#"{"0":{"9":3,"10":2,"z":1},"1":4,"2":2,"4294967294":7,"b":1,"a":3,"01":5,"4294967295":6,"-1":8,"x":[{"0":3,"3":1,"c":2}]}"#;
        let v = parse(text).unwrap();
        assert_eq!(to_compact(&v), electron);
        // No key or value here holds a space, so the pretty text without its layout is the same.
        assert_eq!(to_pretty(&v).replace(['\n', ' '], ""), electron);
    }

    #[test]
    fn an_integer_past_2_53_is_written_as_the_double_javascript_holds() {
        let text = r#"{"a":9007199254740993,"b":18446744073709551615,"c":-9007199254740993,"d":9007199254740992,"e":123456789012345678901}"#;
        // Electron 43: JSON.stringify(JSON.parse(text)).
        let want = r#"{"a":9007199254740992,"b":18446744073709552000,"c":-9007199254740992,"d":9007199254740992,"e":123456789012345680000}"#;
        let v = parse(text).unwrap();
        assert_eq!(to_compact(&v), want);
        assert_eq!(to_pretty(&v).replace(['\n', ' '], ""), want);
    }

    #[test]
    fn a_lone_surrogate_reads_as_the_replacement_character() {
        let r = char::REPLACEMENT_CHARACTER;
        let cases = [
            (r#""ab\ud83d""#, format!("ab{r}")),
            (r#""\ude00x""#, format!("{r}x")),
            (r#""\uD83D\u0041""#, format!("{r}A")),
            (r#""\ud83d\ud83d\ude00""#, format!("{r}\u{1F600}")),
            (r#""\ude00\ud83d""#, format!("{r}{r}")),
            // A real pair stays one character, an escaped backslash is not an escape.
            (r#""\ud83d\ude00""#, "\u{1F600}".to_string()),
            (r#""\\ud83d""#, r"\ud83d".to_string()),
            (r#""\"\ud83d""#, format!("\"{r}")),
        ];
        for (text, want) in cases {
            assert_eq!(parse(text).unwrap(), Value::String(want), "{text}");
        }
        // In a key as well.
        assert_eq!(parse(r#"{"a\udfff": 1}"#).unwrap(), json!({format!("a{r}"): 1}));
    }

    #[test]
    fn a_number_beyond_f64_reads_as_null() {
        let huge = format!("1{}", "0".repeat(400));
        let text = format!(
            r#"{{"sizes": [1e400, 1, -1E+400, 1.7976931348623159e308, {huge}], "n": 1e400,
                "small": [0.5e-400, 1e308, 1.7976931348623157e308], "s": "1e400"}}"#
        );
        let want = json!({
            "sizes": [null, 1, null, null, null],
            "n": null,
            "small": [0.0, 1e308, 1.7976931348623157e308],
            "s": "1e400"
        });
        assert_eq!(parse(&text).unwrap(), want);
    }

    #[test]
    fn the_overflow_variant_tells_infinity_from_null() {
        let text = r#"{"n": 1e400, "m": -1E+400, "z": null, "ok": 5, "s": "1e400", "a": [1e400]}"#;
        let want = json!({"n": [], "m": [], "z": null, "ok": 5, "s": "1e400", "a": [[]]});
        assert_eq!(parse_overflow_as_array(text).unwrap(), want);
        // Negative control: the plain parse reads both as null, which is the difference.
        assert_eq!(parse(text).unwrap()["n"], Value::Null);
        // Everything else is `parse`: a lone surrogate reads, a broken text stays refused.
        assert_eq!(parse_overflow_as_array(r#""\ud83d""#).unwrap(), json!("\u{fffd}"));
        assert!(parse_overflow_as_array(r#"{"a": 1e400"#).is_err());
    }

    #[test]
    fn what_json_parse_refuses_stays_refused() {
        for text in ["{nope", r#"{"a": 1e400"#, r#""\ud83d"#, r#""\u12""#, "[1e400,]", "-"] {
            assert!(parse(text).is_err(), "{text}");
        }
        // Rust's float parser takes these, JSON does not: no leading zero, no bare dot.
        for text in ["[01e400]", "[1.e400]", "[-.5e400]", "[1e+]", "[-1e400.5]", "[--1e400]"] {
            assert!(parse(text).is_err(), "{text}");
        }
    }

    #[test]
    fn numbers_are_written_as_javascript_writes_them() {
        let cases: [(f64, &str); 17] = [
            // Exactly between …427.2 and …427.3: JavaScript takes the even digit.
            (807126141181427.0 + 0.25, "807126141181427.2"),
            (0.30000000000000004, "0.30000000000000004"),
            (0.7, "0.7"),
            (1e-7, "1e-7"),
            (1.5e-7, "1.5e-7"),
            (0.0000015, "0.0000015"),
            (0.000001, "0.000001"),
            (0.00001, "0.00001"),
            (100.0, "100"),
            (123456789.123, "123456789.123"),
            (1.2345678901234568e20, "123456789012345680000"),
            (1e21, "1e+21"),
            (1.5e300, "1.5e+300"),
            (-0.5, "-0.5"),
            (-0.0, "0"),
            (5e-324, "5e-324"),
            (1.7976931348623157e308, "1.7976931348623157e+308"),
        ];
        for (v, want) in cases {
            assert_eq!(js_number(v), want, "{v:e}");
        }
    }

    #[test]
    fn numbers_round_trip_exactly() {
        // Layout sizes as Electron wrote them: parsed and written back digit for digit. The last
        // float needs serde_json's exact parser (`float_roundtrip`); the default one is 1 ulp off.
        let text = "{\n  \"sizes\": [\n    0.30000000000000004,\n    0.7,\n    1e-7,\n    \
                    0.0000015,\n    13,\n    -2,\n    3.1547907804716417e-31\n  ]\n}";
        let v: Value = serde_json::from_str(text).unwrap();
        assert_eq!(to_pretty(&v), text);
    }

    #[test]
    fn layout_matches_json_stringify() {
        let v = json!({"a": [], "b": {}, "c": [1, {"d": null, "e": true}], "f": "x"});
        let want = "{\n  \"a\": [],\n  \"b\": {},\n  \"c\": [\n    1,\n    {\n      \"d\": null,\n      \
                    \"e\": true\n    }\n  ],\n  \"f\": \"x\"\n}";
        assert_eq!(to_pretty(&v), want);
    }

    #[test]
    fn strings_are_escaped_as_json_stringify_escapes_them() {
        // Control characters, quote and backslash escaped (lowercase hex); everything else as is,
        // U+2028 and DEL included.
        let ch = |c: u32| char::from_u32(c).unwrap();
        let input: String = [ch(1), '\t', '"', '\\', 'ä', '€', ch(0x1F600), ch(0x2028), ch(0x7F)]
            .into_iter()
            .collect();
        let bs = '\\';
        let want =
            format!("\"{bs}u0001{bs}t{bs}\"{bs}{bs}ä€{}{}{}\"", ch(0x1F600), ch(0x2028), ch(0x7F));
        assert_eq!(to_pretty(&Value::String(input)), want);
        assert_eq!(to_pretty(&Value::String(ch(0x1F).to_string())), format!("\"{bs}u001f\""));
    }
}
