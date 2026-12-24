//! The optional Manifold account (Electron's `auth-*` at 1d9af70f), UI-free: the API contract,
//! the offline ticket, the sealed session store and the account's lifecycle against `/v1`. To the
//! server the native app is a device of its own: it signs in itself and never takes Electron's
//! session.

pub mod contract;
pub mod copy;
pub mod manager;
pub mod oauth;
pub mod state;
pub mod store;
pub mod ticket;
pub mod transport;

pub use contract::Code;
pub use manager::{AuthManager, AuthOptions, LoginError, LoginOk, LoginResult, Reproof};
pub use state::{AuthState, AuthStatus};
pub use ticket::TicketKey;

/// The live API.
pub const PROD_API_URL: &str = "https://api.rahnlab.de";

/// Where the account talks to and whose tickets it believes.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Endpoint {
    pub api_url: String,
    pub key: Option<TicketKey>,
    pub bypass: bool,
}

impl Endpoint {
    /// The live server, unless `dev` (a debug build, never a shipped one: gotcha #14) and the
    /// environment says otherwise: `MANIFOLD_API_URL`, `MANIFOLD_AUTH_PUBKEY` (the PEM in base64)
    /// and `MANIFOLD_AUTH_BYPASS=1`. `env` reads a variable.
    pub fn resolve(dev: bool, env: impl Fn(&str) -> Option<String>) -> Endpoint {
        let var = |name: &str| if dev { env(name).filter(|v| !v.is_empty()) } else { None };
        let key = match var("MANIFOLD_AUTH_PUBKEY") {
            Some(b64) => decode_pem_b64(&b64),
            None => Some(TicketKey::production()),
        };
        Endpoint {
            api_url: var("MANIFOLD_API_URL")
                .map(|u| u.trim_end_matches('/').to_string())
                .unwrap_or_else(|| PROD_API_URL.into()),
            key,
            bypass: var("MANIFOLD_AUTH_BYPASS").as_deref() == Some("1"),
        }
    }
}

/// A key override that does not parse leaves no key at all (every ticket invalid), as Electron's
/// failing `createPublicKey` does, rather than quietly trusting the live server's key against a
/// test server.
fn decode_pem_b64(b64: &str) -> Option<TicketKey> {
    use base64::Engine;
    let pem = base64::engine::general_purpose::STANDARD.decode(b64.trim()).ok()?;
    TicketKey::from_pem(std::str::from_utf8(&pem).ok()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;
    use std::collections::HashMap;

    fn env(vars: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> + use<> {
        let map: HashMap<String, String> =
            vars.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        move |k| map.get(k).cloned()
    }

    #[test]
    fn a_shipped_build_ignores_every_override() {
        let signer = ticket::testing::TestSigner::new(4);
        let pem = base64::engine::general_purpose::STANDARD.encode(signer.pem());
        let vars = env(&[
            ("MANIFOLD_API_URL", "http://127.0.0.1:3001"),
            ("MANIFOLD_AUTH_PUBKEY", &pem),
            ("MANIFOLD_AUTH_BYPASS", "1"),
        ]);
        let shipped = Endpoint::resolve(false, &vars);
        assert_eq!(
            shipped,
            Endpoint {
                api_url: PROD_API_URL.into(),
                key: Some(TicketKey::production()),
                bypass: false
            }
        );
        // Control: the same environment does reach a debug build.
        let dev = Endpoint::resolve(true, &vars);
        assert_eq!(
            dev,
            Endpoint {
                api_url: "http://127.0.0.1:3001".into(),
                key: Some(signer.key()),
                bypass: true
            }
        );
    }

    #[test]
    fn a_debug_build_without_overrides_is_the_live_server() {
        assert_eq!(
            Endpoint::resolve(true, env(&[])),
            Endpoint {
                api_url: PROD_API_URL.into(),
                key: Some(TicketKey::production()),
                bypass: false
            }
        );
    }

    #[test]
    fn a_bad_key_override_trusts_no_ticket() {
        assert_eq!(Endpoint::resolve(true, env(&[("MANIFOLD_AUTH_PUBKEY", "!!")])).key, None);
    }
}
