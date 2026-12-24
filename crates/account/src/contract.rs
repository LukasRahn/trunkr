//! The auth API's contract (Electron's `src/shared/auth-contract.ts` at 1d9af70f): the limits, the
//! input checks the sign-in card runs before it sends anything, and the server's error codes.
//! The server stays the authority on every rule here; these only catch a typo before a round trip.

use manifold_secrets::is_js_whitespace;

pub const PASSWORD_MIN: usize = 10;
pub const PASSWORD_MAX: usize = 128;

/// RFC 5321's path limit, in UTF-16 units as JavaScript counts a string.
pub const EMAIL_MAX: usize = 254;

pub const USERNAME_MIN: usize = 3;
pub const USERNAME_MAX: usize = 20;

/// A pending two-factor proof's lifetime. The server enforces it; the client counts against the
/// same number so the code field stays offered exactly as long as a retry can still succeed.
pub const TOTP_PENDING_TTL_MS: i64 = 5 * 60_000;

/// Code attempts per proof of password, shared with the server for the same reason.
pub const TOTP_PENDING_MAX_ATTEMPTS: u32 = 5;

/// The most invite codes one admin call may create.
pub const ADMIN_INVITE_CREATE_MAX: u32 = 20;

/// Characters that change what a terminal renders. No address holds one, and each would be a
/// distinct address to the server (Electron's `INVISIBLE_CHARS`).
fn is_invisible(c: char) -> bool {
    matches!(
        c as u32,
        0x00..=0x1F
            | 0x7F..=0x9F
            | 0x061C
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060
            | 0x2066..=0x2069
            | 0xFEFF
    )
}

/// Loose on purpose (one `@`, a dot inside the domain, no spaces): the code mailed to the address
/// is the real check. Control and invisible characters are the one hard refusal.
pub fn is_valid_email(email: &str) -> bool {
    if email.encode_utf16().count() > EMAIL_MAX || email.chars().any(is_invisible) {
        return false;
    }
    // `^[^\s@]+@[^\s@]+\.[^\s@]+$`, with JavaScript's `\s`.
    let plain = |s: &str| !s.is_empty() && !s.chars().any(|c| c == '@' || is_js_whitespace(c));
    let Some((local, domain)) = email.split_once('@') else { return false };
    let dotted = domain
        .char_indices()
        .any(|(i, c)| c == '.' && plain(&domain[..i]) && plain(&domain[i + 1..]));
    plain(local) && dotted
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PasswordProblem {
    TooShort,
    TooLong,
}

/// The length rule, in UTF-16 units as the server counts.
pub fn validate_password(pw: &str) -> Option<PasswordProblem> {
    let len = pw.encode_utf16().count();
    if len < PASSWORD_MIN {
        Some(PasswordProblem::TooShort)
    } else if len > PASSWORD_MAX {
        Some(PasswordProblem::TooLong)
    } else {
        None
    }
}

/// The leaderboard name: `[A-Za-z0-9_-]{3,20}`. Shown on a public page, so an allowlist.
pub fn is_valid_username(name: &str) -> bool {
    (USERNAME_MIN..=USERNAME_MAX).contains(&name.len())
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// An authenticator code: exactly six ASCII digits (never a number round trip: a leading zero).
pub fn is_valid_totp_code(code: &str) -> bool {
    code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit())
}

/// The password reset's mailed code (#632) as typed: blanks and dashes dropped.
pub fn normalize_reset_code(raw: &str) -> String {
    raw.chars().filter(|c| !c.is_whitespace() && *c != '-').collect()
}

/// A password reset code: six ASCII digits, as the server's `isValidResetCode`.
pub fn is_valid_reset_code(code: &str) -> bool {
    is_valid_totp_code(code)
}

/// Crockford base32 without I, L, O, U, as invite and backup codes use it.
fn is_crockford(b: u8) -> bool {
    matches!(b, b'0'..=b'9' | b'A'..=b'H' | b'J' | b'K' | b'M' | b'N' | b'P'..=b'T' | b'V'..=b'Z')
}

/// A backup code as typed (`abcde-fghjk`, `ABCDE FGHJK`, the bare ten) in its compared form.
pub fn normalize_backup_code(raw: &str) -> String {
    raw.chars().filter(|&c| c != '-' && !is_js_whitespace(c)).collect::<String>().to_uppercase()
}

pub fn is_valid_backup_code_format(code: &str) -> bool {
    code.len() == 10 && code.bytes().all(is_crockford)
}

/// How a backup code is shown: two groups of five. Only for a code of the valid format.
pub fn format_backup_code(code: &str) -> String {
    match (code.get(..5), code.get(5..10)) {
        (Some(a), Some(b)) => format!("{a}-{b}"),
        _ => code.to_string(),
    }
}

/// An invite or mailed sign-up code as typed, in its compared form.
pub fn normalize_invite_code(raw: &str) -> String {
    raw.trim_matches(is_js_whitespace).to_uppercase()
}

/// `MANI-XXXXX-XXXXX-XXXXX` in Crockford base32.
pub fn is_valid_invite_code_format(code: &str) -> bool {
    let Some(rest) = code.strip_prefix("MANI") else { return false };
    let bytes = rest.as_bytes();
    bytes.len() == 18
        && bytes.chunks(6).all(|g| g[0] == b'-' && g[1..].iter().copied().all(is_crockford))
}

/// What a failed call reports: the server's wire code, or what the client found itself. The
/// server's codes are generic on purpose (no user enumeration); the sign-in card maps each to text.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Code {
    InvalidCredentials,
    RegistrationFailed,
    Locked,
    Unauthorized,
    InvalidRequest,
    RateLimited,
    Forbidden,
    NotFound,
    MailUnavailable,
    MailFailed,
    UsernameTaken,
    DisposableEmail,
    MxFailed,
    Cooldown,
    EmailCap,
    SignupCap,
    InvalidCode,
    TotpAlreadyEnabled,
    TotpNotEnabled,
    MfaRequired,
    ReauthRequired,
    /// A provider sign-in (#544): the address belongs to an account that signs in another way, or
    /// that provider account is linked already.
    AccountExists,
    /// Removing it would leave the account no way in (#634).
    LastMethod,
    /// A provider sign-in of a disabled account (#654): the provider proved the person, so the
    /// server says why.
    AccountDisabled,
    /// Two-factor setup on an account without a password (#651).
    PasswordRequired,
    /// The address is not confirmed yet (#635): Settings Sync and two-factor wait for it.
    EmailUnconfirmed,
    /// Redeem code on an account that has Premium for good (#636).
    AlreadyPremium,
    /// From the provider sign-in's browser tab: the user said no at the provider.
    Denied,
    /// The provider would not vouch for the address.
    UnverifiedEmail,
    /// The provider gave no usable answer.
    ProviderFailed,
    /// The browser sign-in took too long, or its tab came back after it ran out.
    Expired,
    /// The user stopped waiting for the browser.
    Cancelled,
    /// A code this build does not know (a newer server): shown as a generic failure.
    Other(String),
    /// No answer: offline, a timeout, a refused connection.
    Network,
    /// A 5xx that names no cause: the server, or the proxy in front of it, is in trouble. Nothing
    /// was decided about the request.
    ServerError,
    /// A newer sign-in replaced this one while it was in flight; its answer was dropped.
    Superseded,
    /// The server has no such route (an older server than this build).
    Unsupported,
}

const WIRE: [(&str, Code); 31] = [
    ("invalid-credentials", Code::InvalidCredentials),
    ("registration-failed", Code::RegistrationFailed),
    ("locked", Code::Locked),
    ("unauthorized", Code::Unauthorized),
    ("invalid-request", Code::InvalidRequest),
    ("rate-limited", Code::RateLimited),
    ("forbidden", Code::Forbidden),
    ("not-found", Code::NotFound),
    ("mail-unavailable", Code::MailUnavailable),
    ("mail-failed", Code::MailFailed),
    ("username-taken", Code::UsernameTaken),
    ("disposable-email", Code::DisposableEmail),
    ("mx-failed", Code::MxFailed),
    ("cooldown", Code::Cooldown),
    ("email-cap", Code::EmailCap),
    ("signup-cap", Code::SignupCap),
    ("invalid-code", Code::InvalidCode),
    ("totp-already-enabled", Code::TotpAlreadyEnabled),
    ("totp-not-enabled", Code::TotpNotEnabled),
    ("mfa-required", Code::MfaRequired),
    ("reauth-required", Code::ReauthRequired),
    ("account-exists", Code::AccountExists),
    ("last-method", Code::LastMethod),
    ("account-disabled", Code::AccountDisabled),
    ("password-required", Code::PasswordRequired),
    ("email-unconfirmed", Code::EmailUnconfirmed),
    ("already-premium", Code::AlreadyPremium),
    // The provider sign-in's loopback (`oauth`), not an error body.
    ("denied", Code::Denied),
    ("unverified-email", Code::UnverifiedEmail),
    ("provider-failed", Code::ProviderFailed),
    ("expired", Code::Expired),
];

impl Code {
    /// The code in an error body's `error` field.
    pub fn from_wire(code: &str) -> Code {
        WIRE.iter()
            .find(|(w, _)| *w == code)
            .map_or_else(|| Code::Other(code.to_string()), |(_, c)| c.clone())
    }

    /// The request got no decision, from no answer at all or from a server in trouble: the same
    /// try may go again, and what was typed is not to blame.
    pub fn no_answer(&self) -> bool {
        matches!(self, Code::Network | Code::ServerError)
    }

    /// The code's name, as Electron spells it.
    pub fn as_str(&self) -> &str {
        match self {
            Code::Other(s) => s,
            Code::Network => "network",
            Code::ServerError => "server-error",
            Code::Superseded => "superseded",
            Code::Unsupported => "unsupported",
            Code::Cancelled => "cancelled",
            known => WIRE.iter().find(|(_, c)| c == known).map_or("invalid-request", |(w, _)| w),
        }
    }
}

/// An admin invite's state for the list (Electron's `adminInviteState`): used wins; an unused one
/// is expired from `expires_at` on. No `expires_at` (a server before it) never expires.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum InviteState {
    Used,
    Open,
    Expired,
}

pub fn admin_invite_state(used_at: Option<i64>, expires_at: Option<i64>, now: i64) -> InviteState {
    if used_at.is_some_and(|t| t != 0) {
        InviteState::Used
    } else if expires_at.is_some_and(|e| e <= now) {
        InviteState::Expired
    } else {
        InviteState::Open
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn email_accepts_a_plain_address() {
        assert!(is_valid_email("a@b.de"));
        assert!(is_valid_email("first.last+tag@sub.example.co.uk"));
    }

    #[test]
    fn email_rejects_missing_at_dot_spaces_empty() {
        for bad in
            ["", "ab.de", "a@bde", "a b@c.de", "a@b .de", "@b.de", "a@.de", "a@b.", "a@@b.de"]
        {
            assert!(!is_valid_email(bad), "{bad:?}");
        }
    }

    #[test]
    fn email_rejects_overlong() {
        let at_limit = format!("{}@b.de", "a".repeat(EMAIL_MAX - 5));
        assert!(is_valid_email(&at_limit));
        assert!(!is_valid_email(&format!("a{at_limit}")));
    }

    #[test]
    fn email_rejects_control_and_invisible_chars() {
        for c in [
            '\u{0}', '\u{1b}', '\u{85}', '\u{200b}', '\u{200d}', '\u{202e}', '\u{2066}', '\u{feff}',
        ] {
            assert!(!is_valid_email(&format!("a{c}b@c.de")), "{c:?}");
        }
    }

    #[test]
    fn password_bounds() {
        assert_eq!(
            validate_password(&"a".repeat(PASSWORD_MIN - 1)),
            Some(PasswordProblem::TooShort)
        );
        assert_eq!(validate_password(&"a".repeat(PASSWORD_MIN)), None);
        assert_eq!(validate_password(&"a".repeat(PASSWORD_MAX)), None);
        assert_eq!(
            validate_password(&"a".repeat(PASSWORD_MAX + 1)),
            Some(PasswordProblem::TooLong)
        );
        // UTF-16 units, as the server counts: five emoji are ten.
        assert_eq!(validate_password(&"😀".repeat(5)), None);
    }

    #[test]
    fn invite_codes() {
        assert_eq!(normalize_invite_code("  mani-abcde-fghjk-mnpqr "), "MANI-ABCDE-FGHJK-MNPQR");
        assert!(is_valid_invite_code_format("MANI-ABCDE-FGHJK-MNPQR"));
        assert!(is_valid_invite_code_format("MANI-01234-56789-VWXYZ"));
        for bad in [
            "MANX-ABCDE-FGHJK-MNPQR",
            "MANI-ABCD-FGHJK-MNPQR",
            "MANI-ABCDE-FGHJK-MNPQRS",
            "MANI-ABCDE-FGHJK",
            "MANI-ABCDI-FGHJK-MNPQR",
            "MANI-ABCDL-FGHJK-MNPQR",
            "MANI-ABCDO-FGHJK-MNPQR",
            "MANI-ABCDU-FGHJK-MNPQR",
            "mani-abcde-fghjk-mnpqr",
            "MANI_ABCDE-FGHJK-MNPQR",
        ] {
            assert!(!is_valid_invite_code_format(bad), "{bad}");
        }
    }

    #[test]
    fn usernames() {
        for good in ["abc", "a_b-c", "Pilot_42", &"x".repeat(USERNAME_MAX)] {
            assert!(is_valid_username(good), "{good}");
        }
        let long = "x".repeat(USERNAME_MAX + 1);
        for bad in [
            "",
            "ab",
            &long,
            "has space",
            "html<b>",
            "ümlaut",
            "a@b",
            "\u{1b}[2Jrow",
            "zwj\u{200d}x",
            "tab\tx",
        ] {
            assert!(!is_valid_username(bad), "{bad:?}");
        }
    }

    #[test]
    fn totp_and_backup_codes() {
        assert!(is_valid_totp_code("012345"));
        for bad in ["12345", "1234567", "12345a", "١٢٣٤٥٦", " 12345"] {
            assert!(!is_valid_totp_code(bad), "{bad:?}");
        }
        assert_eq!(normalize_backup_code(" abcde-fghjk "), "ABCDEFGHJK");
        assert_eq!(normalize_backup_code("ABCDE FGHJK"), "ABCDEFGHJK");
        assert!(is_valid_backup_code_format("ABCDEFGHJK"));
        assert!(!is_valid_backup_code_format("ABCDEFGHJI"));
        assert!(!is_valid_backup_code_format("ABCDEFGHJ"));
        assert_eq!(format_backup_code("ABCDEFGHJK"), "ABCDE-FGHJK");
    }

    #[test]
    fn codes_round_trip_and_keep_unknown_ones() {
        for (wire, code) in WIRE.iter() {
            assert_eq!(&Code::from_wire(wire), code);
            assert_eq!(code.as_str(), *wire);
        }
        assert_eq!(Code::from_wire("brand-new"), Code::Other("brand-new".into()));
        assert_eq!(Code::from_wire("brand-new").as_str(), "brand-new");
        assert_eq!(Code::Network.as_str(), "network");
    }

    #[test]
    fn invite_state() {
        assert_eq!(admin_invite_state(Some(5), Some(1), 10), InviteState::Used);
        assert_eq!(admin_invite_state(None, Some(11), 10), InviteState::Open);
        assert_eq!(admin_invite_state(None, Some(10), 10), InviteState::Expired);
        assert_eq!(admin_invite_state(None, None, i64::MAX), InviteState::Open);
    }
}
