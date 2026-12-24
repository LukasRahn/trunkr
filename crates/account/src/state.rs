//! What the app shows for the account (Electron's `src/shared/auth-state.ts` at 1d9af70f), from
//! the session's ticket and when the server last confirmed the session.
//!
//! Unlike Electron, a session the server cannot be asked about stays signed in (#547): the account
//! is optional and nothing on this device hangs on it, so only the server's own no (or the user)
//! signs out. The ticket's expiry ends just what only a fresh ticket may show, the admin area.

use crate::ticket::TicketPayload;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AuthStatus {
    LoggedOut,
    /// The server confirmed the session within [`ONLINE_FRESH_MS`].
    LoggedIn,
    /// A session is held and the server has not confirmed it lately: unreachable, or not asked
    /// yet. Not a deadline, it stays this way until the server answers.
    Offline,
}

/// The account as the UI sees it. Never a token.
#[derive(Clone, PartialEq, Debug)]
pub struct AuthState {
    pub status: AuthStatus,
    /// The account's id on the server (the ticket's `sub`): what this device keeps per account
    /// hangs on it, as an address can change. `None` signed out.
    pub id: Option<i64>,
    pub email: Option<String>,
    /// The admin claim of a ticket that has not expired. It only shows the admin area; the server
    /// checks every call.
    pub is_admin: bool,
    /// The leaderboard name, three ways: `None` = unknown (an offline start, an older server; never
    /// prompt then), `Some(None)` = none chosen yet (the prompt is due), `Some(Some(_))` = chosen.
    pub username: Option<Option<String>>,
    pub leaderboard_hidden: Option<bool>,
    /// Two-factor: `None` = unknown (offline, an older server). Show unknown as unavailable,
    /// never as off.
    pub totp_enabled: Option<bool>,
    /// Premium (#636) as the server last said; `None` = unknown (offline, an older server).
    pub premium: Option<Premium>,
    /// The provider the session signed in through (`oauth::PROVIDERS`), so a re-proof goes the same
    /// way; `None` = the password.
    pub provider: Option<String>,
    /// The address was confirmed (#635): `None` = unknown (offline, an older server), never shown
    /// as unconfirmed.
    pub email_confirmed: Option<bool>,
    /// The account has a password (#652); `false` = made through a provider. `None` = unknown
    /// (offline, an older server).
    pub has_password: Option<bool>,
}

/// What Premium unlocks: the server's list (`premium.ts`), mirrored. More can join later.
pub const PREMIUM_FEATURES: [&str; 1] = ["sync"];

/// A Premium feature as the app names it.
pub fn premium_feature_name(feature: &str) -> &str {
    match feature {
        "sync" => "Settings Sync",
        other => other,
    }
}

/// An account's Premium (#636): the server decides, the app shows it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Premium {
    pub active: bool,
    /// When it ends; `None` = no end (the alpha, a code for good), or none at all.
    pub until: Option<i64>,
    /// `alpha` or `code`; `None` without Premium.
    pub source: Option<String>,
    /// An alpha account whose address is not confirmed: confirming it keeps Premium.
    pub confirm_to_keep: bool,
    /// Premium ended: the synced settings can still be pulled until then.
    pub read_only_until: Option<i64>,
    /// Premium ended and the synced settings were removed since.
    pub vault_removed: bool,
}

impl Premium {
    /// The alpha's, which needs no code and takes none.
    pub fn alpha(&self) -> bool {
        self.active && self.source.as_deref() == Some("alpha")
    }

    pub fn unlocks(&self, feature: &str) -> bool {
        self.active && PREMIUM_FEATURES.contains(&feature)
    }
}

impl AuthState {
    pub fn logged_out() -> AuthState {
        AuthState {
            status: AuthStatus::LoggedOut,
            id: None,
            email: None,
            is_admin: false,
            username: None,
            leaderboard_hidden: None,
            totp_enabled: None,
            premium: None,
            provider: None,
            email_confirmed: None,
            has_password: None,
        }
    }

    /// The provider "confirm it's you" goes through: only for an account without a password
    /// (#652), whose provider is its only proof. Unknown keeps the way the session signed in, as
    /// an older server still counts a provider sign-in as the proof. `None` = the password.
    pub fn reproof_provider(&self) -> Option<&str> {
        self.provider.as_deref().filter(|_| self.has_password != Some(true))
    }
}

/// A refresh within this long counts as online (two to three of the 15-minute beats, so one
/// dropped beat does not flip the UI to offline).
pub const ONLINE_FRESH_MS: i64 = 40 * 60_000;

/// `ticket` is the held session's, its signature checked (`ticket::verify_ticket`) and expired or
/// not: `None` (no session, or a ticket nobody signed) is the only signed-out state.
pub fn compute_auth_state(
    ticket: Option<&TicketPayload>,
    last_refresh_ok_at: Option<i64>,
    now_ms: i64,
) -> AuthState {
    let Some(t) = ticket else { return AuthState::logged_out() };
    let fresh = last_refresh_ok_at.is_some_and(|at| now_ms - at < ONLINE_FRESH_MS);
    AuthState {
        status: if fresh { AuthStatus::LoggedIn } else { AuthStatus::Offline },
        id: Some(t.sub as i64),
        email: Some(t.email.clone()),
        is_admin: t.adm == Some(true) && t.live_at(now_ms),
        ..AuthState::logged_out()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 10_000_000_000;

    fn ticket(adm: Option<bool>) -> TicketPayload {
        let exp = (NOW + 86_400_000) as f64;
        TicketPayload { sub: 1.0, email: "a@b.de".into(), iat: 0.0, exp, adm }
    }

    #[test]
    fn no_ticket_is_logged_out() {
        assert_eq!(compute_auth_state(None, Some(NOW), NOW), AuthState::logged_out());
    }

    #[test]
    fn fresh_refresh_is_logged_in() {
        let s = compute_auth_state(Some(&ticket(None)), Some(NOW - 1000), NOW);
        assert_eq!(s.status, AuthStatus::LoggedIn);
        assert_eq!(s.email.as_deref(), Some("a@b.de"));
        assert_eq!(s.id, Some(1), "the ticket's user id");
    }

    /// #695: the card that names them must not print a wire id.
    #[test]
    fn every_premium_feature_has_a_name() {
        for feature in PREMIUM_FEATURES {
            assert_ne!(premium_feature_name(feature), feature);
        }
    }

    #[test]
    fn stale_or_missing_refresh_is_offline() {
        let t = ticket(None);
        assert_eq!(
            compute_auth_state(Some(&t), Some(NOW - 3_600_000), NOW).status,
            AuthStatus::Offline
        );
        assert_eq!(compute_auth_state(Some(&t), None, NOW).status, AuthStatus::Offline);
    }

    /// #547: the ticket running out is no sign-out. The session is still whose it was, offline.
    #[test]
    fn an_expired_ticket_stays_signed_in_offline() {
        let t = ticket(None);
        let later = t.exp as i64 + 30 * 86_400_000;
        let s = compute_auth_state(Some(&t), Some(NOW), later);
        assert_eq!(s.status, AuthStatus::Offline);
        assert_eq!(s.email.as_deref(), Some("a@b.de"));
    }

    #[test]
    fn the_online_window_is_forty_minutes_exclusive() {
        let t = ticket(None);
        assert_eq!(ONLINE_FRESH_MS, 2_400_000);
        let at = |age| compute_auth_state(Some(&t), Some(NOW - age), NOW).status;
        assert_eq!(at(ONLINE_FRESH_MS - 1), AuthStatus::LoggedIn);
        assert_eq!(at(ONLINE_FRESH_MS), AuthStatus::Offline);
    }

    /// #652: a provider sign-in proves no password, so an account with one confirms with it.
    #[test]
    fn only_an_account_without_a_password_confirms_through_its_provider() {
        let via = |provider: Option<&str>, has_password| AuthState {
            provider: provider.map(Into::into),
            has_password,
            ..AuthState::logged_out()
        };
        assert_eq!(via(Some("google"), Some(true)).reproof_provider(), None);
        assert_eq!(via(Some("google"), Some(false)).reproof_provider(), Some("google"));
        assert_eq!(via(Some("google"), None).reproof_provider(), Some("google"));
        assert_eq!(via(None, None).reproof_provider(), None);
    }

    #[test]
    fn the_admin_claim_becomes_is_admin() {
        assert!(compute_auth_state(Some(&ticket(Some(true))), Some(NOW), NOW).is_admin);
        assert!(!compute_auth_state(Some(&ticket(None)), Some(NOW), NOW).is_admin);
        assert!(!compute_auth_state(Some(&ticket(Some(false))), Some(NOW), NOW).is_admin);
    }

    /// The one thing the expiry still ends: an admin claim the server has not renewed.
    #[test]
    fn an_expired_ticket_shows_no_admin_area() {
        let t = ticket(Some(true));
        let at = |now| compute_auth_state(Some(&t), Some(NOW), now).is_admin;
        assert!(at(t.exp as i64 - 1));
        assert!(!at(t.exp as i64));
    }
}
