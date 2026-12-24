//! The offline ticket (Electron's `src/shared/auth-ticket.ts` at 1d9af70f):
//! `base64url(JSON payload) "." base64url(Ed25519 signature)`. The server signs it; the app checks
//! it with the public key built in, so whose session this is cannot be forged without a network
//! call. Its expiry ends what only a fresh ticket may show (the admin area), never the session:
//! the account is optional, and offline is not signed out (#547).

use base64::Engine;
use base64::engine::DecodePaddingMode;
use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig, STANDARD};
use ring::signature::{ED25519, UnparsedPublicKey};
use serde_json::Value;

/// The public half of the key `api.rahnlab.de` signs tickets with (Electron's `auth-pubkey.ts`).
/// Replace it only when the server's key pair is regenerated.
pub const PROD_PUBKEY_PEM: &str = "-----BEGIN PUBLIC KEY-----
MCowBQYDK2VwAyEAKZwYH/4E+9NkqxtlJbczulxzUY+FZVT0XWLn2gHDyZo=
-----END PUBLIC KEY-----
";

/// The DER prefix of an Ed25519 `SubjectPublicKeyInfo`; the 32 key bytes follow it.
const SPKI_ED25519: [u8; 12] =
    [0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00];

/// base64url as Node writes it (no padding), read with or without padding.
const URL_SAFE: GeneralPurpose = GeneralPurpose::new(
    &base64::alphabet::URL_SAFE,
    GeneralPurposeConfig::new()
        .with_encode_padding(false)
        .with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

/// An Ed25519 public key that checks tickets.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct TicketKey([u8; 32]);

impl TicketKey {
    /// An SPKI PEM (`-----BEGIN PUBLIC KEY-----`) holding an Ed25519 key, else `None`.
    pub fn from_pem(pem: &str) -> Option<TicketKey> {
        let body: String = pem
            .lines()
            .map(str::trim)
            .skip_while(|l| *l != "-----BEGIN PUBLIC KEY-----")
            .skip(1)
            .take_while(|l| *l != "-----END PUBLIC KEY-----")
            .collect();
        let der = STANDARD.decode(body).ok()?;
        let key = der.strip_prefix(&SPKI_ED25519[..])?;
        Some(TicketKey(key.try_into().ok()?))
    }

    /// The server's key.
    pub fn production() -> TicketKey {
        TicketKey::from_pem(PROD_PUBKEY_PEM).expect("the built-in key is a valid PEM")
    }

    fn verify(&self, data: &[u8], sig: &[u8]) -> bool {
        UnparsedPublicKey::new(&ED25519, &self.0).verify(data, sig).is_ok()
    }
}

/// A ticket's claims. Times are ms since the epoch.
#[derive(Clone, PartialEq, Debug)]
pub struct TicketPayload {
    /// The user id.
    pub sub: f64,
    pub email: String,
    pub iat: f64,
    /// Expiry: the server's `iat + TICKET_TTL_MS`. Past it the claims above still say whose session
    /// this is ([`verify_ticket`]); `adm` no longer counts.
    pub exp: f64,
    /// An admin account. Absent on older tickets and on every non-admin.
    pub adm: Option<bool>,
}

/// The payload if the signature verifies and the shape is right, expired or not; `None` for
/// anything else, never a panic.
pub fn verify_ticket(ticket: &str, key: &TicketKey) -> Option<TicketPayload> {
    let mut parts = ticket.split('.');
    let (body, sig) = (parts.next()?, parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    let body = URL_SAFE.decode(body).ok()?;
    let sig = URL_SAFE.decode(sig).ok()?;
    if body.is_empty() || sig.is_empty() || !key.verify(&body, &sig) {
        return None;
    }
    parse_payload(&body)
}

impl TicketPayload {
    /// Not expired at `now_ms`.
    pub fn live_at(&self, now_ms: i64) -> bool {
        self.exp > now_ms as f64
    }
}

/// The shape check after the signature (Electron's `typeof` checks): numbers, a string, and `adm`
/// a boolean when present. A signed body that is not an object is refused too.
fn parse_payload(body: &[u8]) -> Option<TicketPayload> {
    let v: Value = serde_json::from_slice(body).ok()?;
    let o = v.as_object()?;
    let adm = match o.get("adm") {
        None => None,
        Some(Value::Bool(b)) => Some(*b),
        Some(_) => return None,
    };
    Some(TicketPayload {
        sub: o.get("sub")?.as_f64()?,
        email: o.get("email")?.as_str()?.to_string(),
        iat: o.get("iat")?.as_f64()?,
        exp: o.get("exp")?.as_f64()?,
        adm,
    })
}

/// Signs tickets the way the server does, for tests here and in the crates that build on this one.
#[cfg(any(test, feature = "test-support"))]
pub mod testing {
    use super::*;
    use ring::signature::{Ed25519KeyPair, KeyPair};

    /// A key pair from a fixed seed, so a test is repeatable.
    pub struct TestSigner(Ed25519KeyPair);

    impl TestSigner {
        pub fn new(seed: u8) -> TestSigner {
            TestSigner(Ed25519KeyPair::from_seed_unchecked(&[seed; 32]).expect("valid seed"))
        }

        pub fn key(&self) -> TicketKey {
            TicketKey(self.0.public_key().as_ref().try_into().expect("32 bytes"))
        }

        /// The key as the SPKI PEM Node exports.
        pub fn pem(&self) -> String {
            let der = [&SPKI_ED25519[..], self.0.public_key().as_ref()].concat();
            format!(
                "-----BEGIN PUBLIC KEY-----\n{}\n-----END PUBLIC KEY-----\n",
                STANDARD.encode(der)
            )
        }

        /// `body` signed, as a ticket.
        pub fn sign_raw(&self, body: &[u8]) -> String {
            let sig = self.0.sign(body);
            format!("{}.{}", URL_SAFE.encode(body), URL_SAFE.encode(sig.as_ref()))
        }

        /// A ticket for `email` that expires at `exp`, in the key order the server writes.
        pub fn ticket(&self, email: &str, exp: i64, adm: bool) -> String {
            let mut body = serde_json::json!({ "sub": 1, "email": email, "iat": 0, "exp": exp });
            if adm {
                body["adm"] = true.into();
            }
            self.sign_raw(body.to_string().as_bytes())
        }
    }

    /// The base64url engine, for tests that forge a body.
    pub fn b64url(data: &[u8]) -> String {
        URL_SAFE.encode(data)
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{TestSigner, b64url};
    use super::*;

    /// A ticket as a caller that needs a live one reads it: signed, and not expired at `now_ms`.
    fn decode_ticket(ticket: &str, key: &TicketKey, now_ms: i64) -> Option<TicketPayload> {
        verify_ticket(ticket, key).filter(|t| t.live_at(now_ms))
    }

    fn payload_json() -> String {
        r#"{"sub":7,"email":"a@b.de","iat":1000,"exp":2000}"#.into()
    }

    fn payload() -> TicketPayload {
        TicketPayload { sub: 7.0, email: "a@b.de".into(), iat: 1000.0, exp: 2000.0, adm: None }
    }

    #[test]
    fn round_trips_a_signed_payload() {
        let s = TestSigner::new(1);
        let t = s.sign_raw(payload_json().as_bytes());
        assert_eq!(decode_ticket(&t, &s.key(), 1500), Some(payload()));
    }

    #[test]
    fn rejects_an_expired_ticket() {
        let s = TestSigner::new(1);
        let t = s.sign_raw(payload_json().as_bytes());
        assert_eq!(decode_ticket(&t, &s.key(), 1999), Some(payload()));
        assert_eq!(decode_ticket(&t, &s.key(), 2000), None);
    }

    #[test]
    fn an_expired_ticket_still_verifies() {
        let s = TestSigner::new(1);
        let t = s.sign_raw(payload_json().as_bytes());
        assert_eq!(verify_ticket(&t, &s.key()), Some(payload()));
        assert!(!payload().live_at(2000));
        // The signature is still what counts: another key's ticket names nobody.
        assert_eq!(verify_ticket(&t, &TestSigner::new(2).key()), None);
    }

    #[test]
    fn rejects_a_tampered_payload() {
        let s = TestSigner::new(1);
        let t = s.sign_raw(payload_json().as_bytes());
        let forged = b64url(br#"{"sub":7,"email":"a@b.de","iat":1000,"exp":9000000000000}"#);
        let sig = t.split('.').nth(1).unwrap();
        assert_eq!(decode_ticket(&format!("{forged}.{sig}"), &s.key(), 1500), None);
    }

    #[test]
    fn rejects_a_ticket_signed_by_another_key() {
        let t = TestSigner::new(2).sign_raw(payload_json().as_bytes());
        assert_eq!(decode_ticket(&t, &TestSigner::new(1).key(), 1500), None);
        // Control: the same ticket passes under its own key.
        assert!(decode_ticket(&t, &TestSigner::new(2).key(), 1500).is_some());
    }

    #[test]
    fn rejects_garbage_and_wrong_shapes() {
        let s = TestSigner::new(1);
        let k = s.key();
        for junk in ["not-a-ticket", "a.b.c", "", ".", "!!.??"] {
            assert_eq!(decode_ticket(junk, &k, 0), None, "{junk:?}");
        }
        for body in [
            r#"{"sub":"x","email":"a@b.de","iat":1000,"exp":2000}"#,
            r#"{"sub":7,"email":5,"iat":1000,"exp":2000}"#,
            r#"{"sub":7,"email":"a@b.de","exp":2000}"#,
            r#"{"sub":7,"email":"a@b.de","iat":1000,"exp":"2000"}"#,
        ] {
            assert_eq!(decode_ticket(&s.sign_raw(body.as_bytes()), &k, 1500), None, "{body}");
        }
    }

    #[test]
    fn a_validly_signed_non_object_body_is_refused() {
        let s = TestSigner::new(1);
        // Control: the signature gate passes, so what refuses these is the shape check.
        let t = s.sign_raw(b"null");
        let (b, sig) = t.split_once('.').unwrap();
        assert!(s.key().verify(&URL_SAFE.decode(b).unwrap(), &URL_SAFE.decode(sig).unwrap()));
        for json in ["null", "42", "\"hi\"", "true", "[]"] {
            assert_eq!(decode_ticket(&s.sign_raw(json.as_bytes()), &s.key(), 0), None, "{json}");
        }
    }

    #[test]
    fn adm_claim() {
        let s = TestSigner::new(1);
        let k = s.key();
        let admin = decode_ticket(&s.ticket("a@b.de", 10_000, true), &k, 5).unwrap();
        assert_eq!(admin.adm, Some(true));
        let plain = decode_ticket(&s.ticket("a@b.de", 10_000, false), &k, 5).unwrap();
        assert_eq!(plain.adm, None);
        let body = br#"{"sub":1,"email":"a@b.de","iat":0,"exp":10000,"adm":"yes"}"#;
        assert_eq!(decode_ticket(&s.sign_raw(body), &k, 5), None);
    }

    #[test]
    fn padded_base64url_is_read_too() {
        let s = TestSigner::new(1);
        let t = s.sign_raw(payload_json().as_bytes());
        let (b, sig) = t.split_once('.').unwrap();
        let pad = |x: &str| format!("{x}{}", "=".repeat((4 - x.len() % 4) % 4));
        assert_eq!(
            decode_ticket(&format!("{}.{}", pad(b), pad(sig)), &s.key(), 1500),
            Some(payload())
        );
    }

    #[test]
    fn pem_parsing() {
        let s = TestSigner::new(3);
        assert_eq!(TicketKey::from_pem(&s.pem()), Some(s.key()));
        assert_eq!(TicketKey::from_pem(&s.pem().replace("\n", "\r\n")), Some(s.key()));
        assert_eq!(TicketKey::from_pem("junk"), None);
        // An RSA-looking or truncated key is not an Ed25519 one.
        let short = format!(
            "-----BEGIN PUBLIC KEY-----\n{}\n-----END PUBLIC KEY-----\n",
            STANDARD.encode(&SPKI_ED25519[..])
        );
        assert_eq!(TicketKey::from_pem(&short), None);
        // The built-in key parses.
        let _ = TicketKey::production();
    }
}
