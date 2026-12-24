//! The signed release manifest (Electron's `update-manifest.ts`): the token
//! `base64url(JSON { version, sha512, size }) "." base64url(Ed25519 signature)`, rides the feed as
//! a `releaseSignature:` line. The decision to install is made here, from it alone.

use base64::Engine;
use base64::engine::DecodePaddingMode;
use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig};
use serde_json::Value;

use crate::keys::UpdateKeys;

/// base64url as Node writes it (no padding), read with or without padding.
pub(crate) const URL_SAFE: GeneralPurpose = GeneralPurpose::new(
    &base64::alphabet::URL_SAFE,
    GeneralPurposeConfig::new()
        .with_encode_padding(false)
        .with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

/// What a signature attests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseManifest {
    /// The release, a plain `X.Y.Z`.
    pub version: String,
    /// The artifact's SHA-512, base64 (as electron-builder writes it into the feed).
    pub sha512: String,
    /// The artifact's exact size in bytes.
    pub size: u64,
}

/// The manifest if the signature verifies with one of `keys` and the shape is right, else `None`,
/// never a panic. No expiry: a manifest is valid for its exact bytes forever; replaying an old,
/// genuinely signed release is stopped by the newer-version rule ([`staged_install_verdict`]).
pub fn decode_release_manifest(token: &str, keys: &UpdateKeys) -> Option<ReleaseManifest> {
    let mut parts = token.split('.');
    let (body, sig) = (parts.next()?, parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    let body = URL_SAFE.decode(body).ok()?;
    let sig = URL_SAFE.decode(sig).ok()?;
    if body.is_empty() || sig.is_empty() || !keys.verify(&body, &sig) {
        return None;
    }
    // A signed body that is not an object (`null`, `42`, `[]`) is refused, not dereferenced
    // (Electron's #485).
    let v: Value = serde_json::from_slice(&body).ok()?;
    let o = v.as_object()?;
    let version = o.get("version")?.as_str()?;
    let sha512 = o.get("sha512")?.as_str()?;
    let size = byte_count(o.get("size")?.as_f64()?)?;
    if version.is_empty() || sha512.is_empty() {
        return None;
    }
    Some(ReleaseManifest { version: version.to_owned(), sha512: sha512.to_owned(), size })
}

/// A JSON number as a byte count: a whole number above zero. Electron takes any number above zero;
/// a fraction could never match a file's size, so refusing it here changes no outcome.
fn byte_count(n: f64) -> Option<u64> {
    // 2^53: beyond it a JSON number is no longer an exact integer.
    (n > 0.0 && n.fract() == 0.0 && n <= 9_007_199_254_740_992.0).then_some(n as u64)
}

/// JavaScript's `trim()`: its whitespace is Unicode's, without NEL and with the BOM. The same set
/// as `manifold_core::js::js_space` (this crate depends on no other workspace crate; its tests
/// check they agree).
fn js_trim(s: &str) -> &str {
    s.trim_matches(|c: char| (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}')
}

/// The leading `X.Y.Z` of `v`, each part a whole number of any length.
fn triple(v: &str) -> Option<[u64; 3]> {
    let mut parts = js_trim(v).splitn(3, '.');
    let mut out = [0; 3];
    for (i, slot) in out.iter_mut().enumerate() {
        let part = parts.next()?;
        // The last part may go on after its digits (`1.2.3-beta`); the first two may not.
        let digits = if i == 2 {
            &part[..part.find(|c: char| !c.is_ascii_digit()).unwrap_or(part.len())]
        } else {
            part
        };
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        // A number too big to hold is no version: refused, as is anything else that does not parse.
        *slot = digits.parse().ok()?;
    }
    Some(out)
}

/// Whether `candidate` is a strictly newer `X.Y.Z` than `current`, compared as numbers. A version
/// that does not parse is not newer: fails closed, and so a downgrade replay is refused.
pub fn is_strictly_newer(candidate: &str, current: &str) -> bool {
    match (triple(candidate), triple(current)) {
        (Some(a), Some(b)) => a > b,
        _ => false,
    }
}

/// Why a staged update is not installed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// No `releaseSignature:`: the state an attacker on the feed can bring about.
    MissingSignature,
    BadSignature,
    /// The signed version is not newer than the running one.
    Downgrade,
}

/// The install decision for a downloaded update (`stagedInstallVerdict`): only a valid signature
/// over a strictly newer version installs, and then only bytes matching the SIGNED hash and size,
/// which the caller checks on disk ([`crate::staged::verify`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StagedVerdict {
    Install { sha512: String, size: u64 },
    Refuse(Refusal),
}

pub fn staged_install_verdict(
    release_signature: Option<&str>,
    current_version: &str,
    keys: &UpdateKeys,
) -> StagedVerdict {
    let Some(token) = release_signature.filter(|t| !t.is_empty()) else {
        return StagedVerdict::Refuse(Refusal::MissingSignature);
    };
    let Some(manifest) = decode_release_manifest(token, keys) else {
        return StagedVerdict::Refuse(Refusal::BadSignature);
    };
    if !is_strictly_newer(&manifest.version, current_version) {
        return StagedVerdict::Refuse(Refusal::Downgrade);
    }
    StagedVerdict::Install { sha512: manifest.sha512, size: manifest.size }
}

/// Signs manifests the way `scripts/sign-release.mjs` does, for the tests.
#[cfg(test)]
pub(crate) mod testing {
    use super::*;
    use crate::keys::SPKI_ED25519;
    use base64::engine::general_purpose::STANDARD;
    use ring::signature::{Ed25519KeyPair, KeyPair};

    pub(crate) struct Signer(Ed25519KeyPair);

    impl Signer {
        pub(crate) fn new(seed: u8) -> Signer {
            Signer(Ed25519KeyPair::from_seed_unchecked(&[seed; 32]).expect("valid seed"))
        }

        /// The public key as the SPKI PEM Node exports.
        pub(crate) fn pem(&self) -> String {
            let der = [&SPKI_ED25519[..], self.0.public_key().as_ref()].concat();
            format!(
                "-----BEGIN PUBLIC KEY-----\n{}\n-----END PUBLIC KEY-----\n",
                STANDARD.encode(der)
            )
        }

        pub(crate) fn keys(&self) -> UpdateKeys {
            UpdateKeys::from_pems([self.pem().as_str()])
        }

        pub(crate) fn sign_raw(&self, body: &[u8]) -> String {
            let sig = self.0.sign(body);
            format!("{}.{}", URL_SAFE.encode(body), URL_SAFE.encode(sig.as_ref()))
        }

        /// The token for `m`, its JSON in the key order the script writes.
        pub(crate) fn token(&self, m: &ReleaseManifest) -> String {
            let body = format!(
                r#"{{"version":{},"sha512":{},"size":{}}}"#,
                Value::from(m.version.as_str()),
                Value::from(m.sha512.as_str()),
                m.size
            );
            self.sign_raw(body.as_bytes())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::Signer;
    use super::*;

    fn manifest() -> ReleaseManifest {
        ReleaseManifest { version: "0.47.0".into(), sha512: "aGFzaA==".into(), size: 12345 }
    }

    #[test]
    fn a_signed_manifest_round_trips() {
        let signer = Signer::new(1);
        assert_eq!(
            decode_release_manifest(&signer.token(&manifest()), &signer.keys()),
            Some(manifest())
        );
    }

    #[test]
    fn a_signature_by_another_key_is_refused() {
        let (signer, stranger) = (Signer::new(1), Signer::new(2));
        // Control: the two keys really differ, else the refusal below would prove nothing.
        assert_ne!(signer.keys(), stranger.keys());
        assert_eq!(decode_release_manifest(&signer.token(&manifest()), &stranger.keys()), None);
    }

    #[test]
    fn a_tampered_body_is_refused() {
        let signer = Signer::new(1);
        let token = signer.token(&manifest());
        let forged =
            Signer::new(1).token(&ReleaseManifest { sha512: "ZXZpbA==".into(), ..manifest() });
        // The forged body with the genuine signature.
        let swapped =
            format!("{}.{}", forged.split('.').next().unwrap(), token.split('.').nth(1).unwrap());
        assert_eq!(decode_release_manifest(&swapped, &signer.keys()), None);
    }

    #[test]
    fn garbage_part_counts_and_empty_parts_are_refused() {
        let keys = Signer::new(1).keys();
        for token in ["not-a-token", "a.b.c", ".", "", "!!.??"] {
            assert_eq!(decode_release_manifest(token, &keys), None, "{token:?}");
        }
    }

    #[test]
    fn a_valid_signature_over_the_wrong_shape_is_refused() {
        let signer = Signer::new(1);
        let keys = signer.keys();
        for json in [
            r#"{"version":"1.0.0","sha512":"","size":0}"#,
            r#"{"version":"","sha512":"aA==","size":1}"#,
            r#"{"version":"1.0.0","sha512":"aA==","size":"1"}"#,
            r#"{"version":"1.0.0","sha512":"aA=="}"#,
            r#"{"version":1,"sha512":"aA==","size":1}"#,
            "null",
            "42",
            r#""hi""#,
            "true",
            "[]",
        ] {
            let token = signer.sign_raw(json.as_bytes());
            assert_eq!(decode_release_manifest(&token, &keys), None, "{json}");
        }
        // Control: such a token clears the signature, so the shape check is what refuses it.
        let token = signer.sign_raw(b"null");
        assert!(matches!(
            staged_install_verdict(Some(&token), "0.46.0", &keys),
            StagedVerdict::Refuse(Refusal::BadSignature)
        ));
    }

    #[test]
    fn versions_compare_as_numbers() {
        assert!(is_strictly_newer("0.47.0", "0.46.9"));
        assert!(is_strictly_newer("0.100.0", "0.99.0"));
        assert!(is_strictly_newer("1.0.0", "0.99.99"));
        // Every part is read whole (Electron's #1160): 0.55.10 is not 0.55.1.
        assert!(is_strictly_newer("0.55.10", "0.55.9"));
        assert!(!is_strictly_newer("0.55.9", "0.55.10"));
        assert!(is_strictly_newer("10.0.0", "9.9.9"));
        assert!(!is_strictly_newer("9.9.9", "10.0.0"));
        // What follows the third number does not count (Electron's regex reads a prefix).
        assert!(is_strictly_newer(" 0.47.0-beta ", "0.46.0"));
    }

    #[test]
    fn equal_older_and_unreadable_versions_are_not_newer() {
        assert!(!is_strictly_newer("0.46.0", "0.46.0"));
        assert!(!is_strictly_newer("0.45.1", "0.46.0"));
        for bad in ["garbage", "", "1.2", "1..3", "-1.0.0", "1.x.0", "99999999999999999999.0.0"] {
            assert!(!is_strictly_newer(bad, "0.46.0"), "{bad:?}");
        }
        assert!(!is_strictly_newer("1.0.0", "garbage"));
    }

    #[test]
    fn only_a_valid_signature_over_a_newer_version_installs() {
        let signer = Signer::new(1);
        let keys = signer.keys();
        let token = signer.token(&manifest());
        assert_eq!(
            staged_install_verdict(Some(&token), "0.46.0", &keys),
            StagedVerdict::Install { sha512: "aGFzaA==".into(), size: 12345 }
        );
        assert_eq!(
            staged_install_verdict(None, "0.46.0", &keys),
            StagedVerdict::Refuse(Refusal::MissingSignature)
        );
        assert_eq!(
            staged_install_verdict(Some(""), "0.46.0", &keys),
            StagedVerdict::Refuse(Refusal::MissingSignature)
        );
        assert_eq!(
            staged_install_verdict(Some(&token), "0.46.0", &Signer::new(2).keys()),
            StagedVerdict::Refuse(Refusal::BadSignature)
        );
        let old = signer.token(&ReleaseManifest { version: "0.46.0".into(), ..manifest() });
        assert_eq!(
            staged_install_verdict(Some(&old), "0.46.0", &keys),
            StagedVerdict::Refuse(Refusal::Downgrade)
        );
    }

    #[test]
    fn during_a_rotation_either_key_is_taken() {
        let (old, new) = (Signer::new(1), Signer::new(3));
        let both = UpdateKeys::from_pems([old.pem().as_str(), new.pem().as_str()]);
        for signer in [&old, &new] {
            let token = signer.token(&manifest());
            assert!(matches!(
                staged_install_verdict(Some(&token), "0.46.0", &both),
                StagedVerdict::Install { .. }
            ));
        }
    }

    /// Signed by Node's `crypto` as `sign-release.mjs` signs (`JSON.stringify` of the manifest,
    /// Ed25519, base64url), with the private key from the seed `[7; 32]`.
    const NODE_TOKEN: &str = "eyJ2ZXJzaW9uIjoiMC40Ny4wIiwic2hhNTEyIjoiYUdGemFBPT0iLCJzaXplIjoxMjM0NX0.bIqYiywsff916nBgnSj5gRmSsTOLPI6tw2meKH69yibGaZRju8hyH5aJTMHOYd4z1-t2wfCE_rvfmJ8iceJlAA";
    /// Its public key, as Node exports it.
    const NODE_PEM: &str = "-----BEGIN PUBLIC KEY-----
MCowBQYDK2VwAyEA6kpsY+KcUgq+9VB7Ey7F+ZVHdq6+vnuSQh7qaRRG0iw=
-----END PUBLIC KEY-----
";

    #[test]
    fn a_token_signed_by_node_verifies_and_the_test_signer_writes_the_same() {
        let keys = UpdateKeys::from_pems([NODE_PEM]);
        assert_eq!(decode_release_manifest(NODE_TOKEN, &keys), Some(manifest()));
        // Ed25519 is deterministic: the same seed and body give Node's token byte for byte, so the
        // tests' signer is the script's format and not just one this crate agrees with itself on.
        let signer = Signer::new(7);
        assert_eq!(signer.pem(), NODE_PEM);
        assert_eq!(signer.token(&manifest()), NODE_TOKEN);
    }

    #[test]
    fn a_token_as_node_writes_it_verifies() {
        // Padded base64url is read too: a token is never refused for its padding alone.
        let signer = Signer::new(1);
        let token = signer.token(&manifest());
        let (body, sig) = token.split_once('.').unwrap();
        let pad = |s: &str| format!("{s}{}", "=".repeat((4 - s.len() % 4) % 4));
        let padded = format!("{}.{}", pad(body), pad(sig));
        assert_eq!(decode_release_manifest(&padded, &signer.keys()), Some(manifest()));
    }

    /// This crate keeps its own copy of JavaScript's whitespace; it must be the core's and the
    /// secrets' set, every code point of it.
    #[test]
    fn js_trim_strips_what_the_other_crates_call_whitespace() {
        for c in (0..=0x10FFFF).filter_map(char::from_u32) {
            let here = js_trim(c.encode_utf8(&mut [0; 4])).is_empty();
            assert_eq!(here, manifold_core::js::js_space(c), "{:04X}", c as u32);
            assert_eq!(here, manifold_secrets::is_js_whitespace(c), "{:04X}", c as u32);
        }
    }
}
