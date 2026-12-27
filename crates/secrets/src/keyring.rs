//! The keystore password on Linux. On KDE that is KWallet ([`crate::kwallet`]); everywhere else
//! Chromium's libsecret item (`key_storage_libsecret.cc`) in the Secret Service (GNOME Keyring, or
//! anything else speaking `org.freedesktop.secrets`), found by its `application` attribute in any
//! collection, as libsecret's lookup does, and created in the default collection with Chromium's
//! schema and the app's own label. Which one is Chromium's choice for the desktop ([`store`]).

use crate::kwallet::{self, Daemon};
use crate::{SecretsError, Zeroizing};
use futures_lite::future::block_on;
use oo7::dbus::{Collection, Error, Item, Service};
use trunkr_core::names;

const SCHEMA: &str = "chrome_libsecret_os_crypt_password_v2";

/// The password stored for `app`, `None` when there is none. Unlocks its collection (opens the
/// wallet) if needed, which may show the keystore's own prompt.
pub(crate) fn read(app: &str) -> Result<Option<Zeroizing<String>>, SecretsError> {
    match current()? {
        Store::SecretService => read_secret_service(app),
        Store::KWallet(daemon) => kwallet::read(daemon, app),
    }
}

/// The password an older install stored for `app`, `None` when there is none. In KWallet the entry
/// is the same for every app ([`kwallet`]), so there [`read`] has found it already.
pub(crate) fn read_old(app: &str) -> Result<Option<Zeroizing<String>>, SecretsError> {
    match current()? {
        Store::SecretService => read_secret_service(app),
        Store::KWallet(_) => Ok(None),
    }
}

/// Unlocks the collection a new password goes in, which may prompt. Some keystores show no item of
/// a locked one. KWallet tells what it has without being opened.
pub(crate) fn unlock_default() -> Result<(), SecretsError> {
    match current()? {
        Store::SecretService => {
            let service = connect()?;
            block_on(async {
                unlock(&service.default_collection().await.map_err(unavailable)?).await
            })
        }
        Store::KWallet(_) => Ok(()),
    }
}

/// The password stored for `app`, or `fresh` stored as a new one when there is none, as the
/// keystore reads it back. Never replaces one that is there.
pub(crate) fn read_or_create(
    app: &str,
    fresh: Zeroizing<String>,
) -> Result<Zeroizing<String>, SecretsError> {
    match current()? {
        Store::SecretService => read_or_create_secret_service(app, fresh),
        Store::KWallet(daemon) => kwallet::read_or_create(daemon, app, fresh),
    }
}

fn current() -> Result<Store, SecretsError> {
    store(&|name| std::env::var(name).ok()).ok_or(SecretsError::NoKeystore)
}

fn read_secret_service(app: &str) -> Result<Option<Zeroizing<String>>, SecretsError> {
    let service = connect()?;
    block_on(async {
        match find(&service, app).await? {
            Some(item) => secret_of(&item).await.map(Some),
            None => Ok(None),
        }
    })
}

fn read_or_create_secret_service(
    app: &str,
    fresh: Zeroizing<String>,
) -> Result<Zeroizing<String>, SecretsError> {
    let service = connect()?;
    block_on(async {
        let collection = service.default_collection().await.map_err(unavailable)?;
        unlock(&collection).await?;
        if let Some(item) = find(&service, app).await? {
            return secret_of(&item).await;
        }
        let attributes = [("xdg:schema", SCHEMA), ("application", app)];
        let mine = collection
            .create_item(names::KEYRING_LABEL, &attributes, fresh.as_str(), false, None)
            .await
            .map_err(unavailable)?;
        // Another first start may have created one at the same moment. Every later lookup takes the
        // first item found, so that one is the password: take it and drop ours, or values sealed
        // now would not open after the next start.
        let first = find(&service, app).await?.ok_or(SecretsError::KeyUnreadable)?;
        let stored = secret_of(&first).await?;
        if first.path().as_str() != mine.path().as_str() {
            let _ = mine.delete(None).await;
        }
        Ok(stored)
    })
}

fn connect() -> Result<Service, SecretsError> {
    block_on(Service::new()).map_err(unavailable)
}

/// The first item for `app` in any collection. A collection that cannot be searched makes the
/// whole answer unknown (no keystore), never "none": `read_or_create` would then store a second
/// password beside the one that collection may hold.
async fn find(service: &Service, app: &str) -> Result<Option<Item>, SecretsError> {
    for collection in service.collections().await.map_err(unavailable)? {
        let items = collection.search_items(&[("application", app)]).await.map_err(unavailable)?;
        if let Some(item) = items.into_iter().next() {
            return Ok(Some(item));
        }
    }
    Ok(None)
}

async fn secret_of(item: &Item) -> Result<Zeroizing<String>, SecretsError> {
    if item.is_locked().await.map_err(unreadable)? {
        item.unlock(None).await.map_err(unreadable)?;
    }
    let secret = item.secret().await.map_err(unreadable)?;
    let text = std::str::from_utf8(secret.as_bytes()).map_err(|_| SecretsError::KeyUnreadable)?;
    if text.is_empty() {
        return Err(SecretsError::KeyUnreadable);
    }
    Ok(Zeroizing::new(text.to_owned()))
}

async fn unlock(collection: &Collection) -> Result<(), SecretsError> {
    if collection.is_locked().await.map_err(unavailable)? {
        collection.unlock(None).await.map_err(unavailable)?;
    }
    Ok(())
}

fn unavailable(e: Error) -> SecretsError {
    log::debug!("secret service: {e}");
    said(e, SecretsError::NoKeystore)
}

fn unreadable(e: Error) -> SecretsError {
    log::debug!("secret service item: {e}");
    said(e, SecretsError::KeyUnreadable)
}

/// The user closed the keystore's own question, or `other`.
fn said(e: Error, other: SecretsError) -> SecretsError {
    match e {
        Error::Dismissed => SecretsError::Refused,
        _ => other,
    }
}

/// Where the password is kept on this desktop.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Store {
    SecretService,
    KWallet(Daemon),
}

/// Chromium's choice (`SelectBackend` over `GetDesktopEnvironment`): KWallet on KDE 4, 5 and 6,
/// nothing on KDE 3 (`None`). Every other desktop gets the Secret Service: Chromium's own list, and
/// also where Chromium has none (sway, no desktop), where a Secret Service that answers is still
/// used.
///
/// `XDG_CURRENT_DESKTOP` first (a `:` list, the first desktop it knows decides; KDE's version is
/// `KDE_SESSION_VERSION`), then `DESKTOP_SESSION`, then the old variables.
pub(crate) fn store(var: &dyn Fn(&str) -> Option<String>) -> Option<Store> {
    const OTHERS: [&str; 9] =
        ["Unity", "Deepin", "GNOME", "X-Cinnamon", "Pantheon", "XFCE", "UKUI", "LXQt", "COSMIC"];
    let kde4 = Some(Store::KWallet(Daemon::Kwalletd));
    // KDE 3 did not speak D-Bus, so Chromium has no KWallet there.
    let kde3 = None;
    let has_version = var("KDE_SESSION_VERSION").is_some();
    if let Some(current) = var("XDG_CURRENT_DESKTOP") {
        for desktop in current.split(':').map(str::trim) {
            if desktop == "KDE" {
                return match var("KDE_SESSION_VERSION").as_deref() {
                    Some("5") => Some(Store::KWallet(Daemon::Kwalletd5)),
                    Some("6") => Some(Store::KWallet(Daemon::Kwalletd6)),
                    _ => kde4,
                };
            }
            if OTHERS.contains(&desktop) {
                return Some(Store::SecretService);
            }
        }
    }
    if let Some(session) = var("DESKTOP_SESSION") {
        match session.as_str() {
            "kde4" | "kde-plasma" => return kde4,
            "kde" => return if has_version { kde4 } else { kde3 },
            "deepin" | "gnome" | "mate" | "xubuntu" | "ukui" => return Some(Store::SecretService),
            s if s.contains("xfce") => return Some(Store::SecretService),
            _ => {}
        }
    }
    if var("GNOME_DESKTOP_SESSION_ID").is_none() && var("KDE_FULL_SESSION").is_some() {
        return if has_version { kde4 } else { kde3 };
    }
    Some(Store::SecretService)
}

#[cfg(test)]
mod tests {
    use super::{Daemon, Error, SecretsError, Store, store, unavailable, unreadable};

    #[test]
    fn a_closed_question_is_a_refusal_and_nothing_else_is() {
        for refused in [unavailable(Error::Dismissed), unreadable(Error::Dismissed)] {
            assert!(matches!(refused, SecretsError::Refused), "{refused:?}");
        }
        assert!(matches!(unavailable(Error::Deleted), SecretsError::NoKeystore));
        assert!(matches!(unreadable(Error::Deleted), SecretsError::KeyUnreadable));
    }

    fn on(vars: &[(&str, &str)]) -> Option<Store> {
        store(&|name| vars.iter().find(|(k, _)| *k == name).map(|(_, v)| (*v).to_owned()))
    }

    #[test]
    fn kwallet_only_on_kde() {
        let wallet = |daemon| Some(Store::KWallet(daemon));
        let kde = [
            (
                &[("XDG_CURRENT_DESKTOP", "KDE"), ("KDE_SESSION_VERSION", "5")][..],
                Daemon::Kwalletd5,
            ),
            (&[("XDG_CURRENT_DESKTOP", "KDE"), ("KDE_SESSION_VERSION", "6")], Daemon::Kwalletd6),
            (
                &[("XDG_CURRENT_DESKTOP", "ubuntu:KDE"), ("KDE_SESSION_VERSION", "6")],
                Daemon::Kwalletd6,
            ),
            (
                &[("XDG_CURRENT_DESKTOP", "KDE:GNOME"), ("KDE_SESSION_VERSION", "5")],
                Daemon::Kwalletd5,
            ),
            // Chromium's KDE 4: no version, or one it does not know.
            (&[("XDG_CURRENT_DESKTOP", "KDE")], Daemon::Kwalletd),
            (&[("XDG_CURRENT_DESKTOP", "KDE"), ("KDE_SESSION_VERSION", "7")], Daemon::Kwalletd),
            (&[("DESKTOP_SESSION", "kde-plasma"), ("KDE_SESSION_VERSION", "6")], Daemon::Kwalletd),
            (&[("DESKTOP_SESSION", "kde4")], Daemon::Kwalletd),
            (&[("DESKTOP_SESSION", "kde"), ("KDE_SESSION_VERSION", "4")], Daemon::Kwalletd),
            (&[("KDE_FULL_SESSION", "true"), ("KDE_SESSION_VERSION", "4")], Daemon::Kwalletd),
        ];
        for (vars, daemon) in kde {
            assert_eq!(on(vars), wallet(daemon), "{vars:?}");
        }
        // KDE 3: no keystore.
        assert_eq!(on(&[("DESKTOP_SESSION", "kde")]), None);
        assert_eq!(on(&[("KDE_FULL_SESSION", "true")]), None);
        // GNOME and XFCE take libsecret; on sway and without a desktop a Secret Service that
        // answers is used.
        for vars in [
            &[("XDG_CURRENT_DESKTOP", "GNOME")][..],
            &[("XDG_CURRENT_DESKTOP", "ubuntu:GNOME")],
            &[("XDG_CURRENT_DESKTOP", "GNOME:KDE")],
            &[("XDG_CURRENT_DESKTOP", "XFCE")],
            &[("XDG_CURRENT_DESKTOP", "sway")],
            &[("XDG_CURRENT_DESKTOP", "X-Cinnamon"), ("DESKTOP_SESSION", "kde")],
            &[("DESKTOP_SESSION", "xfce4"), ("KDE_FULL_SESSION", "true")],
            &[("GNOME_DESKTOP_SESSION_ID", "x"), ("KDE_FULL_SESSION", "true")],
            &[("KDE_SESSION_VERSION", "6")],
            &[],
        ] {
            assert_eq!(on(vars), Some(Store::SecretService), "{vars:?}");
        }
    }
}
