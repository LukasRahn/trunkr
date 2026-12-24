//! The merge against the Electron app's own answers. `fixtures/sync-merge-electron.json` is
//! `src/shared/__golden__/sync-merge.json` at 1d9af70f, unchanged, and this file is its generator
//! (`src/shared/sync-merge.golden.test.ts` there) in Rust:
//! - the base x mine x theirs truth table for one entry,
//! - the same table as one list, in every list field at once (so the order is pinned too),
//! - the named list shapes,
//! - a seeded random matrix of 4000 merges, compared by its digest.
//!
//! Settings are the same on all three sides, so only list conflicts appear. Without a `now`
//! Electron caps nothing; `u64::MAX` does the same here.

use manifold_config::format::to_compact;
use manifold_sync::payload::{Conflict, merge};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

const FIELDS: [&str; 5] = ["claudeAccounts", "sshProfiles", "sshGroups", "workspaces", "favorites"];
const WINNERS: [&str; 2] = ["mine", "theirs"];

fn golden() -> Value {
    serde_json::from_str(include_str!("fixtures/sync-merge-electron.json")).unwrap()
}

/// The stamps that make `winner` the newer side: mine 20 vs theirs 10, or the other way round.
fn stamps(winner: &str) -> (u64, u64) {
    if winner == "mine" { (20, 10) } else { (10, 20) }
}

/// A payload with these lists. A `null` list stands for `undefined`: the key is left out.
fn payload(lists: &Value, updated_at: u64) -> Value {
    let mut p = json!({
        "schema": 4, "settings": {"theme": "graphite", "fontSize": 14},
        "claudeAccounts": [], "sshProfiles": [], "sshGroups": [], "workspaces": [], "favorites": []
    });
    let o = p.as_object_mut().unwrap();
    for (k, v) in lists.as_object().unwrap() {
        if v.is_null() {
            o.shift_remove(k);
        } else {
            o.insert(k.clone(), v.clone());
        }
    }
    o.insert("updatedAt".into(), updated_at.into());
    p
}

/// One entry of `field` with identity `key` and content variant `v`.
fn entry(field: &str, key: &str, v: &str) -> Value {
    match field {
        "claudeAccounts" => json!({"id": key, "name": format!("acct-{v}"), "kind": "api-key",
            "apiKeyPlain": format!("sk-{v}")}),
        "sshProfiles" => json!({"id": key, "name": format!("ssh-{v}"), "host": format!("h-{v}"),
            "passwordPlain": format!("pw-{v}")}),
        "sshGroups" => json!({"id": key, "name": format!("group-{v}"), "memberIds": [v]}),
        "workspaces" => json!({"id": key, "name": format!("ws-{v}"), "rootCwd": format!("/w/{v}"),
            "grid": {"rows": 1, "cols": 1}, "lastOpenedAt": 1}),
        _ => json!({"label": format!("fav-{v}"), "path": key}),
    }
}

/// Electron's `lists(run(...))`: the lists, the session bag and the conflicts as `JSON.stringify`
/// writes them, or what a throw leaves.
fn run(base: Option<&Value>, mine: &Value, theirs: &Value) -> String {
    let Some(m) = merge(base, mine, theirs, u64::MAX) else {
        return r#"{"threw":"TypeError"}"#.into();
    };
    let p = &m.payload;
    let mut out = Map::new();
    out.insert("claudeAccounts".into(), p["claudeAccounts"].clone());
    if let Some(sessions) = p.get("claudeSessions") {
        out.insert("claudeSessions".into(), sessions.clone());
    }
    for field in ["sshProfiles", "sshGroups", "workspaces", "favorites"] {
        out.insert(field.into(), p[field].clone());
    }
    out.insert("conflicts".into(), m.conflicts.iter().map(Conflict::to_json).collect());
    to_compact(&Value::Object(out))
}

/// Every base x mine x theirs state of one entry, named as Electron names them.
fn combos() -> Vec<(String, [&'static str; 3])> {
    let mut out = Vec::new();
    for b in ["-", "X", "Y"] {
        for m in ["-", "X", "Y", "Z"] {
            for t in ["-", "X", "Y", "Z"] {
                out.push((format!("b={b} m={m} t={t}"), [b, m, t]));
            }
        }
    }
    out
}

fn at(field: &str, key: &str, v: &str) -> Vec<Value> {
    if v == "-" { vec![] } else { vec![entry(field, key, v)] }
}

/// The workspace `w` in state `v` (`-`: none), as the only entry of a payload.
fn one(v: &str, stamp: u64) -> Value {
    payload(&json!({ "workspaces": at("workspaces", "w", v) }), stamp)
}

/// Our table against Electron's: the same cases, the same answer for each.
fn assert_same(what: &str, ours: &Map<String, Value>, golden: &Value) {
    let golden = golden.as_object().unwrap();
    let (mut a, mut b): (Vec<_>, Vec<_>) = (ours.keys().collect(), golden.keys().collect());
    a.sort();
    b.sort();
    assert_eq!(a, b, "{what}: the same cases");
    for (case, answer) in ours {
        assert_eq!(answer, &golden[case], "{what}: {case}");
    }
}

#[test]
fn one_entry_in_every_state() {
    let mut out = Map::new();
    for winner in WINNERS {
        let (sm, st) = stamps(winner);
        for (name, [b, m, t]) in combos() {
            let r = merge(Some(&one(b, 1)), &one(m, sm), &one(t, st), u64::MAX).unwrap();
            let listed = r.payload["workspaces"].as_array().unwrap();
            let names: Value = listed.iter().map(|w| w["name"].clone()).collect();
            let conflicts: Value = r.conflicts.iter().map(Conflict::to_json).collect();
            let answer = format!("{} | {}", to_compact(&names), to_compact(&conflicts));
            out.insert(format!("{name} newer={winner}"), answer.into());
        }
    }
    assert_same("truth table", &out, &golden()["truthTable"]);
}

#[test]
fn the_whole_table_as_one_list_in_every_field() {
    let side = |pick: usize| {
        let mut lists = Map::new();
        for field in FIELDS {
            let mut entries = Vec::new();
            for (i, (_, states)) in combos().iter().enumerate() {
                let key = if field == "favorites" { format!("/fav/{i}") } else { format!("k{i}") };
                entries.extend(at(field, &key, states[pick]));
            }
            lists.insert(field.into(), entries.into());
        }
        // Every account on a side has a login session there, so the pruning is pinned too.
        let label = ["b", "m", "t"][pick];
        let mut sessions = Map::new();
        for a in lists["claudeAccounts"].as_array().unwrap() {
            let creds = format!("creds-{label}-{}", a["name"].as_str().unwrap());
            sessions.insert(a["id"].as_str().unwrap().into(), creds.into());
        }
        lists.insert("claudeSessions".into(), sessions.into());
        Value::Object(lists)
    };
    let mut out = Map::new();
    for winner in WINNERS {
        let (sm, st) = stamps(winner);
        let r = run(Some(&payload(&side(0), 1)), &payload(&side(1), sm), &payload(&side(2), st));
        out.insert(winner.into(), r.into());
    }
    assert_same("combined", &out, &golden()["combined"]);
}

/// Electron's `ws(id, name, extra)`; a `null` id is `undefined`, which leaves the key out.
fn ws_with(id: Value, name: &str, extra: Value) -> Value {
    let mut w = Map::new();
    if !id.is_null() {
        w.insert("id".into(), id);
    }
    w.insert("name".into(), name.into());
    w.insert("rootCwd".into(), format!("/w/{name}").into());
    w.insert("grid".into(), json!({"rows": 1, "cols": 1}));
    w.insert("lastOpenedAt".into(), 1.into());
    for (k, v) in extra.as_object().unwrap() {
        w.insert(k.clone(), v.clone());
    }
    Value::Object(w)
}

fn ws(id: &str, name: &str) -> Value {
    ws_with(id.into(), name, json!({}))
}

fn keyless(name: &str) -> Value {
    ws_with(Value::Null, name, json!({}))
}

/// Electron's `W(...)`: lists with only these workspaces.
fn w(entries: &[&Value]) -> Value {
    json!({ "workspaces": entries })
}

fn group(id: &str, name: &str, members: &[&str]) -> Value {
    json!({"id": id, "name": name, "memberIds": members})
}

fn login(id: &str, name: &str) -> Value {
    json!({"id": id, "name": name, "kind": "login"})
}

fn account(key: &str) -> Value {
    json!({"id": "a1", "name": "K", "kind": "api-key", "apiKeyPlain": key})
}

fn fav(label: &str, path: &str) -> Value {
    json!({"label": label, "path": path})
}

/// name, base (`None`: no base), mine, theirs.
type Scenario = (&'static str, Option<Value>, Value, Value);

/// Electron's `SCENARIOS`, in its order.
fn scenarios() -> Vec<Scenario> {
    let (a, b, c) = (ws("a", "A"), ws("b", "B"), ws("c", "C"));
    let (a1, a2, b2) = (ws("a", "A1"), ws("a", "A2"), ws("b", "B2"));
    let (d1, d2, d3) = (ws("d", "D1"), ws("d", "D2"), ws("d", "D3"));
    let (d2m, d2t) = (ws("d", "D2m"), ws("d", "D2t"));
    let (m, t, n) = (ws("m", "M"), ws("t", "T"), ws("n", "N"));
    let (x, y, z) = (ws("x", "X"), ws("y", "Y"), ws("z", "Z"));
    let (k0, k1, k2) = (keyless("K0"), keyless("K1"), keyless("K2"));
    let (kk, ll) = (keyless("K"), keyless("L"));
    let none = w(&[]);
    let (abc, ab, dups) = (w(&[&a, &b, &c]), w(&[&a, &b]), w(&[&d1, &d2]));
    let (only_a, only_b) = (w(&[&a]), w(&[&b]));
    let empties = w(&[&ws("", "E1"), &ws("", "E2")]);
    // Workspace a with its keys in other orders.
    let reordered = json!({"name": "A", "id": "a", "rootCwd": "/w/A",
        "grid": {"rows": 1, "cols": 1}, "lastOpenedAt": 1});
    let shuffled = json!({"rootCwd": "/w/A", "id": "a", "name": "A", "grid": {"rows": 1, "cols": 1},
        "lastOpenedAt": 1});
    let future = ws_with("a".into(), "A", json!({"futureField": 1}));
    let num = ws_with(5.into(), "Num", json!({}));
    let (proto, proto2) = (ws("__proto__", "P"), ws("__proto__", "P2"));
    let (ctor, has_own) = (ws("constructor", "C"), ws("hasOwnProperty", "H"));
    let protos = w(&[&proto, &ctor]);
    let interleaved = w(&[&kk, &d1, &d2, &ll]);
    let (nul, forged) = (ws("\u{0}missing:0", "RealNul"), ws("\u{0}dup:d:0", "Forged"));
    let kl = keyless("Keyless");
    let junk = json!({"workspaces": [0, "", false, a]});
    let junk_t = json!({"workspaces": ["", a]});
    let s = json!({"claudeAccounts": [account("sk")],
        "sshProfiles": [{"id": "s1", "name": "p", "host": "h", "passwordPlain": "pw"}]});
    let u = json!({"claudeAccounts": [{"id": "a1", "name": "K", "kind": "api-key"}],
        "sshProfiles": [{"id": "s1", "name": "p", "host": "h"}]});
    let p_base = json!({"sshProfiles": [{"id": "s1", "name": "p", "host": "h",
        "passwordPlain": "pw"}]});
    let p_mine = json!({"sshProfiles": [{"id": "s1", "name": "p", "host": "h"}]});
    let p_peer = json!({"sshProfiles": [{"id": "s1", "name": "p", "host": "h2",
        "passwordPlain": "pw"}]});
    let acc = acc_one(account("sk"));
    let (acc_m, acc_t) = (acc_one(account("sk-m")), acc_one(account("sk-t")));
    let fb = json!({"favorites": [fav("A", "/a"), fav("B", "/b")]});
    let fm = json!({"favorites": [fav("A renamed", "/a"), fav("B", "/b")]});
    let ft = json!({"favorites": [fav("A", "/a"), fav("B", "/b2")]});
    let fid = json!({"favorites": [{"label": "X", "path": "/p", "id": "same"},
        {"label": "Y", "path": "/q", "id": "same"}]});
    let fx = json!({"favorites": [fav("X", "/p")]});
    let fe = json!({"favorites": [fav("E", ""), {"label": "M"}, fav("E2", "")]});
    let fe_t = json!({"favorites": [fav("E", "")]});
    let wp = json!({"workspaces": [{"path": "/x", "name": "P1"}, {"path": "/x", "name": "P2"}]});
    let (g1, g2) = (group("g1", "G", &[]), group("g2", "G2", &["s1"]));
    let (groups, gone) = (json!({ "sshGroups": [g1] }), json!({"sshGroups": null}));
    let more_groups = json!({ "sshGroups": [g1, g2] });
    let sl_base = json!({ "claudeAccounts": [login("a1", "L"), login("a2", "L2")] });
    let sl_mine = json!({ "claudeAccounts": [login("a2", "L2"), login("a3", "L3")],
        "claudeSessions": {"a1": "m1", "a2": "m2", "a3": "m3"} });
    let sl_theirs = json!({ "claudeAccounts": [login("a1", "L"), login("a2", "L2")],
        "claudeSessions": {"a1": "t1", "a2": "t2", "a9": "t9"} });
    let every_base = json!({ "claudeAccounts": [login("a", "A")],
        "sshProfiles": [{"id": "s", "name": "S", "host": "h"}], "workspaces": [ws("w", "W")],
        "favorites": [fav("F", "/f")], "sshGroups": [group("g", "G", &["s"])] });
    let every_mine = json!({ "claudeAccounts": [login("a", "A-m")], "sshProfiles": [],
        "workspaces": [ws("w", "W"), ws("w2", "W2")], "favorites": [fav("F-m", "/f")],
        "sshGroups": [group("g", "G", &["s"])] });
    let every_theirs = json!({ "claudeAccounts": [login("a", "A-t")],
        "sshProfiles": [{"id": "s", "name": "S-t", "host": "h"}], "workspaces": [],
        "favorites": [fav("F", "/f")], "sshGroups": [group("g", "G-t", &[])] });
    vec![
        ("reorder-mine", Some(abc.clone()), w(&[&c, &a, &b]), abc.clone()),
        ("reorder-theirs", Some(abc.clone()), abc.clone(), w(&[&c, &b, &a])),
        ("reorder-both-plus-adds", Some(ab.clone()), w(&[&m, &b, &a]), w(&[&t, &a, &b2])),
        ("theirs-only-keys-follow-mine", None, only_a.clone(), w(&[&z, &a, &y])),
        ("add-add-same", Some(none.clone()), w(&[&n]), w(&[&n])),
        ("add-add-different", Some(none.clone()), w(&[&ws("n", "Mine")]), w(&[&ws("n", "Theirs")])),
        ("delete-mine-modify-theirs", Some(only_a.clone()), none.clone(), w(&[&a2])),
        ("modify-mine-delete-theirs", Some(only_a.clone()), w(&[&a2]), none.clone()),
        ("delete-both", Some(ab.clone()), only_b.clone(), only_b.clone()),
        ("everything-deleted-one-side", Some(ab.clone()), none.clone(), ab.clone()),
        ("dup-in-mine", Some(none.clone()), dups.clone(), none.clone()),
        ("dup-in-theirs", Some(none.clone()), none.clone(), dups.clone()),
        ("dup-in-base", Some(dups.clone()), w(&[&d1]), w(&[&d1])),
        ("dup-in-all-same", Some(dups.clone()), dups.clone(), dups.clone()),
        ("dup-in-all-second-edited", Some(dups.clone()), w(&[&d1, &d2m]), w(&[&d1, &d2t])),
        ("dup-triple-mine", Some(none.clone()), w(&[&d1, &x, &d2, &d3]), w(&[&d1])),
        ("dup-shifted-position", Some(w(&[&a, &d1, &d2])), dups.clone(), w(&[&a, &d1, &d2])),
        ("keyless-mine", Some(none.clone()), w(&[&k1, &k2]), none.clone()),
        ("keyless-both-same", Some(none.clone()), w(&[&k1]), w(&[&k1])),
        ("keyless-both-different", Some(w(&[&k0])), w(&[&k1]), w(&[&k2])),
        ("keyless-position-shift", Some(w(&[&k1, &k2])), w(&[&k2]), w(&[&k1, &k2])),
        ("empty-id-both", Some(none.clone()), empties.clone(), empties),
        ("keyless-and-dup-interleaved", Some(none.clone()), interleaved, w(&[&kk, &d1])),
        ("missing-base-disjoint", None, only_a.clone(), only_b),
        ("missing-base-overlap-same", None, only_a.clone(), only_a.clone()),
        ("missing-base-overlap-different", None, w(&[&a1]), w(&[&a2])),
        ("missing-base-one-side-empty", None, none.clone(), ab.clone()),
        ("property-order-differs", Some(only_a.clone()), w(&[&reordered]), only_a.clone()),
        ("property-order-differs-both", Some(only_a.clone()), w(&[&reordered]), w(&[&shuffled])),
        ("unknown-field-from-newer-client", Some(only_a.clone()), only_a.clone(), w(&[&future])),
        // `pinned: undefined` is no key at all once it is JSON.
        ("undefined-valued-field", Some(only_a.clone()), only_a, w(&[&a2])),
        ("numeric-vs-string-id", Some(none.clone()), w(&[&num]), w(&[&ws("5", "Str")])),
        ("prototype-named-ids", Some(protos), w(&[&proto2, &ctor]), w(&[&proto, &has_own])),
        ("real-id-shaped-like-a-synthetic-key", Some(none.clone()), w(&[&nul]), w(&[&kl])),
        ("real-id-shaped-like-a-dup-key", Some(none.clone()), dups, w(&[&forged])),
        ("junk-elements", Some(none.clone()), junk, junk_t),
        ("null-element-throws", Some(none.clone()), json!({"workspaces": [null]}), none.clone()),
        ("string-element", Some(none.clone()), json!({"workspaces": ["abc"]}), none.clone()),
        ("unreadable-secret-strip-wins-as-mine-edit", Some(s.clone()), u, s),
        ("unreadable-secret-vs-peer-edit", Some(p_base), p_mine, p_peer),
        ("secret-changed-both", Some(acc), acc_m, acc_t),
        ("favorites-keyed-by-path", Some(fb), fm, ft),
        ("favorites-id-is-not-the-key", Some(none.clone()), fid, fx),
        ("favorites-empty-and-missing-path", Some(none.clone()), fe, fe_t),
        ("workspace-path-is-not-the-key", Some(none.clone()), wp, none),
        ("groups-absent-on-theirs", Some(groups.clone()), more_groups, gone.clone()),
        ("groups-absent-on-base-and-theirs", Some(gone.clone()), groups.clone(), gone),
        ("groups-emptied-on-theirs", Some(groups.clone()), groups, json!({"sshGroups": []})),
        ("sessions-follow-merged-accounts", Some(sl_base), sl_mine, sl_theirs),
        ("every-field-at-once", Some(every_base), every_mine, every_theirs),
    ]
}

fn acc_one(account: Value) -> Value {
    json!({ "claudeAccounts": [account] })
}

#[test]
fn the_named_list_shapes() {
    let mut out = Map::new();
    for (name, base, mine, theirs) in scenarios() {
        for winner in WINNERS {
            let (sm, st) = stamps(winner);
            let base = base.as_ref().map(|b| payload(b, 1));
            let r = run(base.as_ref(), &payload(&mine, sm), &payload(&theirs, st));
            out.insert(format!("{name} newer={winner}"), r.into());
        }
    }
    assert_same("scenarios", &out, &golden()["scenarios"]);
}

/// mulberry32, Electron's `prng`: the same numbers from the same seed.
struct Rng(u32);

impl Rng {
    fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x6d2b_79f5);
        let mut t = self.0;
        t = (t ^ (t >> 15)).wrapping_mul(t | 1);
        t ^= t.wrapping_add((t ^ (t >> 7)).wrapping_mul(t | 61));
        f64::from(t ^ (t >> 14)) / 4_294_967_296.0
    }

    fn pick<T: Copy>(&mut self, xs: &[T]) -> T {
        xs[(self.next() * xs.len() as f64).floor() as usize]
    }

    /// Up to four entries; keys from a small pool, the empty one and none included, so
    /// duplicates and collisions are common.
    fn list(&mut self, field: &str) -> Vec<Value> {
        let n = (self.next() * 5.0).floor() as usize;
        let mut out = Vec::new();
        for _ in 0..n {
            let k = self.pick(&[Some("a"), Some("b"), Some("c"), Some("d"), Some(""), None]);
            let mut e = entry(field, k.unwrap_or("x"), self.pick(&["1", "2", "3"]));
            if k.is_none() {
                let key = if field == "favorites" { "path" } else { "id" };
                e.as_object_mut().unwrap().shift_remove(key);
            }
            out.push(e);
        }
        out
    }

    /// A side made from `from` by small edits, so one-sided changes dominate.
    fn derive(&mut self, field: &str, from: &[Value]) -> Vec<Value> {
        let r = self.next();
        if r < 0.25 {
            return from.to_vec();
        }
        if r < 0.4 {
            return self.list(field);
        }
        let kept: Vec<&Value> = from.iter().filter(|_| self.next() > 0.2).collect();
        let mut out = Vec::new();
        for e in kept {
            let mut e = e.clone();
            if self.next() < 0.2 {
                e["name"] = format!("edit-{}", self.pick(&["1", "2", "3"])).into();
                e["label"] = format!("edit-{}", self.pick(&["1", "2", "3"])).into();
            }
            out.push(e);
        }
        if self.next() < 0.4 {
            out.extend(self.list(field));
        }
        if self.next() < 0.2 {
            out.reverse();
        }
        out
    }
}

#[test]
fn the_seeded_random_matrix() {
    let golden = golden();
    let mut rng = Rng(1147);
    let mut digest = Sha256::new();
    let count = golden["randomCount"].as_u64().unwrap();
    for i in 0..count {
        let field = rng.pick(&FIELDS);
        let base = rng.list(field);
        let mine = rng.derive(field, &base);
        let theirs = rng.derive(field, &base);
        let (sm, st) = stamps(rng.pick(&WINNERS));
        let no_base = rng.next() < 0.15;
        let side = |entries: &[Value], stamp: u64| {
            let mut lists = Map::new();
            lists.insert(field.into(), entries.into());
            payload(&Value::Object(lists), stamp)
        };
        let base = (!no_base).then(|| side(&base, 1));
        let r = run(base.as_ref(), &side(&mine, sm), &side(&theirs, st));
        digest.update(format!("{i}|{r}\n"));
    }
    assert_eq!(count, 4000);
    let hex: String = digest.finalize().iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(hex, golden["randomDigest"]);
}
