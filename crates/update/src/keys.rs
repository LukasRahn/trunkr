//! The keys a release manifest is checked against (Electron's `update-pubkey.ts`): the public halves
//! of the Ed25519 pair(s) CI signs with (`UPDATE_SIGNING_KEY`; the private key's backup lives with
//! the user, never in a repository).
//!
//! A LIST on purpose (key rotation): while a rotation is in flight a client must take a release
//! signed by either key, or every client that has not updated yet is stranded on the old one. To
//! rotate: 1) add the new key here, 2) ship a release still signed by the old key, 3) swap the CI
//! secret to the new private key, 4) drop the old key once every supported client is past step 2.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use ring::signature::{ED25519, UnparsedPublicKey};

/// Electron's `PROD_UPDATE_PUBKEYS_PEM`.
pub const PROD_UPDATE_PUBKEYS_PEM: [&str; 1] = ["-----BEGIN PUBLIC KEY-----
MCowBQYDK2VwAyEAdYd48Xc0QH9SuTtrqNE0OHMgtXdI0i2W0DBu7zrovsY=
-----END PUBLIC KEY-----
"];

/// The keys the gallery's list is checked against (#942): a pair of its own, never the update
/// key's, so a key that signs one can sign nothing of the other. The signing key lives only in
/// the website repository's `gallery` environment (the branch `main` only); its backup with the
/// user. Empty until the user's pair exists: then every fetched list is refused, and the app
/// shows the list it ships. Rotated as the update keys are (above).
pub const GALLERY_PUBKEYS_PEM: [&str; 0] = [];

/// The DER prefix of an Ed25519 `SubjectPublicKeyInfo`; the 32 key bytes follow it.
pub(crate) const SPKI_ED25519: [u8; 12] =
    [0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00];

/// The keys a signature may be made with: any one of them verifying is enough.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateKeys(Vec<[u8; 32]>);

impl UpdateKeys {
    /// The keys of `pems` that are usable Ed25519 public keys. One that is not is left out, as
    /// Electron's client skips it; a list left empty refuses every release.
    pub fn from_pems<'a>(pems: impl IntoIterator<Item = &'a str>) -> UpdateKeys {
        UpdateKeys(pems.into_iter().filter_map(key_from_pem).collect())
    }

    /// The keys built in.
    pub fn production() -> UpdateKeys {
        UpdateKeys::from_pems(PROD_UPDATE_PUBKEYS_PEM)
    }

    /// The keys the gallery's list is checked against (#942).
    pub fn gallery() -> UpdateKeys {
        UpdateKeys::from_pems(GALLERY_PUBKEYS_PEM)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether `sig` is a signature of `data` by one of the keys.
    pub fn verify(&self, data: &[u8], sig: &[u8]) -> bool {
        self.0.iter().any(|key| UnparsedPublicKey::new(&ED25519, key).verify(data, sig).is_ok())
    }

    /// [`verify`](Self::verify) of a signature as a `.sig` file has it: base64 (standard), a line
    /// end around it allowed. Anything else is no signature.
    pub fn verify_base64(&self, data: &[u8], sig: &str) -> bool {
        STANDARD.decode(sig.trim()).is_ok_and(|sig| self.verify(data, &sig))
    }
}

/// The 32 key bytes of an SPKI PEM (`-----BEGIN PUBLIC KEY-----`) holding an Ed25519 key.
fn key_from_pem(pem: &str) -> Option<[u8; 32]> {
    let mut lines = pem.lines().map(str::trim);
    lines.find(|l| *l == "-----BEGIN PUBLIC KEY-----")?;
    let mut body = String::new();
    for line in lines.by_ref() {
        if line == "-----END PUBLIC KEY-----" {
            let der = STANDARD.decode(body).ok()?;
            return der.strip_prefix(&SPKI_ED25519[..])?.try_into().ok();
        }
        body.push_str(line);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the account's ticket checks against (`manifold_account::ticket::PROD_PUBKEY_PEM`): a
    /// key of the other trust domain, which must never be pasted over the update key.
    const AUTH_PUBKEY_PEM: &str = "-----BEGIN PUBLIC KEY-----
MCowBQYDK2VwAyEAKZwYH/4E+9NkqxtlJbczulxzUY+FZVT0XWLn2gHDyZo=
-----END PUBLIC KEY-----
";

    #[test]
    fn every_built_in_key_is_a_usable_ed25519_key() {
        // A corrupt key fails silently in the app: every update refused, forever.
        assert!(!PROD_UPDATE_PUBKEYS_PEM.is_empty());
        for (i, pem) in PROD_UPDATE_PUBKEYS_PEM.iter().enumerate() {
            assert!(key_from_pem(pem).is_some(), "PROD_UPDATE_PUBKEYS_PEM[{i}]");
        }
        assert!(!UpdateKeys::production().is_empty());
    }

    #[test]
    fn a_mangled_pem_is_no_key() {
        let good = PROD_UPDATE_PUBKEYS_PEM[0];
        // The algorithm OID corrupted, the header gone, the block cut short.
        assert_eq!(key_from_pem(&good.replace("MCowBQYDK2Vw", "MCowBQYDK2Vx")), None);
        assert_eq!(key_from_pem(&good.replace("-----BEGIN PUBLIC KEY-----", "")), None);
        assert_eq!(key_from_pem(&good.replace("-----END PUBLIC KEY-----", "")), None);
        assert!(UpdateKeys::from_pems(["not a key"]).is_empty());
    }

    /// #942: the gallery's list has keys of its own: no update key is one of them, and while
    /// none is built in, nothing verifies.
    #[test]
    fn the_gallery_has_its_own_keys() {
        let gallery = UpdateKeys::gallery();
        for pem in GALLERY_PUBKEYS_PEM {
            assert!(key_from_pem(pem).is_some(), "a gallery key that is no key");
            assert!(!PROD_UPDATE_PUBKEYS_PEM.contains(&pem), "the update key in the gallery's");
            assert_ne!(pem.trim(), AUTH_PUBKEY_PEM.trim());
        }
        assert_eq!(gallery.0.len(), GALLERY_PUBKEYS_PEM.len(), "each built-in key is usable");
        if gallery.is_empty() {
            assert!(!gallery.verify(b"list", &[0; 64]), "no key: nothing verifies");
        }
        assert_ne!(gallery, UpdateKeys::production());
    }

    /// #942: a `.sig` file's base64 verifies as its bytes do; one byte off, another key, or no
    /// base64 at all does not.
    #[test]
    fn a_base64_signature_verifies_only_for_its_bytes_and_key() {
        use ring::signature::{Ed25519KeyPair, KeyPair};
        let rng = ring::rand::SystemRandom::new();
        let pair = |_| {
            let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
            Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap()
        };
        let (ours, theirs) = (pair(0), pair(1));
        let pem = |pair: &Ed25519KeyPair| {
            let der = [&SPKI_ED25519[..], pair.public_key().as_ref()].concat();
            let body = STANDARD.encode(der);
            format!("-----BEGIN PUBLIC KEY-----\n{body}\n-----END PUBLIC KEY-----\n")
        };
        let keys = UpdateKeys::from_pems([pem(&ours).as_str()]);
        let list = b"{\"schema\":1}";
        let sig = STANDARD.encode(ours.sign(list));
        assert!(keys.verify_base64(list, &sig));
        assert!(keys.verify_base64(list, &format!("{sig}\r\n")), "a line end after it");
        assert!(!keys.verify_base64(b"{\"schema\":2}", &sig), "other bytes");
        let other = STANDARD.encode(theirs.sign(list));
        assert!(!keys.verify_base64(list, &other), "another key");
        assert!(!keys.verify_base64(list, "not base64!"));
        assert!(!keys.verify_base64(list, ""));
    }

    #[test]
    fn the_update_key_is_not_the_account_key() {
        for pem in PROD_UPDATE_PUBKEYS_PEM {
            assert_ne!(pem.trim(), AUTH_PUBKEY_PEM.trim());
            assert_ne!(key_from_pem(pem), key_from_pem(AUTH_PUBKEY_PEM));
        }
    }
}
