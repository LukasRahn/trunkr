//! The keystore password on KDE, where Electron keeps it: Chromium's `key_storage_kwallet.cc`,
//! over KWallet's D-Bus interface (`org.kde.KWallet`). The entry is the folder `Chromium Keys`,
//! the password `Chromium Safe Storage`, in the network wallet: measured with Electron 43 on
//! kwalletd5 and on kwalletd6, which hands each call to ksecretd (`scripts/kwallet-test.sh`, #1092).
//! Both names are the same for every Chromium-branded app, so on KDE Electron apps share one
//! password; the app name only goes to KWallet as `appid`.
//!
//! A lookup asks `keyDoesNotExist`, which reads the wallet file's index without opening the
//! wallet, so finding nothing never prompts and never creates a wallet. Opening the wallet may
//! show KWallet's own password prompt, as Chromium's does.

use crate::{SecretsError, Zeroizing};
use futures_lite::future::block_on;
use serde::Serialize;
use serde::de::DeserializeOwned;
use zbus::Connection;
use zbus::zvariant::DynamicType;

/// Chromium's `KeyStorageLinux::kFolderName` and `kKey` (Chromium branding: Electron's).
const FOLDER: &str = "Chromium Keys";
const KEY: &str = "Chromium Safe Storage";
const INTERFACE: &str = "org.kde.KWallet";
/// Chromium's `kInvalidKWalletHandle`.
const INVALID_HANDLE: i32 = -1;

/// Which kwalletd Chromium talks to: its `KWalletDBus` picks by the KDE version it detected.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Daemon {
    /// KDE 4, and a KDE without `KDE_SESSION_VERSION` 5 or 6.
    Kwalletd,
    Kwalletd5,
    Kwalletd6,
}

impl Daemon {
    fn service(self) -> &'static str {
        match self {
            Daemon::Kwalletd => "org.kde.kwalletd",
            Daemon::Kwalletd5 => "org.kde.kwalletd5",
            Daemon::Kwalletd6 => "org.kde.kwalletd6",
        }
    }

    fn path(self) -> &'static str {
        match self {
            Daemon::Kwalletd => "/modules/kwalletd",
            Daemon::Kwalletd5 => "/modules/kwalletd5",
            Daemon::Kwalletd6 => "/modules/kwalletd6",
        }
    }
}

/// The password stored for `app`, `None` when there is none. Opens the wallet only when the
/// entry is there.
pub(crate) fn read(daemon: Daemon, app: &str) -> Result<Option<Zeroizing<String>>, SecretsError> {
    block_on(async {
        let wallet = Wallet::connect(daemon).await?;
        if !wallet.entry_exists().await? {
            return Ok(None);
        }
        let handle = wallet.open(app).await?;
        let found = handle.password().await;
        handle.close().await;
        match found? {
            Some(password) => Ok(Some(password)),
            // The index names it, the wallet has no password there.
            None => Err(SecretsError::KeyUnreadable),
        }
    })
}

/// The password stored for `app`, or `fresh` stored as a new one when there is none. Never
/// writes over an entry that is there, even one that is not a password: Chromium would, and
/// every value sealed with the old one would be lost.
pub(crate) fn read_or_create(
    daemon: Daemon,
    app: &str,
    fresh: Zeroizing<String>,
) -> Result<Zeroizing<String>, SecretsError> {
    block_on(async {
        let wallet = Wallet::connect(daemon).await?;
        let handle = wallet.open(app).await?;
        let found = handle.password_or_create(fresh).await;
        handle.close().await;
        found
    })
}

/// The daemon of a session where KWallet is enabled, and its network wallet's name.
struct Wallet {
    bus: Connection,
    daemon: Daemon,
    name: String,
}

impl Wallet {
    /// `NoKeystore` when no kwalletd answers or KWallet is switched off, as Chromium's `Init`.
    /// D-Bus starts the daemon when it is installed but not running.
    async fn connect(daemon: Daemon) -> Result<Wallet, SecretsError> {
        let bus = Connection::session().await.map_err(unavailable)?;
        let enabled: bool = call(&bus, daemon, "isEnabled", &()).await.map_err(unavailable)?;
        if !enabled {
            log::debug!("kwallet: disabled");
            return Err(SecretsError::NoKeystore);
        }
        let name: String = call(&bus, daemon, "networkWallet", &()).await.map_err(unavailable)?;
        if name.is_empty() {
            return Err(SecretsError::NoKeystore);
        }
        Ok(Wallet { bus, daemon, name })
    }

    async fn entry_exists(&self) -> Result<bool, SecretsError> {
        let missing: bool = self
            .call("keyDoesNotExist", &(self.name.as_str(), FOLDER, KEY))
            .await
            .map_err(unavailable)?;
        Ok(!missing)
    }

    /// Opens the network wallet for `app` (window id 0, as Chromium). This is what may prompt,
    /// and what creates the wallet when there is none. A refusal is `KeyUnreadable`.
    async fn open(&self, app: &str) -> Result<Handle<'_>, SecretsError> {
        let id: i32 =
            self.call("open", &(self.name.as_str(), 0i64, app)).await.map_err(unavailable)?;
        if id == INVALID_HANDLE || id < 0 {
            log::debug!("kwallet: open refused ({id})");
            return Err(SecretsError::KeyUnreadable);
        }
        Ok(Handle { wallet: self, id, app: app.to_owned() })
    }

    async fn call<B, R>(&self, method: &str, body: &B) -> zbus::Result<R>
    where
        B: Serialize + DynamicType,
        R: DeserializeOwned + zbus::zvariant::Type,
    {
        call(&self.bus, self.daemon, method, body).await
    }
}

/// An open wallet.
struct Handle<'w> {
    wallet: &'w Wallet,
    id: i32,
    app: String,
}

impl Handle<'_> {
    /// The password, `None` when there is none (KWallet answers an empty string then).
    async fn password(&self) -> Result<Option<Zeroizing<String>>, SecretsError> {
        let text: String = self
            .wallet
            .call("readPassword", &(self.id, FOLDER, KEY, self.app.as_str()))
            .await
            .map_err(unreadable)?;
        let text = Zeroizing::new(text);
        Ok(if text.is_empty() { None } else { Some(text) })
    }

    async fn password_or_create(
        &self,
        fresh: Zeroizing<String>,
    ) -> Result<Zeroizing<String>, SecretsError> {
        if let Some(password) = self.password().await? {
            return Ok(password);
        }
        let app = self.app.as_str();
        // An empty answer is also what an entry of another type gives, or an empty password.
        let taken: bool = self
            .wallet
            .call("hasEntry", &(self.id, FOLDER, KEY, app))
            .await
            .map_err(unavailable)?;
        if taken {
            return Err(SecretsError::KeyUnreadable);
        }
        let folder: bool =
            self.wallet.call("hasFolder", &(self.id, FOLDER, app)).await.map_err(unavailable)?;
        if !folder {
            let made: bool = self
                .wallet
                .call("createFolder", &(self.id, FOLDER, app))
                .await
                .map_err(unavailable)?;
            if !made {
                return Err(SecretsError::NoKeystore);
            }
        }
        let written: i32 = self
            .wallet
            .call("writePassword", &(self.id, FOLDER, KEY, fresh.as_str(), app))
            .await
            .map_err(unavailable)?;
        if written != 0 {
            log::debug!("kwallet: writePassword failed ({written})");
            return Err(SecretsError::NoKeystore);
        }
        // KWallet writes over, so a first start of Electron's at the same moment leaves whichever
        // wrote last: read back what is there, so the values sealed now open after the next start.
        // (The two writes can only race inside this short window; neither checks again later.)
        match self.password().await? {
            Some(stored) => Ok(stored),
            None => Err(SecretsError::KeyUnreadable),
        }
    }

    /// Gives the handle back. KWallet shares one handle between the programs using a wallet, so
    /// this closes nothing another program still uses, and does not close a wallet KWallet keeps
    /// open (Chromium's destructor does the same). A failure changes nothing: the daemon drops a
    /// handle when its connection ends.
    async fn close(self) {
        let closed: zbus::Result<i32> =
            self.wallet.call("close", &(self.id, false, self.app.as_str())).await;
        if let Err(e) = closed {
            log::debug!("kwallet: close: {e}");
        }
    }
}

async fn call<B, R>(bus: &Connection, daemon: Daemon, method: &str, body: &B) -> zbus::Result<R>
where
    B: Serialize + DynamicType,
    R: DeserializeOwned + zbus::zvariant::Type,
{
    let reply = bus
        .call_method(Some(daemon.service()), daemon.path(), Some(INTERFACE), method, body)
        .await?;
    reply.body().deserialize()
}

fn unavailable(e: zbus::Error) -> SecretsError {
    log::debug!("kwallet: {e}");
    SecretsError::NoKeystore
}

fn unreadable(e: zbus::Error) -> SecretsError {
    log::debug!("kwallet entry: {e}");
    SecretsError::KeyUnreadable
}
