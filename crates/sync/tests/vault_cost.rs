//! The vault at the cost that ships (#1141). The crate's unit tests derive their keys at a lower
//! scrypt cost; this file is built without `cfg(test)`, as the app is, so here the cost is the real
//! one: the vault Electron's own code wrote (`fixtures/vault-electron.json`, N = 2^17) opens only
//! at that cost.

use manifold_sync::vault::{
    VaultError, decrypt_payload, unlock_with_passphrase, unlock_with_recovery,
};
use serde_json::Value;

/// Written by Electron's own code, frozen.
fn electron() -> Value {
    serde_json::from_str(include_str!("fixtures/vault-electron.json")).unwrap()
}

#[test]
fn a_vault_electron_wrote_opens_here_with_either_secret() {
    let f = electron();
    let (envelope, plain) = (&f["envelope"], f["plaintext"].as_str().unwrap());
    let pass = f["passphrase"].as_str().unwrap();
    let recovery = f["recoveryKey"].as_str().unwrap();
    let vmk = unlock_with_passphrase(envelope, pass).unwrap();
    assert_eq!(unlock_with_recovery(envelope, recovery), Ok(vmk.clone()));
    assert_eq!(decrypt_payload(envelope, &vmk).unwrap().as_slice(), plain.as_bytes());
    assert_eq!(unlock_with_passphrase(envelope, "correct horse"), Err(VaultError::Decrypt));
}
