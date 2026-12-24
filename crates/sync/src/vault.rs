//! The vault (Electron's `src/shared/vault-crypto.ts` and `nodeCryptoPrims` in
//! `src/main/vault-store.ts` at 1d9af70f, gotcha #18). A random 256-bit vault master key (VMK)
//! seals the payload with AES-256-GCM. The VMK itself is sealed twice, under scrypt of the
//! passphrase and scrypt of the recovery key, so either one opens it. Only the envelope (salts
//! and sealed boxes) leaves the device.

use aes_gcm::aead::rand_core::RngCore;
use aes_gcm::aead::{Aead, KeyInit, OsRng};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use hkdf::Hkdf;
use serde_json::{Value, json};
use sha2::Sha256;
use std::fmt;
use zeroize::Zeroizing;

/// The envelope's `schema`. Any other one is refused: a newer client may have written a shape
/// this build cannot read safely.
pub const SCHEMA: u64 = 1;
const KEY_LEN: usize = 32;
const NONCE_LEN: usize = 12;
const SALT_LEN: usize = 16;
const TAG_LEN: usize = 16;
/// scrypt N = 2^17, r = 8, p = 1: 128 MiB per attempt, what makes a stolen envelope expensive to
/// attack.
#[cfg(not(test))]
const SCRYPT_LOG_N: u8 = 17;
/// The crate's own unit tests derive at N = 2^10 (#1141): the real cost was most of the whole
/// workspace's test time. What ships is built without `cfg(test)`, and so is `tests/vault_cost.rs`,
/// which opens the vault Electron wrote: only the real cost opens it.
#[cfg(test)]
const SCRYPT_LOG_N: u8 = 10;

/// Why an envelope did not open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VaultError {
    /// Its `schema` is not [`SCHEMA`].
    Schema,
    /// A field is missing or not what it has to be: base64, a full 12-byte nonce, a full 16-byte
    /// tag (a short tag would weaken forgery resistance), a 32-byte VMK.
    Malformed,
    /// The tag did not verify: the wrong passphrase or recovery key, or changed data.
    Decrypt,
}

/// The vault master key. Wiped on drop; `Debug` never shows it.
#[derive(Clone, PartialEq, Eq)]
pub struct Vmk(Zeroizing<[u8; KEY_LEN]>);

impl Vmk {
    fn generate() -> Vmk {
        let mut key = Zeroizing::new([0; KEY_LEN]);
        OsRng.fill_bytes(key.as_mut());
        Vmk(key)
    }

    /// For a VMK kept elsewhere (the device wrap). `None` unless 32 bytes.
    pub fn from_bytes(bytes: &[u8]) -> Option<Vmk> {
        Some(Vmk(Zeroizing::new(bytes.try_into().ok()?)))
    }

    pub fn as_bytes(&self) -> &[u8; KEY_LEN] {
        &self.0
    }
}

impl fmt::Debug for Vmk {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Vmk(..)")
    }
}

fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    OsRng.fill_bytes(&mut bytes);
    bytes
}

/// The key a passphrase or recovery key opens its wrap with: scrypt over the secret's UTF-8.
fn derive_key(secret: &str, salt: &[u8]) -> Zeroizing<[u8; KEY_LEN]> {
    let params = scrypt::Params::new(SCRYPT_LOG_N, 8, 1, KEY_LEN).expect("valid scrypt params");
    let mut key = Zeroizing::new([0; KEY_LEN]);
    scrypt::scrypt(secret.as_bytes(), salt, &params, key.as_mut()).expect("32-byte output");
    key
}

/// `{nonce, ct, tag}`, base64, under a fresh random nonce.
fn seal(key: &[u8; KEY_LEN], plain: &[u8]) -> Value {
    let nonce: [u8; NONCE_LEN] = random();
    // `aes-gcm` returns ciphertext + tag; it only fails for inputs of 64 GiB and more.
    let sealed = Aes256Gcm::new(key.into())
        .encrypt(Nonce::from_slice(&nonce), plain)
        .expect("payload too large for AES-GCM");
    let (ct, tag) = sealed.split_at(sealed.len() - TAG_LEN);
    json!({
        "nonce": STANDARD.encode(nonce),
        "ct": STANDARD.encode(ct),
        "tag": STANDARD.encode(tag),
    })
}

fn bytes(v: &Value, key: &str) -> Result<Vec<u8>, VaultError> {
    let text = v.get(key).and_then(Value::as_str).ok_or(VaultError::Malformed)?;
    STANDARD.decode(text).map_err(|_| VaultError::Malformed)
}

/// What [`seal`] (or Electron) sealed. A nonce or tag of any other length is refused before
/// decrypting.
fn open(key: &[u8; KEY_LEN], sealed: &Value) -> Result<Zeroizing<Vec<u8>>, VaultError> {
    let nonce = bytes(sealed, "nonce")?;
    let tag = bytes(sealed, "tag")?;
    let mut ct = bytes(sealed, "ct")?;
    if nonce.len() != NONCE_LEN || tag.len() != TAG_LEN {
        return Err(VaultError::Malformed);
    }
    ct.extend_from_slice(&tag);
    let plain = Aes256Gcm::new(key.into()).decrypt(Nonce::from_slice(&nonce), ct.as_slice());
    plain.map(Zeroizing::new).map_err(|_| VaultError::Decrypt)
}

/// JavaScript's `env.schema !== 1`: a number equal to 1, `1.0` included.
fn check_schema(envelope: &Value) -> Result<(), VaultError> {
    let schema = envelope.get("schema").and_then(Value::as_f64);
    if schema == Some(SCHEMA as f64) { Ok(()) } else { Err(VaultError::Schema) }
}

/// A new vault for `plain`: the envelope, in Electron's key order, and its VMK.
pub fn create(passphrase: &str, recovery_key: &str, plain: &[u8]) -> (Value, Vmk) {
    let vmk = Vmk::generate();
    let salt_pass: [u8; SALT_LEN] = random();
    let salt_recovery: [u8; SALT_LEN] = random();
    let envelope = json!({
        "schema": SCHEMA,
        "saltPass": STANDARD.encode(salt_pass),
        "saltRecovery": STANDARD.encode(salt_recovery),
        "wrapPass": seal(&derive_key(passphrase, &salt_pass), vmk.as_bytes()),
        "wrapRecovery": seal(&derive_key(recovery_key, &salt_recovery), vmk.as_bytes()),
        "payload": seal(vmk.as_bytes(), plain),
    });
    (envelope, vmk)
}

fn unlock(envelope: &Value, secret: &str, salt: &str, wrap: &str) -> Result<Vmk, VaultError> {
    check_schema(envelope)?;
    let key = derive_key(secret, &bytes(envelope, salt)?);
    let vmk = open(&key, envelope.get(wrap).ok_or(VaultError::Malformed)?)?;
    Vmk::from_bytes(&vmk).ok_or(VaultError::Malformed)
}

/// The VMK, opened with the passphrase. Never a length rule here: a vault made under an older,
/// shorter minimum has to keep opening.
pub fn unlock_with_passphrase(envelope: &Value, passphrase: &str) -> Result<Vmk, VaultError> {
    unlock(envelope, passphrase, "saltPass", "wrapPass")
}

/// The VMK, opened with the recovery key exactly as given: normalize what the user typed first
/// ([`crate::recovery::normalize_recovery_key`]).
pub fn unlock_with_recovery(envelope: &Value, recovery_key: &str) -> Result<Vmk, VaultError> {
    unlock(envelope, recovery_key, "saltRecovery", "wrapRecovery")
}

/// The payload, opened with the VMK.
pub fn decrypt_payload(envelope: &Value, vmk: &Vmk) -> Result<Zeroizing<Vec<u8>>, VaultError> {
    check_schema(envelope)?;
    open(vmk.as_bytes(), envelope.get("payload").ok_or(VaultError::Malformed)?)
}

/// The envelope with `plain` as its new payload under the same VMK; salts and wraps stay. An
/// envelope of another schema (or none, or not an object) is refused, never resealed into a
/// vault nobody can open.
pub fn reseal_payload(envelope: &Value, vmk: &Vmk, plain: &[u8]) -> Result<Value, VaultError> {
    check_schema(envelope)?;
    // A `schema` was found, so this is an object: indexing cannot panic.
    let mut next = envelope.clone();
    next["payload"] = seal(vmk.as_bytes(), plain);
    Ok(next)
}

// ---- the notes' envelope (#280) ----------------------------------------------------------------
//
// Claude Code's memory notes travel beside the vault, not in it: `{schema, vault, payload}`, the
// payload sealed as the vault's is but under a key of their own, derived from the VMK. So whoever
// opens the vault opens the notes, with no wraps of their own, and a box moved between the
// settings and the notes does not open. The vault's envelope stays as Electron reads it.

/// The notes' envelope's `schema`; a higher one is a newer Manifold's.
pub const MEMORY_SCHEMA: u64 = 1;
/// HKDF's `info` for the notes' key. A new envelope schema takes a new one (`manifold-memory-v2`),
/// so a blob relabelled to an older schema never opens under the older build's key.
const MEMORY_INFO: &[u8] = b"manifold-memory-v1";

/// Why the notes' envelope did not open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemoryError {
    /// It names another vault than this device's: a reset elsewhere this device has not caught up
    /// with. Nothing is tried on it.
    OtherVault,
    /// Sealed by a newer Manifold (a higher `schema`): this build cannot read it.
    Newer,
    /// Not the notes' envelope: no `schema` of 1, no `vault`, a sealed box that is none.
    Malformed,
    /// The tag did not verify: another vault's key, or changed data.
    Decrypt,
}

/// The notes' key: HKDF-SHA256 of the VMK, no salt, info `manifold-memory-v1`. Never the VMK
/// itself.
// shortcut: hkdf 0.12 and hmac 0.12 do not wipe their buffers, so a copy of the VMK and the
// intermediate key can stay in freed memory (scrypt leaves the passphrase so too). Switch when
// either crate offers zeroize.
fn memory_key(vmk: &Vmk) -> Zeroizing<[u8; KEY_LEN]> {
    let mut key = Zeroizing::new([0; KEY_LEN]);
    Hkdf::<Sha256>::new(None, vmk.as_bytes())
        .expand(MEMORY_INFO, key.as_mut())
        .expect("32 bytes is a valid HKDF-SHA256 length");
    key
}

/// What a vault's envelope is named by in the clear, as the notes' envelope carries it: its
/// `saltPass`.
pub fn vault_name(envelope: &Value) -> Option<&str> {
    envelope.get("saltPass")?.as_str().filter(|s| !s.is_empty())
}

/// The vault the notes' envelope names: compared with this device's ([`vault_name`]) before
/// anything is opened, so a device behind a reset elsewhere writes nothing.
pub fn memory_vault(memory: &Value) -> Option<&str> {
    memory.get("vault")?.as_str().filter(|s| !s.is_empty())
}

/// The notes `plain`, sealed for the vault `envelope` that `vmk` opens; refused for an envelope it
/// does not open, which would name a vault its devices then cannot open the notes of.
pub fn seal_memory(envelope: &Value, vmk: &Vmk, plain: &[u8]) -> Result<Value, VaultError> {
    decrypt_payload(envelope, vmk)?;
    let vault = vault_name(envelope).ok_or(VaultError::Malformed)?;
    let payload = seal(&memory_key(vmk), plain);
    Ok(json!({ "schema": MEMORY_SCHEMA, "vault": vault, "payload": payload }))
}

/// The notes in `memory`, opened with `vmk`, the key of this device's vault `envelope`: only while
/// `memory` names that vault, which is checked before anything else is (a newer schema's included:
/// the device has to catch up with the vault first).
pub fn open_memory(
    memory: &Value,
    envelope: &Value,
    vmk: &Vmk,
) -> Result<Zeroizing<Vec<u8>>, MemoryError> {
    let named = memory_vault(memory);
    if named.is_some() && named != vault_name(envelope) {
        return Err(MemoryError::OtherVault);
    }
    match memory.get("schema").and_then(Value::as_f64) {
        Some(schema) if schema == MEMORY_SCHEMA as f64 => {}
        Some(schema) if schema > MEMORY_SCHEMA as f64 => return Err(MemoryError::Newer),
        _ => return Err(MemoryError::Malformed),
    }
    named.ok_or(MemoryError::Malformed)?;
    let sealed = memory.get("payload").ok_or(MemoryError::Malformed)?;
    open(&memory_key(vmk), sealed).map_err(|e| match e {
        VaultError::Decrypt => MemoryError::Decrypt,
        VaultError::Schema | VaultError::Malformed => MemoryError::Malformed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const PASS: &str = "correct horse battery";
    const RECOVERY: &str = "0123A-BCDEF-GHJKM-NPQRS";

    #[test]
    fn a_vault_opens_with_either_secret_and_not_with_a_wrong_one() {
        let (envelope, vmk) = create(PASS, RECOVERY, b"{\"settings\":{}}");
        assert_eq!(unlock_with_passphrase(&envelope, PASS), Ok(vmk.clone()));
        assert_eq!(unlock_with_recovery(&envelope, RECOVERY), Ok(vmk.clone()));
        assert_eq!(decrypt_payload(&envelope, &vmk).unwrap().as_slice(), b"{\"settings\":{}}");
        // Each secret opens only its own wrap.
        assert_eq!(unlock_with_passphrase(&envelope, RECOVERY), Err(VaultError::Decrypt));
        assert_eq!(unlock_with_recovery(&envelope, PASS), Err(VaultError::Decrypt));
    }

    fn keys(v: &Value) -> Vec<&str> {
        v.as_object().unwrap().keys().map(String::as_str).collect()
    }

    fn sealed() -> (Value, Vmk) {
        let vmk = Vmk::generate();
        let payload = seal(vmk.as_bytes(), b"data");
        (json!({"schema": 1, "payload": payload}), vmk)
    }

    #[test]
    fn an_envelope_has_electrons_keys_in_electrons_order_and_lengths() {
        let (envelope, _) = create(PASS, RECOVERY, b"12345");
        assert_eq!(
            keys(&envelope),
            ["schema", "saltPass", "saltRecovery", "wrapPass", "wrapRecovery", "payload"]
        );
        assert_eq!(envelope["schema"], 1);
        assert_eq!(bytes(&envelope, "saltPass").unwrap().len(), 16);
        assert_eq!(bytes(&envelope, "saltRecovery").unwrap().len(), 16);
        assert_ne!(envelope["saltPass"], envelope["saltRecovery"]);
        for b in ["wrapPass", "wrapRecovery", "payload"] {
            assert_eq!(keys(&envelope[b]), ["nonce", "ct", "tag"]);
            assert_eq!(bytes(&envelope[b], "nonce").unwrap().len(), 12);
            assert_eq!(bytes(&envelope[b], "tag").unwrap().len(), 16);
        }
        assert_eq!(bytes(&envelope["wrapPass"], "ct").unwrap().len(), 32);
        assert_eq!(bytes(&envelope["payload"], "ct").unwrap().len(), 5);
    }

    #[test]
    fn another_schema_is_refused_before_anything_is_opened() {
        let (mut envelope, vmk) = sealed();
        for schema in [json!(2), json!(0), json!("1"), Value::Null] {
            envelope["schema"] = schema.clone();
            assert_eq!(decrypt_payload(&envelope, &vmk), Err(VaultError::Schema), "{schema}");
        }
        envelope["schema"] = json!(1.0);
        assert!(decrypt_payload(&envelope, &vmk).is_ok());
        let no_schema = json!({"payload": envelope["payload"].clone()});
        assert_eq!(decrypt_payload(&no_schema, &vmk), Err(VaultError::Schema));
        assert_eq!(unlock_with_passphrase(&no_schema, PASS), Err(VaultError::Schema));
    }

    #[test]
    fn a_short_tag_or_nonce_is_refused_and_a_changed_byte_does_not_verify() {
        let (envelope, vmk) = sealed();
        let with = |field: &str, value: Vec<u8>| {
            let mut e = envelope.clone();
            e["payload"][field] = STANDARD.encode(value).into();
            decrypt_payload(&e, &vmk)
        };
        let nonce = bytes(&envelope["payload"], "nonce").unwrap();
        let ct = bytes(&envelope["payload"], "ct").unwrap();
        let tag = bytes(&envelope["payload"], "tag").unwrap();
        assert_eq!(with("tag", tag[..4].to_vec()), Err(VaultError::Malformed));
        assert_eq!(with("tag", [tag.as_slice(), &[0]].concat()), Err(VaultError::Malformed));
        assert_eq!(with("nonce", nonce[..8].to_vec()), Err(VaultError::Malformed));
        assert_eq!(with("nonce", [nonce.as_slice(), &[0]].concat()), Err(VaultError::Malformed));
        let mut flipped = ct.clone();
        flipped[0] ^= 1;
        assert_eq!(with("ct", flipped), Err(VaultError::Decrypt));
        let mut flipped = tag;
        flipped[15] ^= 1;
        assert_eq!(with("tag", flipped), Err(VaultError::Decrypt));
        assert_eq!(with("ct", ct).unwrap().as_slice(), b"data");

        let mut not_base64 = envelope.clone();
        not_base64["payload"]["ct"] = "*".into();
        assert_eq!(decrypt_payload(&not_base64, &vmk), Err(VaultError::Malformed));
        let mut no_payload = envelope.clone();
        no_payload.as_object_mut().unwrap().shift_remove("payload");
        assert_eq!(decrypt_payload(&no_payload, &vmk), Err(VaultError::Malformed));
    }

    #[test]
    fn a_reseal_keeps_salts_wraps_and_key_order() {
        let (mut envelope, vmk) = sealed();
        envelope["saltPass"] = "c2FsdA==".into();
        let next = reseal_payload(&envelope, &vmk, b"new").unwrap();
        assert_eq!(keys(&next), ["schema", "payload", "saltPass"]);
        assert_eq!(next["saltPass"], "c2FsdA==");
        assert_eq!(decrypt_payload(&next, &vmk).unwrap().as_slice(), b"new");
        // Every seal takes a fresh nonce, the same plaintext included: GCM must never reuse one.
        let again = reseal_payload(&next, &vmk, b"new").unwrap();
        assert_ne!(again["payload"]["nonce"], next["payload"]["nonce"]);
        assert_ne!(again["payload"]["nonce"], envelope["payload"]["nonce"]);
    }

    #[test]
    fn a_reseal_refuses_what_is_not_a_vault_of_this_schema() {
        let vmk = Vmk::generate();
        for envelope in [Value::Null, json!([1]), json!("x"), json!({}), json!({"schema": 2})] {
            let refused = reseal_payload(&envelope, &vmk, b"x");
            assert_eq!(refused, Err(VaultError::Schema), "{envelope}");
        }
    }

    #[test]
    fn every_vmk_is_new_random() {
        let (a, b) = (Vmk::generate(), Vmk::generate());
        assert_ne!(a, b);
        assert_ne!(a.as_bytes(), &[0; 32]);
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn the_notes_key_is_hkdf_sha256_of_the_vmk() {
        // RFC 5869 with no salt, computed apart from this crate (Python's hmac and hashlib).
        let vmk = Vmk::from_bytes(&(0..32).collect::<Vec<u8>>()).unwrap();
        let want = "569f5b7199ea389be70fa91b806c4d456d1041310649635e5edad87c9d834fed";
        assert_eq!(hex(memory_key(&vmk).as_slice()), want);
        assert_ne!(*memory_key(&vmk), *vmk.as_bytes());
    }

    #[test]
    fn the_notes_open_with_their_vaults_key_and_no_other() {
        let (envelope, vmk) = create(PASS, RECOVERY, b"{}");
        let memory = seal_memory(&envelope, &vmk, b"{\"buckets\":{}}").unwrap();
        assert_eq!(keys(&memory), ["schema", "vault", "payload"]);
        assert_eq!(keys(&memory["payload"]), ["nonce", "ct", "tag"]);
        assert_eq!(memory["schema"], 1);
        let open = open_memory(&memory, &envelope, &vmk).unwrap();
        assert_eq!(open.as_slice(), b"{\"buckets\":{}}");
        let other = Vmk::generate();
        assert_eq!(open_memory(&memory, &envelope, &other), Err(MemoryError::Decrypt));
        // Every seal takes a fresh nonce.
        let again = seal_memory(&envelope, &vmk, b"{\"buckets\":{}}").unwrap();
        assert_ne!(again["payload"]["nonce"], memory["payload"]["nonce"]);
    }

    #[test]
    fn a_box_moved_between_the_settings_and_the_notes_does_not_open() {
        let (envelope, vmk) = create(PASS, RECOVERY, b"settings");
        let memory = seal_memory(&envelope, &vmk, b"notes").unwrap();
        let mut notes_with_settings = memory.clone();
        notes_with_settings["payload"] = envelope["payload"].clone();
        let opened = open_memory(&notes_with_settings, &envelope, &vmk);
        assert_eq!(opened, Err(MemoryError::Decrypt));
        let mut settings_with_notes = envelope.clone();
        settings_with_notes["payload"] = memory["payload"].clone();
        assert_eq!(decrypt_payload(&settings_with_notes, &vmk), Err(VaultError::Decrypt));
    }

    #[test]
    fn the_notes_name_their_vault_in_the_clear() {
        let (envelope, vmk) = create(PASS, RECOVERY, b"{}");
        let (after_reset, _) = create(PASS, RECOVERY, b"{}");
        let memory = seal_memory(&envelope, &vmk, b"notes").unwrap();
        assert_eq!(memory_vault(&memory), envelope["saltPass"].as_str());
        assert_eq!(memory_vault(&memory), vault_name(&envelope));
        assert_ne!(memory_vault(&memory), vault_name(&after_reset));
        // An empty row that names no vault (a reset without notes).
        for row in [Value::Null, json!({}), json!({"vault": ""}), json!({"vault": 1})] {
            assert_eq!(memory_vault(&row), None, "{row}");
        }
        // Only a vault of this schema, with a name, seals notes.
        let mut nameless = envelope.clone();
        nameless.as_object_mut().unwrap().shift_remove("saltPass");
        assert_eq!(seal_memory(&nameless, &vmk, b"x"), Err(VaultError::Malformed));
        let mut empty_name = envelope.clone();
        empty_name["saltPass"] = json!("");
        assert_eq!(seal_memory(&empty_name, &vmk, b"x"), Err(VaultError::Malformed));
        let mut newer = envelope.clone();
        newer["schema"] = json!(2);
        assert_eq!(seal_memory(&newer, &vmk, b"x"), Err(VaultError::Schema));
        // Never named for a vault this key does not open: its devices could not open the notes.
        assert_eq!(seal_memory(&after_reset, &vmk, b"x"), Err(VaultError::Decrypt));
    }

    #[test]
    fn notes_of_another_vault_are_refused_before_anything_is_opened() {
        let (envelope, vmk) = create(PASS, RECOVERY, b"{}");
        let (after_reset, new_vmk) = create(PASS, RECOVERY, b"{}");
        let memory = seal_memory(&after_reset, &new_vmk, b"notes").unwrap();
        // Even with the key that would open them: the device has not caught up with the reset.
        assert_eq!(open_memory(&memory, &envelope, &new_vmk), Err(MemoryError::OtherVault));
        assert_eq!(open_memory(&memory, &envelope, &vmk), Err(MemoryError::OtherVault));
        // A newer Manifold's notes of another vault: the vault first.
        let mut newer = memory.clone();
        newer["schema"] = json!(2);
        assert_eq!(open_memory(&newer, &envelope, &vmk), Err(MemoryError::OtherVault));
        assert!(open_memory(&memory, &after_reset, &new_vmk).is_ok());
        // Notes that name no vault are no notes.
        let mut nameless = memory.clone();
        nameless.as_object_mut().unwrap().shift_remove("vault");
        assert_eq!(open_memory(&nameless, &after_reset, &new_vmk), Err(MemoryError::Malformed));
    }

    #[test]
    fn notes_of_a_newer_manifold_or_another_shape_are_not_opened() {
        let (envelope, vmk) = create(PASS, RECOVERY, b"{}");
        let memory = seal_memory(&envelope, &vmk, b"notes").unwrap();
        let with = |field: &str, value: Value| {
            let mut m = memory.clone();
            m[field] = value;
            open_memory(&m, &envelope, &vmk)
        };
        assert_eq!(with("schema", json!(2)), Err(MemoryError::Newer));
        // Whatever else a newer envelope of this vault holds: an old build says "update", never
        // "does not open".
        let vault = vault_name(&envelope).unwrap();
        for newer in [json!({"schema": 2}), json!({"schema": 2, "vault": vault, "payload": []})] {
            assert_eq!(open_memory(&newer, &envelope, &vmk), Err(MemoryError::Newer), "{newer}");
        }
        for schema in [json!(0), json!("1"), Value::Null] {
            assert_eq!(with("schema", schema.clone()), Err(MemoryError::Malformed), "{schema}");
        }
        assert!(with("schema", json!(1.0)).is_ok());
        assert_eq!(with("vault", Value::Null), Err(MemoryError::Malformed));
        assert_eq!(with("payload", json!({})), Err(MemoryError::Malformed));
        assert_eq!(open_memory(&json!([1]), &envelope, &vmk), Err(MemoryError::Malformed));
    }

    #[test]
    fn a_changed_byte_of_the_notes_box_does_not_open() {
        let (envelope, vmk) = create(PASS, RECOVERY, b"{}");
        let memory = seal_memory(&envelope, &vmk, b"notes").unwrap();
        for field in ["nonce", "ct", "tag"] {
            let mut flipped = bytes(&memory["payload"], field).unwrap();
            flipped[0] ^= 1;
            let mut m = memory.clone();
            m["payload"][field] = STANDARD.encode(flipped).into();
            assert_eq!(open_memory(&m, &envelope, &vmk), Err(MemoryError::Decrypt), "{field}");
        }
        let mut short = memory.clone();
        short["payload"]["tag"] = STANDARD.encode([0; 4]).into();
        assert_eq!(open_memory(&short, &envelope, &vmk), Err(MemoryError::Malformed));
    }

    #[test]
    fn a_vmk_is_32_bytes_and_never_printed() {
        assert!(Vmk::from_bytes(&[7; 31]).is_none());
        let vmk = Vmk::from_bytes(&[7; 32]).unwrap();
        assert_eq!(vmk.as_bytes(), &[7; 32]);
        assert_eq!(format!("{vmk:?}"), "Vmk(..)");
    }
}
