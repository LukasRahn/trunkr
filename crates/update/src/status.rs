//! What the updater is doing, as the app shows it (Electron's `src/shared/update-status.ts` at
//! 1d9af70f): one status, folded from the engine's events, for Windows and macOS alike. Linux has
//! no update channel yet (#35).

/// Where an update stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// No check has finished yet; also for good where nothing ever checks ([`Unavailable`]).
    Idle,
    Checking,
    /// A newer version exists; its download is about to start.
    Available,
    Downloading,
    /// Staged and checked, installed on the next quit or on the user's word.
    Downloaded,
    UpToDate,
    /// A check or download failed: logged and shown quietly, never a prompt.
    Error,
}

/// Why nothing ever checks. Travels with the status, so no view guesses it (Electron's #559).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unavailable {
    /// Not an installed app: there is nothing to replace.
    DevBuild,
    /// Installed, but this platform has no update channel yet.
    Platform,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateStatus {
    pub phase: Phase,
    pub current_version: String,
    /// The version offered (available, downloading, downloaded).
    pub new_version: Option<String>,
    /// 0 to 100 while downloading.
    pub percent: Option<u8>,
    /// What failed, in the words of [`crate::updater::Failure::label`]: never an error text, which
    /// could carry a local path.
    pub error: Option<&'static str>,
    /// Only on [`Phase::Idle`].
    pub unavailable: Option<Unavailable>,
}

/// What happened, as the engine reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateEvent {
    Checking,
    Available(String),
    NotAvailable,
    /// Percent of the download so far.
    Progress(u8),
    Downloaded(String),
    Error(&'static str),
}

impl UpdateStatus {
    pub fn idle(current_version: &str, unavailable: Option<Unavailable>) -> UpdateStatus {
        UpdateStatus {
            phase: Phase::Idle,
            current_version: current_version.to_owned(),
            new_version: None,
            percent: None,
            error: None,
            unavailable,
        }
    }

    /// The status after `ev`. A downloaded update stays visible: a background re-check, a
    /// re-announcement of the same version or a passing network error never hides it (Electron's
    /// #188); only a newer version moves on from it.
    pub fn reduce(&self, ev: UpdateEvent) -> UpdateStatus {
        if self.phase == Phase::Downloaded {
            let keep = match &ev {
                UpdateEvent::Available(v) => self.new_version.as_ref() == Some(v),
                UpdateEvent::Checking | UpdateEvent::NotAvailable | UpdateEvent::Error(_) => true,
                UpdateEvent::Progress(_) | UpdateEvent::Downloaded(_) => false,
            };
            if keep {
                return self.clone();
            }
        }
        let base = UpdateStatus::idle(&self.current_version, None);
        match ev {
            UpdateEvent::Checking => UpdateStatus { phase: Phase::Checking, ..base },
            UpdateEvent::Available(v) => {
                UpdateStatus { phase: Phase::Available, new_version: Some(v), ..base }
            }
            UpdateEvent::NotAvailable => UpdateStatus { phase: Phase::UpToDate, ..base },
            UpdateEvent::Progress(p) => UpdateStatus {
                phase: Phase::Downloading,
                new_version: self.new_version.clone(),
                percent: Some(p.min(100)),
                ..base
            },
            UpdateEvent::Downloaded(v) => UpdateStatus {
                phase: Phase::Downloaded,
                new_version: Some(v),
                percent: Some(100),
                ..base
            },
            UpdateEvent::Error(e) => UpdateStatus {
                phase: Phase::Error,
                new_version: self.new_version.clone(),
                error: Some(e),
                ..base
            },
        }
    }

    /// The Settings line for a build that never checks.
    pub fn unavailable_label(&self) -> &'static str {
        match self.unavailable {
            Some(Unavailable::Platform) => "Automatic updates are not available for this install",
            _ => "Updates unavailable (dev build)",
        }
    }

    /// The Settings line (Electron's `updateStatusLabel`): the download is silent, so the phase
    /// the user acts on is the staged one.
    pub fn line(&self) -> String {
        let v = self.new_version.as_deref().unwrap_or_default();
        match self.phase {
            Phase::Idle if self.unavailable.is_some() => self.unavailable_label().into(),
            Phase::Checking => "Checking\u{2026}".into(),
            Phase::Available => format!("Downloading {v}\u{2026}"),
            Phase::Downloading => format!("Downloading {v} ({}%)", self.percent.unwrap_or(0)),
            Phase::Downloaded if v.is_empty() => "Update ready, restart to install".into(),
            Phase::Downloaded => format!("Update {v} ready, restart to install"),
            Phase::Error => "Last check failed, will retry".into(),
            Phase::Idle | Phase::UpToDate => "Up to date".into(),
        }
    }

    /// The title-bar pill's tooltip, while there is something to click.
    pub fn pill_title(&self) -> Option<String> {
        (self.phase == Phase::Downloaded).then(|| match &self.new_version {
            Some(v) => format!("Update {v} ready, click to restart & install"),
            None => "Update ready, click to restart & install".into(),
        })
    }

    /// The title of the card under the pill (#685, Electron's `updateNoticeFor`), while there is
    /// something to install: checking and downloading stay silent.
    pub fn notice_title(&self) -> Option<String> {
        (self.phase == Phase::Downloaded).then(|| match &self.new_version {
            Some(v) => format!("Update {v} is ready"),
            None => "An update is ready".into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn downloaded() -> UpdateStatus {
        UpdateStatus::idle("0.57.0", None).reduce(UpdateEvent::Downloaded("0.58.0".into()))
    }

    #[test]
    fn events_fold_into_the_status_electron_shows() {
        let s = UpdateStatus::idle("0.57.0", None).reduce(UpdateEvent::Checking);
        assert_eq!(s.phase, Phase::Checking);
        let s = s.reduce(UpdateEvent::Available("0.58.0".into()));
        assert_eq!((s.phase, s.new_version.as_deref()), (Phase::Available, Some("0.58.0")));
        let s = s.reduce(UpdateEvent::Progress(140));
        assert_eq!((s.phase, s.percent), (Phase::Downloading, Some(100)));
        assert_eq!(s.new_version.as_deref(), Some("0.58.0"));
        let s = s.reduce(UpdateEvent::Error("The download failed. Try again later."));
        assert_eq!((s.phase, s.new_version.as_deref()), (Phase::Error, Some("0.58.0")));
        let s = s.reduce(UpdateEvent::NotAvailable);
        assert_eq!((s.phase, s.new_version, s.error), (Phase::UpToDate, None, None));
        assert_eq!(s.current_version, "0.57.0");
    }

    #[test]
    fn a_downloaded_update_stays_until_a_newer_one() {
        let d = downloaded();
        for ev in [
            UpdateEvent::Checking,
            UpdateEvent::NotAvailable,
            UpdateEvent::Error("x"),
            UpdateEvent::Available("0.58.0".into()),
        ] {
            assert_eq!(d.reduce(ev.clone()), d, "{ev:?}");
        }
        let newer = d.reduce(UpdateEvent::Available("0.59.0".into()));
        assert_eq!((newer.phase, newer.new_version.as_deref()), (Phase::Available, Some("0.59.0")));
    }

    #[test]
    fn the_settings_line_follows_the_phase() {
        let idle = UpdateStatus::idle("0.57.0", None);
        assert_eq!(idle.line(), "Up to date");
        let dev = UpdateStatus::idle("0.0.0", Some(Unavailable::DevBuild));
        assert_eq!(dev.line(), "Updates unavailable (dev build)");
        assert_eq!(idle.reduce(UpdateEvent::Checking).line(), "Checking\u{2026}");
        let available = idle.reduce(UpdateEvent::Available("0.58.0".into()));
        assert_eq!(available.line(), "Downloading 0.58.0\u{2026}");
        assert_eq!(available.reduce(UpdateEvent::Progress(42)).line(), "Downloading 0.58.0 (42%)");
        assert_eq!(downloaded().line(), "Update 0.58.0 ready, restart to install");
        assert_eq!(idle.reduce(UpdateEvent::Error("x")).line(), "Last check failed, will retry");
    }

    #[test]
    fn the_pill_shows_only_a_staged_update() {
        assert_eq!(
            downloaded().pill_title().as_deref(),
            Some("Update 0.58.0 ready, click to restart & install")
        );
        assert_eq!(UpdateStatus::idle("0.57.0", None).pill_title(), None);
        let dev = UpdateStatus::idle("0.0.0", Some(Unavailable::DevBuild));
        assert_eq!(dev.unavailable_label(), "Updates unavailable (dev build)");
        let platform = UpdateStatus::idle("0.0.0", Some(Unavailable::Platform)).unavailable_label();
        assert_eq!(platform, "Automatic updates are not available for this install");
    }

    /// #685: the card opens only for an update there is to install.
    #[test]
    fn the_card_names_only_a_staged_update() {
        assert_eq!(downloaded().notice_title().as_deref(), Some("Update 0.58.0 is ready"));
        let idle = UpdateStatus::idle("0.57.0", None);
        let checking = idle.reduce(UpdateEvent::Checking);
        let available = idle.reduce(UpdateEvent::Available("0.58.0".into()));
        let downloading = available.reduce(UpdateEvent::Progress(42));
        let up_to_date = idle.reduce(UpdateEvent::NotAvailable);
        let failed = available.reduce(UpdateEvent::Error("x"));
        for s in [idle, checking, available, downloading, up_to_date, failed] {
            assert_eq!(s.notice_title(), None, "{:?}", s.phase);
        }
    }
}
