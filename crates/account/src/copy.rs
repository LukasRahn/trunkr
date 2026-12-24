//! What the app says about the account (Electron's `auth-screen.ts`, `shared/account-button.ts`,
//! the Account card of `settings-panel.ts`, `username-dialog.ts` / `shared/username-save.ts` and
//! `totp-ui.ts` at 1d9af70f). Offline is worded as a state, not as Electron's deadline (#547).
//! Pure, so the wording and the form's checks are tested without a window. Times come in as
//! labels from the caller: formatting in the user's time zone is the app's business.

use crate::contract::{
    Code, PASSWORD_MAX, PASSWORD_MIN, USERNAME_MAX, USERNAME_MIN, is_valid_backup_code_format,
    is_valid_email, is_valid_reset_code, is_valid_totp_code, is_valid_username,
    normalize_backup_code, normalize_reset_code, validate_password,
};
use crate::contract::{InviteState, admin_invite_state};
use crate::manager::{AdminInvite, AdminUser, Device, LoginError, Methods};
use crate::oauth::{PROVIDERS, provider_name};
use crate::state::{AuthState, AuthStatus, PREMIUM_FEATURES, Premium, premium_feature_name};

/// A server code as the card says it. Deliberately as vague as the server: it never tells whether
/// the email, the password or the code was wrong.
pub fn error_text(code: &Code) -> &'static str {
    match code {
        Code::InvalidCredentials => "Invalid email or password.",
        // An address with an account is the likely reason; the server says no more (#635).
        Code::RegistrationFailed => "Registration not possible. Already have an account? Sign in.",
        Code::Locked => "Too many failed attempts. Try again in a minute.",
        Code::RateLimited => "Too many attempts. Try again in a minute.",
        Code::Unauthorized => "Session expired. Please sign in again.",
        Code::InvalidRequest => "The server rejected the request.",
        // A refused second factor whose proof is gone (tries or time used up): back to the password.
        Code::InvalidCode => "That code did not work. Enter your password again to start over.",
        Code::UsernameTaken => "This username is already taken.",
        Code::DisposableEmail => "Temporary inboxes are not accepted. Use a permanent address.",
        Code::MxFailed => "That domain does not seem to receive mail. Check the address.",
        Code::EmailCap => "This address requested several codes today. Try again tomorrow.",
        Code::SignupCap => "A lot of people are signing up right now. Try again later today.",
        Code::MailUnavailable | Code::MailFailed => {
            "The code could not be sent right now. Try again in a few minutes."
        }
        Code::Network => "Server unreachable. Check your connection.",
        Code::ServerError => SERVER_TROUBLE,
        Code::AccountExists => "This email already has an account. Sign in the way you made it.",
        Code::AccountDisabled => "This account is disabled.",
        Code::Denied => "Sign-in cancelled.",
        Code::UnverifiedEmail => "That account has no confirmed email address.",
        Code::ProviderFailed => "The sign-in did not go through. Try again.",
        Code::Expired => "The sign-in took too long. Try again.",
        _ => "Something went wrong.",
    }
}

/// [`error_text`] for a sign-in through a provider (#654): its `invalid-code` is the browser's
/// one-time code, which ran out or was used up, not a two-factor code.
pub fn provider_error_text(code: &Code) -> &'static str {
    match code {
        Code::InvalidCode => "This sign-in ran out. Start it again.",
        _ => error_text(code),
    }
}

/// [`provider_error_text`] for a failed provider sign-in; a refusal names the providers the
/// address's account has (#653): its owner proved the address at the provider.
pub fn login_error_text(e: &LoginError) -> String {
    let names: Vec<&str> = e.providers.iter().filter_map(|p| provider_name(p)).collect();
    match names.as_slice() {
        [rest @ .., last] if e.code == Code::AccountExists => {
            let first = if rest.is_empty() { String::new() } else { rest.join(", ") + " or " };
            format!("This email signs in with {first}{last}.")
        }
        _ => provider_error_text(&e.code).to_string(),
    }
}

/// A provider's button on the sign-in card (#694), in the words every provider's branding rules
/// allow beside its logo. `None` for a provider this build does not know.
pub fn continue_with(provider: &str) -> Option<String> {
    provider_name(provider).map(|name| format!("Continue with {name}"))
}

/// A 5xx that names no cause. Not the user's connection and not what they typed.
const SERVER_TROUBLE: &str = "The server has a problem. Try again later.";

/// The Premium row of the account settings (#636).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct PremiumRow {
    pub status: &'static str,
    /// How long it runs (#695); `None` without Premium.
    pub term: Option<String>,
    /// One line under it, when there is something to do or to know.
    pub note: Option<String>,
}

/// Which Premium an account with Premium has.
fn premium_kind(p: &Premium) -> &'static str {
    if p.alpha() { "Premium (alpha)" } else { "Premium" }
}

/// How long Premium runs (#695): "No end date", or "Until 22 Oct 2027".
fn premium_term(p: &Premium, date: impl Fn(i64) -> String) -> String {
    match p.until {
        Some(t) => format!("Until {}", date(t)),
        None => "No end date".to_owned(),
    }
}

/// What the Premium row says. `date` formats a time.
pub fn premium_row(p: &Premium, date: impl Fn(i64) -> String) -> PremiumRow {
    let status = if p.active { premium_kind(p) } else { "Not Premium" };
    let term = p.active.then(|| premium_term(p, &date));
    let note = if p.confirm_to_keep {
        let line = if p.active { "to keep Premium" } else { "to get Premium back" };
        Some(format!("Confirm your address {line}."))
    } else if let Some(t) = p.read_only_until {
        Some(format!("Synced settings are read-only until {}.", date(t)))
    } else {
        p.vault_removed.then(|| "Synced settings were removed.".to_owned())
    };
    PremiumRow { status, term, note }
}

/// The ringed avatar's tooltip line (#695): which Premium, and its term.
fn premium_tip(p: &Premium, date: impl Fn(i64) -> String) -> String {
    let kind = premium_kind(p);
    match p.until {
        Some(t) => format!("{kind} until {}", date(t)),
        None => format!("{kind} · no end date"),
    }
}

/// The one-time card of an account that has Premium (#695).
pub const PREMIUM_WELCOME_TITLE: &str = "You're Premium now";

/// That card's lines: the upgrade with its term, what Premium unlocks, and for an alpha account
/// whose address is not confirmed, what keeps it.
pub fn premium_welcome(p: &Premium, date: impl Fn(i64) -> String) -> Vec<String> {
    let term = match p.until {
        Some(t) => format!("until {}", date(t)),
        None => "with no end date".to_owned(),
    };
    let unlocks: Vec<&str> = PREMIUM_FEATURES.iter().map(|f| premium_feature_name(f)).collect();
    let mut lines = vec![
        format!("Your account was upgraded to Premium, {term}."),
        format!("It unlocks {}.", unlocks.join(", ")),
    ];
    if p.confirm_to_keep {
        lines.push("Confirm your address to keep Premium.".to_owned());
    }
    lines
}

/// The account that card is due for, by its id (#695): one with Premium that is not among
/// `welcomed`, the accounts this device showed it to. Unknown Premium (offline, an older server)
/// is due nothing.
pub fn premium_welcome_due(auth: &AuthState, welcomed: &[i64]) -> Option<i64> {
    auth.premium.as_ref().filter(|p| p.active)?;
    auth.id.filter(|id| !welcomed.contains(id))
}

/// A redeemed code, as a toast.
pub fn redeemed_text(p: &Premium, date: impl Fn(i64) -> String) -> String {
    match p.until {
        Some(t) => format!("Premium until {}", date(t)),
        None => "Premium for good".to_owned(),
    }
}

/// "Redeem code…" on an account that got Premium meanwhile, as a toast: what keeps it, or what
/// it has.
pub fn premium_had_text(p: &Premium, date: impl Fn(i64) -> String) -> String {
    if p.confirm_to_keep {
        return "Confirm your address to keep Premium.".to_owned();
    }
    match p.until {
        Some(t) => format!("You have Premium until {}.", date(t)),
        None => "You have Premium for good already.".to_owned(),
    }
}

/// A refused code, as a toast.
pub fn redeem_error_text(code: &Code) -> &'static str {
    match code {
        Code::InvalidCode | Code::InvalidRequest => "That code is not valid, or it was used.",
        Code::AlreadyPremium => "You have Premium for good already.",
        Code::EmailUnconfirmed => "Confirm your address first.",
        Code::Unsupported => "This server has no Premium yet.",
        _ => totp_error_text(code),
    }
}

/// Settings Sync without Premium (#636).
pub const SYNC_NEEDS_PREMIUM: &str = "Settings Sync is part of Premium. Redeem a code to use it.";

/// The name a greeting uses: the email's local part, first letter up ("support+x@y" → "Support+x").
pub fn display_name(email: &str) -> String {
    let email = email.trim();
    let local = email.split('@').next().filter(|l| !l.is_empty()).unwrap_or(email);
    let mut chars = local.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// The welcome lines after a sign-in at `hour` (0–23, local). The time-of-day line is in twice, so
/// it comes up more often; the caller picks one that is not the last one shown.
pub fn greetings(name: &str, hour: u32) -> [String; 6] {
    let tod = match hour {
        0..=4 => "Good evening",
        5..=11 => "Good morning",
        12..=17 => "Good afternoon",
        _ => "Good evening",
    };
    [
        format!("Welcome back, {name}"),
        format!("{tod}, {name}"),
        format!("{tod}, {name}"),
        format!("Hello again, {name}"),
        format!("Good to see you, {name}"),
        format!("Ready when you are, {name}"),
    ]
}

/// One of [`greetings`] other than `last`, by `seed` (any number; the app passes the clock).
pub fn greeting(name: &str, hour: u32, seed: u64, last: &str) -> String {
    let all = greetings(name, hour);
    let fresh: Vec<&String> = all.iter().filter(|g| g.as_str() != last).collect();
    fresh[(seed % fresh.len() as u64) as usize].clone()
}

/// The sync facts the account button reads; `None` there means sync is off.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SyncShown {
    /// With the time of the last sync, when there was one (ms).
    Synced(Option<i64>),
    Locked,
    Conflict,
    Offline,
    Error,
}

/// The account button at the foot of the sidebar and of Home: avatar · name · one status line.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ButtonModel {
    /// The avatar's letter; `None` = no account, and the circle stays hollow.
    pub initial: Option<String>,
    pub name: String,
    pub sub: String,
    /// What the status line leaves unsaid, for the tooltip.
    pub hint: Option<&'static str>,
    /// The account has Premium (#695): its avatar gets the ring, and the tooltip this line.
    /// `None` without Premium, and while the app does not know (offline, an older server).
    pub premium: Option<String>,
}

impl ButtonModel {
    /// The button's tooltip: both lines whole (the name ellipsizes in a narrow column), which
    /// Premium it is with its term (#695), and what the status line leaves unsaid (offline:
    /// nothing is lost, #547).
    pub fn tip(&self) -> String {
        let lines =
            [Some(self.name.as_str()), Some(self.sub.as_str()), self.premium.as_deref(), self.hint];
        lines.into_iter().flatten().collect::<Vec<_>>().join("\n")
    }
}

/// `clock` turns a time (ms) into the user's "14:02", `date` into "22 Oct 2027".
pub fn button_model(
    auth: &AuthState,
    sync: Option<SyncShown>,
    clock: impl Fn(i64) -> String,
    date: impl Fn(i64) -> String,
) -> ButtonModel {
    // Sync is per account: signed out says nothing about it, not even a stale "Synced".
    if auth.status == AuthStatus::LoggedOut {
        return ButtonModel {
            initial: None,
            name: "No account".into(),
            sub: "Not signed in".into(),
            hint: None,
            premium: None,
        };
    }
    let username = auth.username.clone().flatten().filter(|u| !u.is_empty());
    let email = auth.email.clone().filter(|e| !e.is_empty());
    let name = username.or(email).unwrap_or_else(|| "Account".into());
    let initial = Some(name.chars().next().map_or("A".into(), |c| c.to_uppercase().collect()));
    let premium = auth.premium.as_ref().filter(|p| p.active).map(|p| premium_tip(p, date));
    // Offline is the account's state and takes the whole line: sync cannot run without the server
    // anyway.
    if auth.status == AuthStatus::Offline {
        let hint = Some(OFFLINE_HINT);
        return ButtonModel { initial, name, sub: "Offline".into(), hint, premium };
    }
    let sub = match sync {
        Some(SyncShown::Synced(Some(at))) => format!("Synced · {}", clock(at)),
        Some(SyncShown::Synced(None)) => "Synced".into(),
        Some(SyncShown::Locked) => "Sync locked".into(),
        Some(SyncShown::Conflict) => "Sync conflict".into(),
        Some(SyncShown::Offline) => "Sync offline".into(),
        Some(SyncShown::Error) => "Sync error".into(),
        None => "Sync off".into(),
    };
    ButtonModel { initial, name, sub, hint: None, premium }
}

/// The Account card's session line.
pub fn status_line(auth: &AuthState) -> &'static str {
    match auth.status {
        AuthStatus::LoggedIn => "Online: session verified",
        AuthStatus::Offline => "Offline: server not reached",
        AuthStatus::LoggedOut => "Signed out",
    }
}

/// What offline means, in the account button's tooltip: no deadline, and nothing lost.
pub const OFFLINE_HINT: &str = "The Manifold account server has not answered lately. You stay \
                                signed in and your terminals are unaffected; Settings Sync \
                                resumes when it answers again.";

/// The card's tab.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Login,
    Register,
}

/// Where the card is: the details (a sign-up needs no code since #635), the second factor of a
/// sign-in, the password that links a provider sign-in to the account its address belongs to, or
/// a forgotten password (#632): the address the code goes to, then the code with the new password.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Stage {
    Details,
    Totp,
    Link,
    Forgot,
    Reset,
}

/// The submit button's label.
pub fn submit_label(mode: Mode, stage: Stage) -> &'static str {
    match (mode, stage) {
        (_, Stage::Totp) => "Verify",
        (_, Stage::Link) => "Link account",
        (_, Stage::Forgot) => "Send code",
        (_, Stage::Reset) => "Set password",
        (Mode::Login, _) => "Sign in",
        (Mode::Register, _) => "Create account",
    }
}

/// What is wrong with a password the user chose, if anything (the server checks it again).
pub fn password_problem(password: &str) -> Option<String> {
    validate_password(password)
        .map(|_| format!("Password must be {PASSWORD_MIN}–{PASSWORD_MAX} characters."))
}

/// The local checks before a sign-in or register goes out. They only sharpen the message; the
/// server checks everything again.
pub fn precheck(mode: Mode, email: &str, password: &str, username: &str) -> Result<(), String> {
    if !is_valid_email(email.trim()) {
        return Err("Enter a valid email address.".into());
    }
    if let Some(problem) = password_problem(password) {
        return Err(problem);
    }
    if mode == Mode::Register && !is_valid_username(username.trim()) {
        return Err(format!(
            "Username: {USERNAME_MIN}–{USERNAME_MAX} characters. Letters, digits, - and _."
        ));
    }
    Ok(())
}

/// The reset step's code and new password (#632): the code ready to send, or the line the card
/// shows instead. The password's rules are sign-up's.
pub fn reset_precheck(code: &str, password: &str) -> Result<String, String> {
    let code = normalize_reset_code(code);
    if !is_valid_reset_code(&code) {
        return Err("Enter the 6-digit code from the mail.".into());
    }
    if validate_password(password).is_some() {
        return Err(format!("Password must be {PASSWORD_MIN}–{PASSWORD_MAX} characters."));
    }
    Ok(code)
}

/// What the card says once the reset code was asked for: the same for every address, as the
/// server's answer is.
pub fn reset_sent(email: &str) -> String {
    format!("If {email} has an account, a code is on its way. Check your inbox (and spam).")
}

/// A refused reset code: wrong, spent or expired, the server does not say which.
pub const RESET_CODE_FAILED: &str = "That code did not work. Check it or send a new one.";

/// The second factor as typed, ready to send, or the line the card shows instead.
pub fn totp_value(typed: &str, backup: bool) -> Result<String, &'static str> {
    let typed = typed.trim();
    if backup {
        let value = normalize_backup_code(typed);
        if is_valid_backup_code_format(&value) {
            Ok(value)
        } else {
            Err("Backup codes are 10 characters.")
        }
    } else if is_valid_totp_code(typed) {
        Ok(typed.to_owned())
    } else {
        Err("Enter the 6-digit code.")
    }
}

/// The username dialog's text: why, and what a name may hold.
pub fn username_body() -> String {
    format!(
        "Your public name on the Manifold leaderboard. {USERNAME_MIN}–{USERNAME_MAX} characters: \
         letters, digits, - and _. You can hide yourself from the leaderboard any time in Settings."
    )
}

/// The username dialog's check before it sends anything.
pub fn username_problem(typed: &str) -> Option<String> {
    (!is_valid_username(typed.trim())).then(|| {
        format!("{USERNAME_MIN}–{USERNAME_MAX} characters, only letters, digits, - and _.")
    })
}

/// What the username dialog does with a save's answer.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum UsernameSave {
    Saved,
    /// The session went with a 401: the name has no account left to belong to. The dialog goes
    /// (the start prompt has no other way out) and comes back after the next sign-in.
    Abandon,
    /// Stays up with this line and an armed button.
    Retry(&'static str),
}

pub fn username_save(r: &Result<(), Code>) -> UsernameSave {
    match r {
        Ok(()) => UsernameSave::Saved,
        Err(Code::Unauthorized) => UsernameSave::Abandon,
        Err(Code::UsernameTaken) => UsernameSave::Retry("This username is already taken."),
        Err(Code::Network) => UsernameSave::Retry("Server unreachable. Check your connection."),
        Err(Code::ServerError) => UsernameSave::Retry(SERVER_TROUBLE),
        Err(_) => UsernameSave::Retry("The server rejected the request."),
    }
}

/// The Account card's two-factor row, as data. `unsupported` latches an old server's 404 from a
/// real attempt. Unknown (`totp_enabled` `None`: offline, an older server) is said, and Set up
/// stays live: the click is what turns unknown into an answer.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct TotpRow {
    pub status: &'static str,
    /// Exactly one button shows: Turn off while two-factor is known to be on, else Set up.
    pub enable_shown: bool,
    pub enable_disabled: bool,
    pub disable_shown: bool,
    pub note: Option<&'static str>,
}

pub fn totp_row(auth: &AuthState, unsupported: bool) -> TotpRow {
    let signed_in = auth.status != AuthStatus::LoggedOut;
    let on = auth.totp_enabled;
    let known = signed_in && on.is_some() && !unsupported;
    let known_on = known && on == Some(true);
    let status = match (signed_in, unsupported, known, known_on) {
        (false, ..) => "\u{2026}",
        (_, true, ..) => "Unavailable",
        (_, _, false, _) => "Unknown",
        (.., true) => "On",
        _ => "Off",
    };
    let note = if unsupported {
        Some("Not available on this server yet.")
    } else if signed_in && on.is_none() {
        Some("The server has not reported the status yet.")
    } else {
        None
    };
    TotpRow {
        status,
        enable_shown: !known_on,
        enable_disabled: !signed_in || unsupported,
        disable_shown: known_on,
        note,
    }
}

/// A code typed to turn two-factor off: six digits, or a backup code in the form the server
/// wants. Either, as the server takes either.
pub fn any_code(typed: &str) -> Option<String> {
    let typed = typed.trim();
    if is_valid_totp_code(typed) {
        return Some(typed.to_owned());
    }
    let backup = normalize_backup_code(typed);
    is_valid_backup_code_format(&backup).then_some(backup)
}

/// The account settings say "Confirm your address" (#635): signed in, and the server said the
/// address is not confirmed. Unknown (offline, an older server) says nothing.
pub fn address_unconfirmed(state: &AuthState) -> bool {
    state.status != AuthStatus::LoggedOut && state.email_confirmed == Some(false)
}

/// What "Send again" says: `Ok(true)` = confirmed already, `Ok(false)` = a link went out.
pub fn resend_text(r: &Result<bool, Code>) -> &'static str {
    match r {
        Ok(true) => "Your address is confirmed",
        Ok(false) => "Link sent. Check your inbox (and spam)",
        Err(Code::Cooldown) => "A link went out a minute ago. Check your inbox",
        Err(Code::EmailCap) => "Several links went out today. Try again tomorrow",
        Err(Code::MailUnavailable | Code::MailFailed) => {
            "The mail could not go out. Try again later"
        }
        Err(code) => totp_error_text(code),
    }
}

/// A failed two-factor call as a toast.
pub fn totp_error_text(code: &Code) -> &'static str {
    match code {
        Code::Network => "Server unreachable. Check your connection.",
        Code::ServerError => SERVER_TROUBLE,
        Code::InvalidCode => "That code did not work.",
        Code::TotpAlreadyEnabled => "Two-factor is already on for this account.",
        Code::TotpNotEnabled => "Two-factor is not on for this account.",
        // An account made through a provider (#651): Sign-in methods sets one (#634).
        Code::PasswordRequired => "Two-factor needs a password on this account.",
        Code::EmailUnconfirmed => "Confirm your address first.",
        Code::Unsupported => "Two-factor authentication is not available on this server yet",
        _ => admin_error_text(code),
    }
}

/// The address typed to confirm a deletion (#633) is the account's: blanks around it and case aside.
pub fn same_address(typed: &str, email: &str) -> bool {
    let typed = typed.trim();
    !typed.is_empty() && typed.to_lowercase() == email.trim().to_lowercase()
}

/// A failed account deletion as a toast.
pub fn delete_error_text(code: &Code) -> &'static str {
    match code {
        Code::Forbidden => "An admin account cannot delete itself. Remove the admin rights first.",
        Code::Unsupported => "This server cannot delete accounts yet.",
        Code::ReauthRequired => "Confirm it\u{2019}s you again, then delete.",
        _ => totp_error_text(code),
    }
}

/// What a row of the account's "Sign-in methods" offers (#634).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MethodAction {
    SetPassword,
    ChangePassword,
    Add,
    Remove,
}

/// A row of "Sign-in methods" (#634).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct MethodRow {
    /// The provider's id; `None` is the password.
    pub provider: Option<&'static str>,
    pub label: &'static str,
    pub status: String,
    pub action: MethodAction,
    /// Why the action is off; `None` = it is on.
    pub blocked: Option<&'static str>,
}

/// Why the last way in has no Remove.
pub const LAST_WAY_IN: &str = "It is the only way left to sign in. Add another one first.";

/// The password, then every provider this build knows that is linked, or that the server offers
/// to add (`offered`). The last way in cannot be removed. `date` formats a time.
pub fn method_rows(m: &Methods, offered: &[&str], date: impl Fn(i64) -> String) -> Vec<MethodRow> {
    let ways = usize::from(m.password) + m.providers.len();
    let mut rows = vec![MethodRow {
        provider: None,
        label: "Password",
        status: if m.password { "Set" } else { "Not set" }.into(),
        action: if m.password { MethodAction::ChangePassword } else { MethodAction::SetPassword },
        blocked: None,
    }];
    for (id, name) in PROVIDERS {
        let (status, action) = match m.providers.iter().find(|(p, _)| p == id) {
            Some((_, at)) => (format!("Linked {}", date(*at)), MethodAction::Remove),
            None if offered.contains(&id) => ("Not linked".into(), MethodAction::Add),
            None => continue,
        };
        let blocked = (action == MethodAction::Remove && ways <= 1).then_some(LAST_WAY_IN);
        rows.push(MethodRow { provider: Some(id), label: name, status, action, blocked });
    }
    rows
}

/// A row of "Devices" (#634).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct DeviceRow {
    pub id: i64,
    pub name: String,
    pub detail: String,
    /// This device: no Sign out (that is Log out).
    pub current: bool,
}

/// This device first, then the others as the server lists them (the most recently used first).
pub fn device_rows(devices: &[Device], date: impl Fn(i64) -> String) -> Vec<DeviceRow> {
    let mut rows: Vec<DeviceRow> = devices
        .iter()
        .map(|d| DeviceRow {
            id: d.id,
            name: d.name.clone().unwrap_or_else(|| "Unknown device".into()),
            detail: if d.current {
                "This device".into()
            } else {
                format!("Last used {}", date(d.last_used_at))
            },
            current: d.current,
        })
        .collect();
    rows.sort_by_key(|r| !r.current);
    rows
}

/// A failed change of a sign-in method or a device as a toast (#634).
pub fn methods_error_text(code: &Code) -> &'static str {
    match code {
        Code::AccountExists => "That account belongs to another Manifold account.",
        Code::LastMethod => LAST_WAY_IN,
        Code::NotFound => "It was already gone.",
        Code::ReauthRequired => "Confirm it\u{2019}s you again, then try once more.",
        Code::Unsupported => "This server cannot do that yet.",
        // The browser step of Add.
        Code::InvalidCode
        | Code::Denied
        | Code::UnverifiedEmail
        | Code::Expired
        | Code::ProviderFailed => provider_error_text(code),
        _ => totp_error_text(code),
    }
}

/// A failed admin call (`adminErrorText`): the server sends codes, never prose.
pub fn admin_error_text(code: &Code) -> &'static str {
    match code {
        Code::Network => "Server unreachable. Try again in a moment.",
        Code::ServerError => SERVER_TROUBLE,
        Code::Forbidden => "This account is not an admin.",
        // The step-up refusals: the cards above the lists say what to do.
        Code::MfaRequired => "Admin actions need two-factor authentication.",
        Code::ReauthRequired => "Confirm it\u{2019}s you to continue.",
        Code::Unauthorized => "Signed out. Sign in again.",
        Code::RateLimited => "Too many requests. Wait a minute.",
        _ => "The request failed. Try again.",
    }
}

/// "just now", "5 min ago", "3 h ago", else the date (`relativeTime`).
pub fn relative_time(at: i64, now: i64, date: impl Fn(i64) -> String) -> String {
    match now - at {
        d if d < 60_000 => "just now".into(),
        d if d < 3_600_000 => format!("{} min ago", d / 60_000),
        d if d < 86_400_000 => format!("{} h ago", d / 3_600_000),
        _ => date(at),
    }
}

/// An account row's meta line: since, sessions, last seen, and the admin and DISABLED marks.
/// Never seen says so; a server without the field says nothing (`None` is both here: the server
/// before it sent nothing, and the manager reads both as absent).
pub fn admin_user_meta(u: &AdminUser, now: i64, date: impl Fn(i64) -> String) -> String {
    let mut bits = vec![
        format!("since {}", date(u.created_at)),
        format!("{} session{}", u.sessions, if u.sessions == 1 { "" } else { "s" }),
    ];
    if let Some(at) = u.last_seen_at {
        bits.push(format!("last seen {}", relative_time(at, now, &date)));
    }
    if u.is_admin {
        bits.push("admin".into());
    }
    if u.disabled {
        bits.push("DISABLED".into());
    }
    bits.join(" \u{b7} ")
}

/// An invite row's meta line.
pub fn invite_meta(i: &AdminInvite, now: i64, date: impl Fn(i64) -> String) -> String {
    match admin_invite_state(i.used_at, i.expires_at, now) {
        InviteState::Used => format!("used by {}", i.used_by_email.as_deref().unwrap_or("unknown")),
        InviteState::Open => format!("open \u{b7} created {}", date(i.created_at)),
        InviteState::Expired => format!("expired \u{b7} created {}", date(i.created_at)),
    }
}

/// The fold headings' counts: the open invites ("" for none), and the accounts with the
/// disabled ones.
pub fn admin_counts(invites: &[AdminInvite], users: &[AdminUser], now: i64) -> (String, String) {
    let open = invites
        .iter()
        .filter(|i| admin_invite_state(i.used_at, i.expires_at, now) == InviteState::Open)
        .count();
    let disabled = users.iter().filter(|u| u.disabled).count();
    let invites = if open == 0 { String::new() } else { format!("{open} open") };
    let users = match disabled {
        0 => users.len().to_string(),
        n => format!("{} \u{b7} {n} disabled", users.len()),
    };
    (invites, users)
}

/// What the admin page's step-up cards show, from the server's last answers: Confirm… after a
/// `reauth-required`, the two-factor card after an `mfa-required`. `None` when no answer came
/// (all network, or the server in trouble): the last real one stands.
pub fn step_up(results: &[Option<&Code>]) -> Option<(bool, bool)> {
    let answered = results.iter().any(|r| !r.is_some_and(Code::no_answer));
    answered.then(|| {
        let has = |c: Code| results.contains(&Some(&c));
        (has(Code::ReauthRequired), has(Code::MfaRequired))
    })
}

/// The admin page's two-factor card: an admin whose two-factor is known to be off, or whom the
/// server just refused for it. Unknown alone accuses nobody.
pub fn admin_needs_totp(auth: &AuthState, mfa_missing: bool) -> bool {
    let signed_in = auth.status != AuthStatus::LoggedOut;
    auth.is_admin && ((signed_in && auth.totp_enabled == Some(false)) || mfa_missing)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #694: every provider this build has a button for, by its own name.
    #[test]
    fn a_provider_button_says_continue_with_its_name() {
        let labels: Vec<_> = PROVIDERS.iter().map(|(id, _)| continue_with(id).unwrap()).collect();
        assert_eq!(
            labels,
            [
                "Continue with Google",
                "Continue with GitHub",
                "Continue with Discord",
                "Continue with Microsoft",
                "Continue with Apple",
            ]
        );
        assert_eq!(continue_with("evil"), None);
    }

    #[test]
    fn a_refused_provider_sign_in_names_the_providers_to_use() {
        let e = |code, providers| LoginError { code, retry: false, providers };
        let text = |providers| login_error_text(&e(Code::AccountExists, providers));
        assert_eq!(text(vec!["google"]), "This email signs in with Google.");
        assert_eq!(text(vec!["google", "discord"]), "This email signs in with Google or Discord.");
        assert_eq!(
            text(vec!["github", "discord", "apple"]),
            "This email signs in with GitHub, Discord or Apple."
        );
        // An older server names none: the old text.
        assert_eq!(text(vec![]), error_text(&Code::AccountExists));
        assert_eq!(login_error_text(&e(Code::Denied, vec!["google"])), error_text(&Code::Denied));
        // The rest as #654 words a provider sign-in: a spent browser code ran out.
        assert_eq!(
            login_error_text(&e(Code::InvalidCode, vec![])),
            "This sign-in ran out. Start it again."
        );
    }

    #[test]
    fn a_username_save_closes_retries_or_gives_way_to_a_sign_out() {
        assert_eq!(username_save(&Ok(())), UsernameSave::Saved);
        assert_eq!(username_save(&Err(Code::Unauthorized)), UsernameSave::Abandon);
        assert_eq!(
            username_save(&Err(Code::UsernameTaken)),
            UsernameSave::Retry("This username is already taken.")
        );
        assert_eq!(
            username_save(&Err(Code::Other("x".into()))),
            UsernameSave::Retry("The server rejected the request.")
        );
        assert!(username_problem("ab").is_some());
        assert_eq!(username_problem(" anna_1 "), None);
    }

    #[test]
    fn the_totp_row_has_three_states_and_one_button() {
        let mut a = AuthState { status: AuthStatus::LoggedIn, ..AuthState::logged_out() };
        let row = totp_row(&a, false);
        assert_eq!((row.status, row.enable_shown, row.disable_shown), ("Unknown", true, false));
        assert_eq!(row.note, Some("The server has not reported the status yet."));
        assert!(!row.enable_disabled);
        a.totp_enabled = Some(true);
        let row = totp_row(&a, false);
        assert_eq!(
            (row.status, row.enable_shown, row.disable_shown, row.note),
            ("On", false, true, None)
        );
        a.totp_enabled = Some(false);
        assert_eq!(totp_row(&a, false).status, "Off");
        let row = totp_row(&a, true);
        assert_eq!((row.status, row.enable_disabled), ("Unavailable", true));
        assert_eq!(row.note, Some("Not available on this server yet."));
        let row = totp_row(&AuthState::logged_out(), false);
        assert_eq!((row.status, row.enable_disabled), ("\u{2026}", true));
    }

    fn user(sessions: i64, last: Option<i64>, admin: bool, disabled: bool) -> AdminUser {
        AdminUser {
            id: 1,
            email: "a@b.de".into(),
            created_at: 5,
            disabled,
            is_admin: admin,
            sessions,
            last_seen_at: last,
        }
    }

    fn invite(used: Option<i64>, expires: Option<i64>) -> AdminInvite {
        AdminInvite {
            id: 1,
            prefix: "abcd1234".into(),
            created_at: 5,
            used_at: used,
            used_by_email: used.map(|_| "u@b.de".into()),
            expires_at: expires,
        }
    }

    #[test]
    fn admin_rows_say_what_they_know() {
        let date = |ms: i64| format!("d{ms}");
        let now = 10_000_000;
        assert_eq!(
            admin_user_meta(&user(1, Some(now - 120_000), true, true), now, date),
            "since d5 \u{b7} 1 session \u{b7} last seen 2 min ago \u{b7} admin \u{b7} DISABLED"
        );
        assert_eq!(
            admin_user_meta(&user(2, None, false, false), now, date),
            "since d5 \u{b7} 2 sessions"
        );
        assert_eq!(relative_time(now - 7_200_000, now, date), "2 h ago");
        assert_eq!(relative_time(now - 90_000_000, now, date), format!("d{}", now - 90_000_000));
        // A clock that went back is "just now".
        assert_eq!(relative_time(now + 5, now, date), "just now");
        assert_eq!(invite_meta(&invite(Some(7), None), now, date), "used by u@b.de");
        assert_eq!(invite_meta(&invite(None, Some(now)), now, date), "expired \u{b7} created d5");
        assert_eq!(invite_meta(&invite(None, None), now, date), "open \u{b7} created d5");
        let counts = admin_counts(
            &[invite(None, None), invite(Some(1), None)],
            &[user(1, None, false, true), user(1, None, false, false)],
            now,
        );
        assert_eq!(counts, ("1 open".into(), "2 \u{b7} 1 disabled".into()));
        assert_eq!(admin_counts(&[], &[], now), (String::new(), "0".into()));
    }

    #[test]
    fn step_up_follows_the_last_real_answer() {
        let (net, reauth, mfa) = (Code::Network, Code::ReauthRequired, Code::MfaRequired);
        assert_eq!(step_up(&[Some(&net), Some(&net)]), None);
        assert_eq!(step_up(&[Some(&Code::ServerError), Some(&net)]), None);
        assert_eq!(step_up(&[Some(&reauth), Some(&net)]), Some((true, false)));
        assert_eq!(step_up(&[None, Some(&mfa)]), Some((false, true)));
        assert_eq!(step_up(&[None, None]), Some((false, false)));
        let mut a =
            AuthState { status: AuthStatus::LoggedIn, is_admin: true, ..AuthState::logged_out() };
        assert!(!admin_needs_totp(&a, false));
        assert!(admin_needs_totp(&a, true));
        a.totp_enabled = Some(false);
        assert!(admin_needs_totp(&a, false));
        a.is_admin = false;
        assert!(!admin_needs_totp(&a, true));
    }

    #[test]
    fn turning_off_takes_either_kind_of_code() {
        assert_eq!(any_code(" 123456 "), Some("123456".into()));
        assert_eq!(any_code("abcde-fghjk").as_deref(), Some("ABCDEFGHJK"));
        assert_eq!(any_code("12345"), None);
    }

    fn premium(active: bool, source: Option<&str>, until: Option<i64>) -> Premium {
        Premium {
            active,
            until,
            source: source.map(Into::into),
            confirm_to_keep: false,
            read_only_until: None,
            vault_removed: false,
        }
    }

    #[test]
    fn the_premium_row_says_what_the_server_said() {
        const DAY: i64 = 86_400_000;
        let day = |ms: i64| format!("day {}", ms / DAY);
        let row = |p: &Premium| premium_row(p, day);
        let alpha = premium(true, Some("alpha"), None);
        // #695: with Premium the row always says how long it runs.
        let no_end = Some("No end date".to_owned());
        assert_eq!(
            row(&alpha),
            PremiumRow { status: "Premium (alpha)", term: no_end.clone(), note: None }
        );
        let keep = Premium { confirm_to_keep: true, ..alpha.clone() };
        assert_eq!(row(&keep).note.as_deref(), Some("Confirm your address to keep Premium."));
        let code = premium(true, Some("code"), Some(DAY * 400));
        assert_eq!(row(&code).status, "Premium");
        assert_eq!(row(&code).term.as_deref(), Some("Until day 400"));
        assert_eq!(row(&premium(true, Some("code"), None)).term, no_end);
        let ended = Premium { read_only_until: Some(DAY * 90), ..premium(false, None, Some(0)) };
        assert_eq!((row(&ended).status, row(&ended).term), ("Not Premium", None));
        assert_eq!(
            row(&ended).note.as_deref(),
            Some("Synced settings are read-only until day 90.")
        );
        let gone = Premium { vault_removed: true, ..premium(false, None, Some(0)) };
        assert_eq!(row(&gone).note.as_deref(), Some("Synced settings were removed."));
        // The alpha asks no code: it has Premium for good.
        assert!(alpha.alpha() && !code.alpha());
        assert!(alpha.unlocks("sync") && !ended.unlocks("sync"));
        assert_eq!(
            redeem_error_text(&Code::InvalidCode),
            "That code is not valid, or it was used."
        );
        assert_eq!(redeem_error_text(&Code::AlreadyPremium), "You have Premium for good already.");
        assert_eq!(redeem_error_text(&Code::EmailUnconfirmed), "Confirm your address first.");
        // #695: Premium that came meanwhile says so in a sentence, not a status word.
        let had = |p: &Premium| premium_had_text(p, day);
        assert_eq!(had(&alpha), "You have Premium for good already.");
        assert_eq!(had(&code), "You have Premium until day 400.");
        assert_eq!(had(&keep), "Confirm your address to keep Premium.");
    }

    /// #695: the ring and its tooltip line follow what the server said about Premium.
    #[test]
    fn the_button_has_the_premium_line_only_while_the_account_has_premium() {
        const DAY: i64 = 86_400_000;
        let model = |auth: &AuthState| {
            button_model(auth, None, |_| String::new(), |ms| format!("day {}", ms / DAY))
        };
        let line = |p: Option<Premium>| {
            model(&AuthState { premium: p, ..signed_in(None, Some("a@b.de")) }).premium
        };
        let alpha = premium(true, Some("alpha"), None);
        assert_eq!(line(Some(alpha.clone())).as_deref(), Some("Premium (alpha) · no end date"));
        // Hovering the ringed avatar says it, under the button's two lines.
        let ann = AuthState { premium: Some(alpha.clone()), ..signed_in(Some(Some("ann")), None) };
        assert_eq!(model(&ann).tip(), "ann\nSync off\nPremium (alpha) · no end date");
        assert_eq!(model(&signed_in(Some(Some("ann")), None)).tip(), "ann\nSync off");
        let code = premium(true, Some("code"), Some(DAY * 400));
        assert_eq!(line(Some(code)).as_deref(), Some("Premium until day 400"));
        let for_good = premium(true, Some("code"), None);
        assert_eq!(line(Some(for_good)).as_deref(), Some("Premium · no end date"));
        // None, never or no longer (the server said it ended), or not known yet: no ring.
        assert_eq!(line(Some(premium(false, None, None))), None);
        assert_eq!(line(Some(premium(false, Some("code"), Some(DAY)))), None);
        assert_eq!(line(None), None);
        // Offline keeps what the server said last; signed out has no account to ring.
        let mut offline = AuthState { premium: Some(alpha.clone()), ..signed_in(None, None) };
        offline.status = AuthStatus::Offline;
        assert!(model(&offline).premium.is_some());
        assert!(model(&offline).tip().ends_with(OFFLINE_HINT), "what offline means comes last");
        let out = AuthState { premium: Some(alpha), ..AuthState::logged_out() };
        assert_eq!(model(&out).premium, None);
    }

    /// #695: what the one-time card says.
    #[test]
    fn the_premium_card_says_the_term_what_it_unlocks_and_what_keeps_it() {
        const DAY: i64 = 86_400_000;
        let day = |ms: i64| format!("day {}", ms / DAY);
        let alpha = premium(true, Some("alpha"), None);
        assert_eq!(
            premium_welcome(&alpha, day),
            [
                "Your account was upgraded to Premium, with no end date.",
                "It unlocks Settings Sync."
            ]
        );
        let code = premium(true, Some("code"), Some(DAY * 400));
        assert_eq!(
            premium_welcome(&code, day)[0],
            "Your account was upgraded to Premium, until day 400."
        );
        // An alpha account whose address is not confirmed: confirming it keeps Premium.
        let keep = Premium { confirm_to_keep: true, ..alpha };
        assert_eq!(
            premium_welcome(&keep, day).last().map(String::as_str),
            Some("Confirm your address to keep Premium.")
        );
        assert_eq!(PREMIUM_WELCOME_TITLE, "You're Premium now");
    }

    /// #695: the card is due once per account on a device, and only with Premium.
    #[test]
    fn the_premium_card_is_due_for_an_account_with_premium_this_device_has_not_told() {
        let with = |p: Option<Premium>| AuthState {
            id: Some(7),
            premium: p,
            ..signed_in(None, Some("a@b.de"))
        };
        let has = with(Some(premium(true, Some("alpha"), None)));
        assert_eq!(premium_welcome_due(&has, &[]), Some(7));
        assert_eq!(premium_welcome_due(&has, &[3]), Some(7), "another account saw it");
        assert_eq!(premium_welcome_due(&has, &[3, 7]), None, "told already");
        assert_eq!(premium_welcome_due(&with(Some(premium(false, None, None))), &[]), None);
        assert_eq!(premium_welcome_due(&with(None), &[]), None, "not known yet");
        assert_eq!(premium_welcome_due(&AuthState::logged_out(), &[]), None);
    }

    fn signed_in(username: Option<Option<&str>>, email: Option<&str>) -> AuthState {
        AuthState {
            status: AuthStatus::LoggedIn,
            email: email.map(Into::into),
            username: username.map(|u| u.map(Into::into)),
            ..AuthState::logged_out()
        }
    }

    #[test]
    fn signed_out_button_says_nothing_about_sync() {
        let synced = Some(SyncShown::Synced(Some(1)));
        let m = button_model(&AuthState::logged_out(), synced, |_| "x".into(), |_| "x".into());
        assert_eq!(
            m,
            ButtonModel {
                initial: None,
                name: "No account".into(),
                sub: "Not signed in".into(),
                hint: None,
                premium: None,
            }
        );
    }

    #[test]
    fn button_prefers_the_username_and_takes_the_first_character() {
        let clock = |_| "14:02".to_string();
        let button_model = |auth: &AuthState, sync| button_model(auth, sync, clock, clock);
        let m = button_model(&signed_in(Some(Some("émile")), Some("a@b.de")), None);
        assert_eq!(
            (m.initial.as_deref(), m.name.as_str(), m.sub.as_str()),
            (Some("É"), "émile", "Sync off")
        );
        let m = button_model(&signed_in(Some(None), Some("a@b.de")), None);
        assert_eq!(m.name, "a@b.de");
        let m = button_model(&signed_in(None, None), Some(SyncShown::Synced(Some(5))));
        assert_eq!((m.name.as_str(), m.sub.as_str()), ("Account", "Synced · 14:02"));
        assert_eq!(m.hint, None);
        let mut offline = signed_in(None, Some("z@b.de"));
        offline.status = AuthStatus::Offline;
        let m = button_model(&offline, Some(SyncShown::Synced(None)));
        assert_eq!((m.initial.as_deref(), m.sub.as_str()), (Some("Z"), "Offline"));
        // What it means is the tooltip's: no deadline to name (#547).
        assert_eq!(m.hint, Some(OFFLINE_HINT));
    }

    #[test]
    fn every_sync_state_has_its_line() {
        let a = signed_in(None, Some("a@b.de"));
        let sub = |s| button_model(&a, Some(s), |_| String::new(), |_| String::new()).sub;
        assert_eq!(sub(SyncShown::Synced(None)), "Synced");
        assert_eq!(sub(SyncShown::Locked), "Sync locked");
        assert_eq!(sub(SyncShown::Conflict), "Sync conflict");
        assert_eq!(sub(SyncShown::Offline), "Sync offline");
        assert_eq!(sub(SyncShown::Error), "Sync error");
    }

    #[test]
    fn status_line_by_state() {
        let mut a = signed_in(None, None);
        assert_eq!(status_line(&a), "Online: session verified");
        a.status = AuthStatus::Offline;
        assert_eq!(status_line(&a), "Offline: server not reached");
        assert_eq!(status_line(&AuthState::logged_out()), "Signed out");
    }

    /// #547: a server in trouble is neither the user's connection nor a refused request.
    #[test]
    fn a_server_in_trouble_has_its_own_line_everywhere() {
        let line = "The server has a problem. Try again later.";
        assert_eq!(error_text(&Code::ServerError), line);
        assert_eq!(totp_error_text(&Code::ServerError), line);
        assert_eq!(admin_error_text(&Code::ServerError), line);
        assert_eq!(username_save(&Err(Code::ServerError)), UsernameSave::Retry(line));
    }

    #[test]
    fn display_name_is_the_local_part_capitalised() {
        assert_eq!(display_name(" support+claude@x.de "), "Support+claude");
        assert_eq!(display_name("@x.de"), "@x.de");
        assert_eq!(display_name(""), "");
    }

    #[test]
    fn greeting_never_repeats_the_last_one() {
        let all = greetings("Ann", 9);
        assert_eq!(all[1], "Good morning, Ann");
        assert_eq!(greetings("Ann", 3)[1], "Good evening, Ann");
        assert_eq!(greetings("Ann", 13)[1], "Good afternoon, Ann");
        for seed in 0..20 {
            assert_ne!(greeting("Ann", 9, seed, "Good morning, Ann"), "Good morning, Ann");
            assert_ne!(greeting("Ann", 9, seed, "Welcome back, Ann"), "Welcome back, Ann");
        }
    }

    #[test]
    fn prechecks_in_order() {
        let ok_pw = "a-long-password";
        let check = |mode, e: &str, p: &str, u: &str| precheck(mode, e, p, u).err();
        assert_eq!(
            check(Mode::Login, "nope", ok_pw, "").as_deref(),
            Some("Enter a valid email address.")
        );
        assert_eq!(
            check(Mode::Login, "a@b.de", "short", "").as_deref(),
            Some("Password must be 10–128 characters.")
        );
        assert_eq!(check(Mode::Login, " a@b.de ", ok_pw, ""), None);
        assert!(check(Mode::Register, "a@b.de", ok_pw, "x").is_some());
        assert_eq!(check(Mode::Register, "a@b.de", ok_pw, "anna_1"), None);
    }

    #[test]
    fn only_an_address_the_server_calls_unconfirmed_asks_for_the_link() {
        let mut s = AuthState { status: AuthStatus::LoggedIn, ..AuthState::logged_out() };
        assert!(!address_unconfirmed(&s), "unknown says nothing");
        s.email_confirmed = Some(false);
        assert!(address_unconfirmed(&s));
        s.email_confirmed = Some(true);
        assert!(!address_unconfirmed(&s));
        assert_eq!(resend_text(&Ok(true)), "Your address is confirmed");
        assert_eq!(totp_error_text(&Code::EmailUnconfirmed), "Confirm your address first.");
        assert_eq!(
            resend_text(&Err(Code::Cooldown)),
            "A link went out a minute ago. Check your inbox"
        );
    }

    #[test]
    fn totp_and_backup_codes() {
        assert_eq!(totp_value(" 123456 ", false), Ok("123456".into()));
        assert_eq!(totp_value("12345", false), Err("Enter the 6-digit code."));
        assert_eq!(totp_value("nope", true), Err("Backup codes are 10 characters."));
    }

    #[test]
    fn labels_by_stage() {
        assert_eq!(submit_label(Mode::Login, Stage::Details), "Sign in");
        assert_eq!(submit_label(Mode::Login, Stage::Totp), "Verify");
        assert_eq!(submit_label(Mode::Register, Stage::Details), "Create account");
        assert_eq!(submit_label(Mode::Register, Stage::Link), "Link account");
    }

    fn day(ms: i64) -> String {
        format!("day {}", ms / 86_400_000)
    }

    #[test]
    fn the_methods_say_whether_a_password_is_set_and_name_every_linked_provider() {
        let m = Methods { password: true, providers: vec![("github".into(), 86_400_000)] };
        let rows = method_rows(&m, &["google", "github"], day);
        let shown: Vec<_> = rows.iter().map(|r| (r.label, r.status.as_str(), r.action)).collect();
        assert_eq!(
            shown,
            [
                ("Password", "Set", MethodAction::ChangePassword),
                ("Google", "Not linked", MethodAction::Add),
                ("GitHub", "Linked day 1", MethodAction::Remove),
            ]
        );
        assert!(rows.iter().all(|r| r.blocked.is_none()), "two ways in: either can go");
        // A provider the server does not offer and the account does not have is not listed.
        assert!(!rows.iter().any(|r| r.label == "Microsoft"));
    }

    #[test]
    fn a_failed_add_says_what_the_browser_step_did() {
        assert_eq!(methods_error_text(&Code::InvalidCode), "This sign-in ran out. Start it again.");
        assert_eq!(methods_error_text(&Code::Denied), "Sign-in cancelled.");
        assert_eq!(methods_error_text(&Code::LastMethod), LAST_WAY_IN);
    }

    #[test]
    fn the_last_way_in_cannot_be_removed() {
        let m = Methods { password: false, providers: vec![("google".into(), 0)] };
        let rows = method_rows(&m, &["google", "github"], day);
        assert_eq!(rows[0].status, "Not set");
        assert_eq!(rows[0].action, MethodAction::SetPassword);
        let google = rows.iter().find(|r| r.provider == Some("google")).unwrap();
        assert_eq!(google.blocked, Some(LAST_WAY_IN));
        let github = rows.iter().find(|r| r.provider == Some("github")).unwrap();
        assert_eq!((github.action, github.blocked), (MethodAction::Add, None));
    }

    #[test]
    fn devices_list_this_one_first_and_name_an_unnamed_one() {
        let d = |id, name: Option<&str>, current| Device {
            id,
            name: name.map(Into::into),
            last_used_at: id * 86_400_000,
            current,
        };
        let list = [d(2, Some("Linux"), false), d(3, None, false), d(1, Some("Mac"), true)];
        let rows = device_rows(&list, day);
        let shown: Vec<_> =
            rows.iter().map(|r| (r.id, r.name.as_str(), r.detail.as_str())).collect();
        assert_eq!(
            shown,
            [
                (1, "Mac", "This device"),
                (2, "Linux", "Last used day 2"),
                (3, "Unknown device", "Last used day 3"),
            ]
        );
    }

    #[test]
    fn a_deletion_is_confirmed_only_by_the_accounts_own_address() {
        assert!(same_address("  Ann@B.de ", "ann@b.de"));
        assert!(!same_address("ann@b.de.", "ann@b.de"));
        assert!(!same_address("bob@b.de", "ann@b.de"));
        assert!(!same_address("  ", ""));
    }

    #[test]
    fn errors_stay_vague_and_unknown_codes_are_generic() {
        assert_eq!(error_text(&Code::InvalidCredentials), "Invalid email or password.");
        assert_eq!(error_text(&Code::Other("new".into())), "Something went wrong.");
        assert_eq!(error_text(&Code::MailFailed), error_text(&Code::MailUnavailable));
    }

    #[test]
    fn the_reset_step_checks_the_code_and_the_new_password() {
        assert_eq!(reset_precheck(" 123-456 ", "a-long-password"), Ok("123456".into()));
        assert_eq!(
            reset_precheck("12345", "a-long-password").unwrap_err(),
            "Enter the 6-digit code from the mail."
        );
        assert!(reset_precheck("123456", "short").unwrap_err().starts_with("Password must be"));
        assert_eq!(submit_label(Mode::Login, Stage::Forgot), "Send code");
        assert_eq!(submit_label(Mode::Login, Stage::Reset), "Set password");
        assert!(reset_sent("ann@b.de").starts_with("If ann@b.de has an account"));
    }

    /// #654: a disabled account hears it, and a provider's code that ran out is no two-factor code.
    #[test]
    fn a_provider_sign_in_says_disabled_and_ran_out_in_its_own_words() {
        let disabled = Code::from_wire("account-disabled");
        assert_eq!(error_text(&disabled), "This account is disabled.");
        assert_eq!(provider_error_text(&disabled), "This account is disabled.");
        let ran_out = provider_error_text(&Code::from_wire("invalid-code"));
        assert_eq!(ran_out, "This sign-in ran out. Start it again.");
        assert_ne!(ran_out, error_text(&Code::InvalidCode));
    }
}
