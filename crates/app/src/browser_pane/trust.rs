//! The certificates the user went past ([`super::page::Page::trust_host`]), for as long as the app
//! runs: by the page's store, the server's host with its port, and the certificate itself. Another
//! one of the same server is asked about anew.

use std::cell::RefCell;
use std::collections::HashSet;

use trunkr_core::browser_pane::{Store, may_trust};

/// A server near this computer ([`may_trust`]), and the certificate it showed.
pub type Shown = (String, Vec<u8>);

thread_local! {
    static PASSED: RefCell<HashSet<(Store, Shown)>> = RefCell::default();
}

pub fn pass(store: &Store, shown: Shown) {
    PASSED.with_borrow_mut(|passed| passed.insert((store.clone(), shown)));
}

/// Whether the user went past this very certificate in `store`. WebKitGTK keeps count of that itself.
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub fn is_passed(store: &Store, shown: &Shown) -> bool {
    PASSED.with_borrow(|passed| passed.iter().any(|(s, one)| s == store && one == shown))
}

/// Whether the user went past a certificate of `url`'s host in `store`.
pub fn is_unchecked(store: &Store, url: &str) -> bool {
    let Some(host) = may_trust(url) else { return false };
    PASSED.with_borrow(|passed| passed.iter().any(|(s, (h, _))| s == store && *h == host))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// It holds for one server, one certificate and one store, and never for a public host.
    #[test]
    fn a_certificate_passes_where_the_user_went_past_it() {
        let shown = |host: &str, bytes: &[u8]| (host.to_owned(), bytes.to_vec());
        pass(&Store::Shared, shown("localhost:8443", b"one"));
        assert!(is_passed(&Store::Shared, &shown("localhost:8443", b"one")));
        assert!(!is_passed(&Store::Shared, &shown("localhost:8443", b"two")));
        assert!(!is_passed(&Store::Shared, &shown("localhost:9443", b"one")));
        assert!(!is_passed(&Store::Private(1), &shown("localhost:8443", b"one")));
        assert!(is_unchecked(&Store::Shared, "https://localhost:8443/a"));
        assert!(!is_unchecked(&Store::Shared, "https://localhost/a"));
        assert!(!is_unchecked(&Store::Private(1), "https://localhost:8443/a"));
        pass(&Store::Shared, shown("example.com:443", b"one"));
        assert!(!is_unchecked(&Store::Shared, "https://example.com/"));
    }
}
