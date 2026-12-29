//! Whether the vault on the server goes back to the copy this device last synced. The server may
//! lose the vault or return to a backup, and the next device to sync then goes on from what it
//! has. For one that had synced more, that vault's missing entries would read as deleted, and its
//! `updatedAt` is newer than any it knows.
//!
//! So a payload names the making of the vault it belongs to, the revision that was made from, and
//! each device's last push in it. A device takes a vault as the next of its own copy
//! ([`Revision::follows`]) only where all it knew of is still there; else nothing missing on
//! either side counts as deleted ([`crate::payload::shared_base`]).
//!
//! The field is none of [`crate::payload::KNOWN`]: released apps pass it on with every push as the
//! vault has it, and lose it only where they make the vault anew, which tells as well. A vault
//! that has none yet is judged by its revision alone, until the next push names it.

use std::collections::BTreeMap;

use aes_gcm::aead::OsRng;
use aes_gcm::aead::rand_core::RngCore;
use serde_json::{Value, json};

/// The payload's field.
pub const FIELD: &str = "lineage";
/// The devices a payload names: past it the one that pushed longest ago goes. (A device without a
/// keystore keeps no id over a restart: one alone fills the list in time.)
const DEVICES: usize = 64;

/// 128 random bits as hex: a making of a vault, or a device in it.
pub(crate) fn new_id() -> String {
    let mut bytes = [0u8; 16];
    OsRng.fill_bytes(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// What a payload says of where it comes from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Lineage {
    /// This making of the vault; `None` where no push has named it yet.
    id: Option<String>,
    /// The `id` and the revision of the copy it was made from; `None` where nothing is known.
    from: Option<(Option<String>, u64)>,
    /// Each device's last push, by its clock and always above its one before.
    devices: BTreeMap<String, u64>,
}

impl Lineage {
    /// The one of `payload`; one this build cannot read is none.
    fn of(payload: &Value) -> Lineage {
        let Some(v) = payload.get(FIELD) else { return Lineage::default() };
        let id = |v: &Value| v["id"].as_str().map(str::to_owned);
        let devices = v["devices"].as_object().into_iter().flatten();
        Lineage {
            id: id(v),
            from: v["from"]["rev"].as_u64().map(|rev| (id(&v["from"]), rev)),
            devices: devices.filter_map(|(d, at)| Some((d.clone(), at.as_u64()?))).collect(),
        }
    }

    pub fn to_json(&self) -> Value {
        let from = self.from.as_ref().map(|(id, rev)| json!({"id": id, "rev": rev}));
        json!({"id": self.id, "from": from, "devices": self.devices})
    }

    /// The vault made anew, on a server that has none, from `own`, the copy this device last
    /// synced; `None`: not known from what, so no other device takes it as the next of its copy.
    pub fn anew(own: Option<&Revision>) -> Lineage {
        Lineage {
            id: Some(new_id()),
            from: own.map(|own| (own.lineage.id.clone(), own.rev)),
            devices: own.map(|own| own.lineage.devices.clone()).unwrap_or_default(),
        }
    }

    /// A push of `device` at `now`.
    pub fn pushed(&mut self, device: &str, now: u64) {
        let last = self.devices.get(device).map_or(0, |at| at.saturating_add(1));
        self.devices.insert(device.to_owned(), now.max(last));
        while self.devices.len() > DEVICES
            && let Some(oldest) = self.devices.iter().min_by_key(|(_, at)| **at)
        {
            let oldest = oldest.0.clone();
            self.devices.remove(&oldest);
        }
    }
}

/// A vault as it was at one revision, as far as it says where it comes from.
#[derive(Clone, Debug, PartialEq)]
pub struct Revision {
    lineage: Lineage,
    rev: u64,
    at: f64,
}

impl Revision {
    pub fn of(payload: &Value, rev: u64) -> Revision {
        let at = payload["updatedAt"].as_f64().unwrap_or_default();
        Revision { lineage: Lineage::of(payload), rev, at }
    }

    /// Whether this vault is `own` or came of it, so that what it lacks was deleted. It has every
    /// push `own` had, and is a later revision of the same making, or one made from a copy no older
    /// than `own`.
    // shortcut: pushes of apps that name no device are told by the revision alone. A vault that
    // lost some and got as many new ones since passes for the next: name them once no such app
    // syncs any more.
    pub fn follows(&self, own: &Revision) -> bool {
        let (vault, mine) = (&self.lineage, &own.lineage);
        // A device missing from a full list was pushed out of it, unless it pushed after one that
        // is still there: that push the vault lost.
        let full = vault.devices.len() >= DEVICES;
        let oldest = vault.devices.values().min().filter(|_| full);
        let has = |(d, at): (&String, &u64)| match vault.devices.get(d) {
            Some(v) => v >= at,
            None => oldest.is_some_and(|oldest| at <= oldest),
        };
        if !mine.devices.iter().all(has) {
            return false;
        }
        if vault.id == mine.id {
            return self.rev > own.rev || (self.rev == own.rev && self.at == own.at);
        }
        vault.id.is_some()
            && vault.from.as_ref().is_some_and(|(id, rev)| *id == mine.id && *rev >= own.rev)
    }

    /// The lineage of the next push onto this vault: its own, or its first.
    pub fn next(&self) -> Lineage {
        match self.lineage.id {
            Some(_) => self.lineage.clone(),
            None => Lineage::anew(Some(self)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn revision(id: Option<&str>, rev: u64, devices: &[(&str, u64)]) -> Revision {
        let devices = devices.iter().map(|(d, at)| ((*d).to_owned(), *at)).collect();
        let lineage = Lineage { id: id.map(Into::into), from: None, devices };
        Revision { lineage, rev, at: rev as f64 }
    }

    fn made_from(mut vault: Revision, id: Option<&str>, rev: u64) -> Revision {
        vault.lineage.from = Some((id.map(Into::into), rev));
        vault
    }

    /// A vault can say any number.
    #[test]
    fn a_push_after_the_last_number_there_is_does_not_overflow() {
        let mut lineage = revision(None, 1, &[("d", u64::MAX)]).lineage;
        lineage.pushed("d", 5);
        assert_eq!(lineage.devices["d"], u64::MAX);
    }

    #[test]
    fn a_later_revision_follows_and_an_earlier_one_does_not() {
        for id in [None, Some("v")] {
            let own = revision(id, 5, &[]);
            assert!(revision(id, 5, &[]).follows(&own), "the same one");
            assert!(revision(id, 6, &[]).follows(&own));
            assert!(!revision(id, 4, &[]).follows(&own));
            let mut other = revision(id, 5, &[]);
            other.at = 9.0;
            assert!(!other.follows(&own), "another copy got that revision");
        }
    }

    #[test]
    fn a_vault_that_lost_a_push_does_not_follow() {
        let own = revision(Some("v"), 5, &[("a", 3), ("b", 7)]);
        assert!(revision(Some("v"), 9, &[("a", 3), ("b", 8), ("c", 1)]).follows(&own));
        assert!(!revision(Some("v"), 9, &[("a", 3), ("b", 6)]).follows(&own));
        assert!(!revision(Some("v"), 9, &[("b", 7)]).follows(&own));
    }

    /// The list is full and goes on: what it has no room for is no push the vault lost.
    #[test]
    fn a_vault_that_let_a_device_go_follows() {
        let mut vault = revision(Some("v"), 5, &[]);
        for n in 0..DEVICES as u64 {
            vault.lineage.pushed(&format!("d{n}"), 10 + n);
        }
        let own = vault.clone();
        for n in 0..3 {
            vault.lineage.pushed(&format!("new{n}"), 100 + n);
            vault.rev += 1;
            assert!(vault.follows(&own), "{n}");
        }
        let lost = |d: &str, at| {
            let mut own = own.clone();
            own.lineage.devices.insert(d.into(), at);
            !vault.follows(&own)
        };
        assert!(lost("d40", 60), "a later push of one that is there");
        assert!(lost("x", 60), "a push after others that are there");
        assert!(!lost("x", 13), "none after the oldest there");
        vault.lineage.devices.pop_last();
        assert!(!vault.follows(&own), "a list with room lets nobody go");
    }

    #[test]
    fn a_vault_made_anew_follows_the_copies_up_to_the_one_it_was_made_from() {
        for id in [None, Some("v")] {
            let vault = made_from(revision(Some("w"), 1, &[("a", 3)]), id, 5);
            assert!(vault.follows(&revision(id, 5, &[("a", 3)])));
            assert!(vault.follows(&revision(id, 4, &[])));
            assert!(!vault.follows(&revision(id, 6, &[])));
            assert!(!vault.follows(&revision(id, 5, &[("a", 4)])));
            assert!(!vault.follows(&revision(Some("x"), 1, &[])));
        }
        assert!(!revision(Some("w"), 9, &[]).follows(&revision(Some("v"), 1, &[])));
        assert!(!revision(None, 9, &[]).follows(&revision(Some("v"), 1, &[])), "lost its name");
    }

    /// The first push names a vault, and it is still the same one; one onto a named vault keeps
    /// the name.
    #[test]
    fn a_push_names_a_vault_once() {
        let unnamed = revision(None, 5, &[]);
        let named = unnamed.next();
        assert!(named.id.is_some());
        let vault = Revision { lineage: named, rev: 6, at: 6.0 };
        assert!(vault.follows(&unnamed));
        assert!(!vault.follows(&revision(None, 6, &[])), "a copy the naming push did not have");
        assert_eq!(vault.next(), vault.lineage);
    }

    #[test]
    fn a_devices_push_is_always_after_its_last_one() {
        let mut l = Lineage::anew(None);
        l.pushed("a", 10);
        l.pushed("a", 4);
        assert_eq!(l.devices["a"], 11, "a clock set back");
        for n in 0..2 * DEVICES {
            l.pushed(&format!("d{n}"), 20 + n as u64);
        }
        assert_eq!(l.devices.len(), DEVICES);
        assert!(!l.devices.contains_key("a"), "the oldest goes first");
    }

    #[test]
    fn it_goes_into_a_payload_and_out_again() {
        let mut lineage = Lineage::anew(Some(&revision(None, 5, &[("a", 3)])));
        lineage.pushed("b", 8);
        for lineage in
            [lineage, Lineage::anew(None), Lineage::anew(Some(&revision(Some("v"), 2, &[])))]
        {
            let payload = json!({"updatedAt": 7, FIELD: lineage.to_json()});
            assert_eq!(Revision::of(&payload, 2), Revision { lineage, rev: 2, at: 7.0 });
        }
        for other in [json!(null), json!("x"), json!([1]), json!({"id": 5, "devices": 3})] {
            assert_eq!(Lineage::of(&json!({FIELD: other})), Lineage::default());
        }
    }
}
