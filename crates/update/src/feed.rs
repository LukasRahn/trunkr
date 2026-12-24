//! Where releases live and how a feed is read (Electron's `release-feed.ts` and `notify-update.ts`):
//! GitHub Releases of the public repository below, which holds a README and release assets only.
//!
//! Two URL shapes:
//! - FEED, `releases/latest/download/<manifest>`: the release flagged "Latest", which the publish
//!   job sets only once every platform's manifest is up, so a feed never names a half-uploaded
//!   release.
//! - ARTIFACT, `releases/download/v<version>/<file>`: immutable, built from the SIGNED version and a
//!   plain file name. A URL from the feed is never used, so a feed line cannot point anywhere else.
//!
//! The feed is read with line patterns, not a YAML parser: electron-builder writes it, and a
//! pattern cannot fail on hostile input.

use std::sync::LazyLock;

use regex::Regex;

use crate::keys::UpdateKeys;
use crate::manifest::{decode_release_manifest, is_strictly_newer};

pub const RELEASES_REPO: &str = "manifold-releases";
pub const RELEASES_URL: &str = "https://github.com/LukasRahn/manifold-releases/releases/";
/// The manifest each platform's client reads. Windows and macOS update themselves; the three
/// stay named here because a release must publish each of them (`ci/installer/release.test.mjs`
/// reads these lines).
pub const WINDOWS_FEED_URL: &str =
    "https://github.com/LukasRahn/manifold-releases/releases/latest/download/latest.yml";
pub const MAC_FEED_URL: &str =
    "https://github.com/LukasRahn/manifold-releases/releases/latest/download/latest-mac.yml";
/// x64 only: on another architecture the file is `latest-linux-<arch>.yml`.
pub const LINUX_FEED_URL: &str =
    "https://github.com/LukasRahn/manifold-releases/releases/latest/download/latest-linux.yml";

/// The immutable address of one release asset under a releases address ([`RELEASES_URL`], or a
/// debug build's test feed), or `None` when `version` is not a plain `X.Y.Z`: it becomes a path
/// segment, so anything else is refused rather than escaped. `file_name` comes from
/// [`installer_name`], whose name has no `/`, `\` or `:`.
pub fn artifact_url_at(releases_url: &str, version: &str, file_name: &str) -> Option<String> {
    static PLAIN_VERSION: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[0-9]+\.[0-9]+\.[0-9]+$").expect("valid pattern"));
    PLAIN_VERSION
        .is_match(version)
        .then(|| format!("{releases_url}download/v{version}/{file_name}"))
}

/// The Windows feed under a releases address: [`WINDOWS_FEED_URL`] for [`RELEASES_URL`].
pub fn windows_feed_url(releases_url: &str) -> String {
    format!("{releases_url}latest/download/latest.yml")
}

/// The macOS feed under a releases address: [`MAC_FEED_URL`] for [`RELEASES_URL`].
pub fn mac_feed_url(releases_url: &str) -> String {
    format!("{releases_url}latest/download/latest-mac.yml")
}

/// What a platform's feed offers: the Windows installer or the macOS dmg. A feed's `path:` must
/// name that kind of file, or nothing is offered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Artifact {
    WindowsInstaller,
    MacDmg,
}

// Electron's patterns, each under JavaScript's `m` flag. `\s` there is Unicode whitespace, as in
// `regex`; a plain file NAME keeps `%` because electron-builder percent-encodes a space.
static SIGNATURE_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^releaseSignature:\s*([A-Za-z0-9._-]+)\s*$").expect("valid pattern")
});
static WINDOWS_PATH_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^path:\s*([A-Za-z0-9._%+-]+\.exe)\s*$").expect("valid pattern")
});
// Electron's `findMacArtifact`: the dmg, never a zip.
static MAC_PATH_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^path:\s*([A-Za-z0-9._%+-]+\.dmg)\s*$").expect("valid pattern")
});

fn first(re: &Regex, text: &str) -> Option<String> {
    Some(re.captures(text)?.get(1)?.as_str().to_owned())
}

/// The token on the feed's `releaseSignature:` line.
pub fn release_signature(feed: &str) -> Option<String> {
    first(&SIGNATURE_LINE, feed)
}

/// The installer's name: the feed's top-level `path:`, the file the signature was made over. `None`
/// is a refusal, never a fallback to another file of the same feed.
pub fn installer_name(feed: &str) -> Option<String> {
    first(&WINDOWS_PATH_LINE, feed)
}

/// The artifact's name for `kind`, as [`installer_name`] reads the Windows one.
pub fn artifact_name(kind: Artifact, feed: &str) -> Option<String> {
    match kind {
        Artifact::WindowsInstaller => installer_name(feed),
        Artifact::MacDmg => first(&MAC_PATH_LINE, feed),
    }
}

/// Why a feed offers nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoOffer {
    MissingSignature,
    BadSignature,
    NotNewer,
    NoArtifact,
}

/// What a feed offers: the SIGNED version, the artifact's name and its address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offer {
    pub version: String,
    pub file_name: String,
    pub download_url: String,
    /// The signed SHA-512 and size of THIS file.
    pub signed_bytes: SignedBytes,
}

/// An artifact's size and base64 SHA-512 as the signature attests them, for [`crate::staged`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedBytes {
    pub sha512: String,
    pub size: u64,
}

/// The one place a feed's signature is judged (`verifiedOffer`), for the artifact `kind`. Fails
/// closed: an unsigned or badly signed feed offers nothing. The version comes from the signed
/// manifest, never from the feed's own `version:` line, and must be strictly newer than
/// `current_version`. The artifact's address is under `releases_url` ([`artifact_url_at`]).
pub fn verified_artifact_at(
    kind: Artifact,
    releases_url: &str,
    feed: &str,
    current_version: &str,
    keys: &UpdateKeys,
) -> Result<Offer, NoOffer> {
    let token = release_signature(feed).ok_or(NoOffer::MissingSignature)?;
    let manifest = decode_release_manifest(&token, keys).ok_or(NoOffer::BadSignature)?;
    if !is_strictly_newer(&manifest.version, current_version) {
        return Err(NoOffer::NotNewer);
    }
    let file_name = artifact_name(kind, feed).ok_or(NoOffer::NoArtifact)?;
    // A signed version that is no plain X.Y.Z gives no address: nothing to offer.
    let download_url =
        artifact_url_at(releases_url, &manifest.version, &file_name).ok_or(NoOffer::NoArtifact)?;
    let signed_bytes = SignedBytes { sha512: manifest.sha512, size: manifest.size };
    Ok(Offer { version: manifest.version, file_name, download_url, signed_bytes })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::testing::Signer;

    use crate::manifest::ReleaseManifest;

    fn manifest(version: &str) -> ReleaseManifest {
        ReleaseManifest { version: version.into(), sha512: "aGFzaA==".into(), size: 7 }
    }

    /// What `feed` offers the Windows app.
    fn verified_offer_at(
        releases_url: &str,
        feed: &str,
        current_version: &str,
        keys: &UpdateKeys,
    ) -> Result<Offer, NoOffer> {
        verified_artifact_at(Artifact::WindowsInstaller, releases_url, feed, current_version, keys)
    }

    /// A Windows feed as electron-builder writes it, signed as `sign-release.mjs` appends it.
    fn windows_feed(token: &str) -> String {
        [
            "version: 0.47.0",
            "files:",
            "  - url: Manifold-0.47.0-setup.exe",
            "    sha512: aGFzaA==",
            "    size: 7",
            "path: Manifold-0.47.0-setup.exe",
            "sha512: aGFzaA==",
            "releaseDate: '2026-07-22T00:00:00.000Z'",
            &format!("releaseSignature: {token}"),
            "",
        ]
        .join("\n")
    }

    #[test]
    fn the_artifact_url_takes_only_a_plain_version() {
        assert_eq!(
            artifact_url_at(RELEASES_URL, "0.47.0", "Manifold-0.47.0-setup.exe").as_deref(),
            Some(
                "https://github.com/LukasRahn/manifold-releases/releases/download/v0.47.0/Manifold-0.47.0-setup.exe"
            )
        );
        for bad in ["0.47", "v0.47.0", "0.47.0-beta", "0.47.0/../x", " 0.47.0", "0.47.0\n"] {
            assert_eq!(artifact_url_at(RELEASES_URL, bad, "x.exe"), None, "{bad:?}");
        }
    }

    #[test]
    fn the_windows_feed_url_is_the_constant_under_the_releases_address() {
        assert_eq!(windows_feed_url(RELEASES_URL), WINDOWS_FEED_URL);
        assert_eq!(
            artifact_url_at("http://127.0.0.1:9/r/", "1.2.3", "M.exe").as_deref(),
            Some("http://127.0.0.1:9/r/download/v1.2.3/M.exe")
        );
    }

    #[test]
    fn the_feed_urls_name_one_repository() {
        assert_eq!(RELEASES_URL, format!("https://github.com/LukasRahn/{RELEASES_REPO}/releases/"));
        for (url, file) in [
            (WINDOWS_FEED_URL, "latest.yml"),
            (MAC_FEED_URL, "latest-mac.yml"),
            (LINUX_FEED_URL, "latest-linux.yml"),
        ] {
            assert_eq!(url, format!("{RELEASES_URL}latest/download/{file}"));
        }
    }

    #[test]
    fn a_signed_newer_feed_offers_its_installer_at_the_versioned_address() {
        let signer = Signer::new(1);
        let feed = windows_feed(&signer.token(&manifest("0.47.0")));
        let offer = verified_offer_at(RELEASES_URL, &feed, "0.46.0", &signer.keys());
        assert_eq!(
            offer,
            Ok(Offer {
                version: "0.47.0".into(),
                file_name: "Manifold-0.47.0-setup.exe".into(),
                download_url: "https://github.com/LukasRahn/manifold-releases/releases/download/v0.47.0/Manifold-0.47.0-setup.exe".into(),
                signed_bytes: SignedBytes { sha512: "aGFzaA==".into(), size: 7 },
            })
        );
        // CRLF line ends read the same.
        let crlf = feed.replace('\n', "\r\n");
        assert!(verified_offer_at(RELEASES_URL, &crlf, "0.46.0", &signer.keys()).is_ok());
    }

    #[test]
    fn a_feed_without_a_valid_signature_offers_nothing() {
        let signer = Signer::new(1);
        let unsigned = windows_feed("x").replace("releaseSignature: x\n", "");
        let keys = signer.keys();
        assert_eq!(
            verified_offer_at(RELEASES_URL, &unsigned, "0.46.0", &keys),
            Err(NoOffer::MissingSignature)
        );
        let other = windows_feed(&Signer::new(2).token(&manifest("0.47.0")));
        assert_eq!(
            verified_offer_at(RELEASES_URL, &other, "0.46.0", &keys),
            Err(NoOffer::BadSignature)
        );
        let same = windows_feed(&signer.token(&manifest("0.46.0")));
        assert_eq!(verified_offer_at(RELEASES_URL, &same, "0.46.0", &keys), Err(NoOffer::NotNewer));
    }

    #[test]
    fn the_version_offered_is_the_signed_one_not_the_feeds() {
        let signer = Signer::new(1);
        // The feed claims 9.9.9; the signature says 0.46.0, which is not newer.
        let feed = windows_feed(&signer.token(&manifest("0.46.0")))
            .replace("version: 0.47.0", "version: 9.9.9");
        assert_eq!(
            verified_offer_at(RELEASES_URL, &feed, "0.46.0", &signer.keys()),
            Err(NoOffer::NotNewer)
        );
    }

    #[test]
    fn a_path_that_is_no_plain_file_name_is_no_artifact() {
        let signer = Signer::new(1);
        let token = signer.token(&manifest("0.47.0"));
        for path in [
            "https://evil.example/x.exe",
            "../x.exe",
            "dir/x.exe",
            "C:x.exe",
            "x.msi",
            "x.exe trailing",
        ] {
            let feed = windows_feed(&token)
                .replace("path: Manifold-0.47.0-setup.exe", &format!("path: {path}"));
            assert_eq!(
                verified_offer_at(RELEASES_URL, &feed, "0.46.0", &signer.keys()),
                Err(NoOffer::NoArtifact),
                "{path}"
            );
        }
    }

    #[test]
    fn the_mac_feed_offers_only_its_dmg() {
        let mac = "version: 0.47.0\npath: Manifold-0.47.0-universal.dmg\nsha512: x\n";
        assert_eq!(
            artifact_name(Artifact::MacDmg, mac).as_deref(),
            Some("Manifold-0.47.0-universal.dmg")
        );
        assert_eq!(artifact_name(Artifact::WindowsInstaller, mac), None);
        // No architecture in the rule: the arm64-only dmg of earlier releases reads the same.
        let arm64 = "path: Manifold-0.47.0-arm64.dmg\n";
        assert_eq!(
            artifact_name(Artifact::MacDmg, arm64).as_deref(),
            Some("Manifold-0.47.0-arm64.dmg")
        );
        // A zip in `path:` would put another file under the signature than the one offered.
        for other in ["path: Manifold-0.47.0-arm64-mac.zip\n", "path: Manifold-0.47.0-setup.exe\n"]
        {
            assert_eq!(artifact_name(Artifact::MacDmg, other), None, "{other:?}");
        }
        assert_eq!(mac_feed_url(RELEASES_URL), MAC_FEED_URL);
    }

    #[test]
    fn a_signed_newer_mac_feed_offers_its_dmg_at_the_versioned_address() {
        let signer = Signer::new(1);
        let token = signer.token(&manifest("0.47.0"));
        let feed = format!(
            "version: 0.47.0\npath: Manifold-0.47.0-universal.dmg\nsha512: aGFzaA==\nreleaseSignature: {token}\n"
        );
        let keys = signer.keys();
        let offer = verified_artifact_at(Artifact::MacDmg, RELEASES_URL, &feed, "0.46.0", &keys)
            .expect("offered");
        assert_eq!(offer.file_name, "Manifold-0.47.0-universal.dmg");
        assert_eq!(
            offer.download_url,
            format!("{RELEASES_URL}download/v0.47.0/Manifold-0.47.0-universal.dmg")
        );
        // The Windows reader finds no installer in it.
        assert_eq!(
            verified_offer_at(RELEASES_URL, &feed, "0.46.0", &keys),
            Err(NoOffer::NoArtifact)
        );
    }

    #[test]
    fn only_an_installer_path_is_an_installer() {
        let mac = "version: 0.47.0\npath: Manifold-0.47.0-universal.dmg\nsha512: x\n";
        assert_eq!(installer_name(mac), None);
        // A space electron-builder encoded stays part of the name.
        let spaced = "path: Manifold%20Setup%200.47.0.exe\n";
        assert_eq!(installer_name(spaced).as_deref(), Some("Manifold%20Setup%200.47.0.exe"));
    }

    #[test]
    fn the_signature_line_is_read_as_electron_reads_it() {
        assert_eq!(release_signature("releaseSignature: ab.cd\n").as_deref(), Some("ab.cd"));
        assert_eq!(
            release_signature("releaseSignature:ab_c-d.e  \r\n").as_deref(),
            Some("ab_c-d.e")
        );
        // Not at a line start, or with a character outside the token's set: no signature.
        assert_eq!(release_signature("  releaseSignature: ab.cd"), None);
        assert_eq!(release_signature("releaseSignature: ab.cd+"), None);
    }
}
