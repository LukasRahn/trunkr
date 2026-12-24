//! The update's root of trust, UI-free (Electron's `update-manifest.ts`, `notify-update.ts`,
//! `release-feed.ts` and `update-pubkey.ts` at 1d9af70f).
//!
//! The feed's own sha512 only proves the installer is the one the same host announced: whoever can
//! replace the file replaces the hash with it. So CI signs `{ version, sha512, size }` with an
//! Ed25519 key that never touches the feed host, and the app checks it against the keys built in
//! ([`keys`]) before anything installs. Everything here FAILS CLOSED: a missing or bad signature,
//! a version that is not strictly newer, bytes that differ from the signed hash or size: refused,
//! never "cannot check, install anyway". And no URL is ever taken from the feed: an artifact's
//! address is built from the signed version and a plain file name ([`feed::artifact_url_at`]).
//!
//! The token and the feed are Electron's, byte for byte, so a release signed by its
//! `scripts/sign-release.mjs` verifies here too.

pub mod feed;
pub mod keys;
pub mod mac;
pub mod manifest;
pub mod staged;
pub mod status;
pub mod updater;
