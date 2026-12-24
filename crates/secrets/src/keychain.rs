//! The keystore password on macOS, where Electron keeps it: a generic password in the login
//! keychain, service `<app> Safe Storage`, account `<app> Key` (Electron's names for Chromium's
//! `KeychainPassword`). Reading it from this app's binary shows macOS's own "allow access" prompt
//! once.

use crate::{SecretsError, Zeroizing};
use core_foundation::data::CFData;
use security_framework::base::Error;
use security_framework::item::{ItemAddOptions, ItemAddValue, ItemClass};
use security_framework::passwords::get_generic_password;

const NOT_FOUND: i32 = -25300; // errSecItemNotFound
const DUPLICATE: i32 = -25299; // errSecDuplicateItem

fn names(app: &str) -> (String, String) {
    (format!("{app} Safe Storage"), format!("{app} Key"))
}

/// The password stored for the first of `apps` that has one, `None` when none has.
pub(crate) fn read(apps: &[&str]) -> Result<Option<Zeroizing<String>>, SecretsError> {
    for app in apps {
        let (service, account) = names(app);
        match get_generic_password(&service, &account) {
            Ok(bytes) => return password(bytes).map(Some),
            Err(e) if e.code() == NOT_FOUND => {}
            Err(e) => return Err(unreadable(e)),
        }
    }
    Ok(None)
}

/// The password stored for one of `apps`, or `fresh` stored as a new one under `apps[0]`.
/// Never replaces an item that is there: one added in between wins, and is read.
pub(crate) fn read_or_create(
    apps: &[&str],
    fresh: Zeroizing<String>,
) -> Result<Zeroizing<String>, SecretsError> {
    if let Some(password) = read(apps)? {
        return Ok(password);
    }
    let (service, account) = names(apps[0]);
    let data = CFData::from_buffer(fresh.as_bytes());
    let added =
        ItemAddOptions::new(ItemAddValue::Data { class: ItemClass::generic_password(), data })
            .set_service(&service)
            .set_account_name(&account)
            .set_label(&service)
            .add();
    match added {
        Ok(()) => Ok(fresh),
        Err(e) if e.code() == DUPLICATE => read(apps)?.ok_or(SecretsError::KeyUnreadable),
        Err(e) => Err(unavailable(e)),
    }
}

fn password(bytes: Vec<u8>) -> Result<Zeroizing<String>, SecretsError> {
    let bytes = Zeroizing::new(bytes);
    match std::str::from_utf8(&bytes) {
        Ok(text) if !text.is_empty() => Ok(Zeroizing::new(text.to_owned())),
        _ => Err(SecretsError::KeyUnreadable),
    }
}

fn unavailable(e: Error) -> SecretsError {
    log::debug!("keychain: {e}");
    SecretsError::NoKeystore
}

/// A password that is there but cannot be had: access denied, or the keychain locked.
fn unreadable(e: Error) -> SecretsError {
    log::debug!("keychain item: {e}");
    SecretsError::KeyUnreadable
}
