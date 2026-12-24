//! Plays the agents' sounds (#758, `manifold_core::sound`) with what the system has, no audio
//! library: `PlaySoundW` on Windows, `afplay` on macOS, on Linux `paplay`, `pw-play` or `aplay`,
//! the first one there is (none: no sound, and nothing said).

use gpui::App;
use manifold_core::sound::{self, Sound};

/// Whether the sounds are on: `settings.sounds`, absent means on.
pub fn on(cx: &App) -> bool {
    crate::config::setting(cx, sound::KEY, true)
}

/// The sounds a test build played: it plays none.
#[derive(Default)]
pub struct Played(pub Vec<Sound>);

impl gpui::Global for Played {}

/// Plays `sound`: the user's own file while it is there, else the built-in one, on a thread of its
/// own that ends with the sound.
pub fn play(sound: Sound, cx: &mut App) {
    if cfg!(test) {
        cx.default_global::<Played>().0.push(sound);
        return;
    }
    let own = sound::own_file(crate::config::settings(cx), sound);
    let dir = crate::config::data_dir(cx);
    let thread = std::thread::Builder::new().name("sound".into());
    if let Err(e) = thread.spawn(move || system::play(sound, own.filter(|p| p.is_file()), dir)) {
        log::warn!("no sound: {e}");
    }
}

#[cfg(windows)]
mod system {
    use std::path::PathBuf;

    use manifold_core::sound::Sound;
    use windows::Win32::Media::Audio::{
        PlaySoundW, SND_FILENAME, SND_MEMORY, SND_NODEFAULT, SND_NOSTOP,
    };
    use windows::core::{HSTRING, PCWSTR};

    /// Plays to the end, on this thread: a sound that comes meanwhile stops this one.
    pub fn play(sound: Sound, own: Option<PathBuf>, _: Option<PathBuf>) {
        // SAFETY (both calls): the name and the bytes live until the call returns, which without
        // SND_ASYNC is once the sound has ended.
        // The cat's meow (#748) yields to a chime that plays already; a chime still stops her.
        let flags = SND_NODEFAULT | if sound == Sound::Meow { SND_NOSTOP } else { SND_NODEFAULT };
        let played = match own {
            Some(file) => unsafe {
                PlaySoundW(&HSTRING::from(file.as_path()), None, SND_FILENAME | flags)
            },
            None => {
                let wav = sound.wav();
                unsafe { PlaySoundW(PCWSTR(wav.as_ptr().cast()), None, SND_MEMORY | flags) }
            }
        };
        if !played.as_bool() {
            log::debug!("PlaySoundW played nothing");
        }
    }
}

#[cfg(not(windows))]
mod system {
    use std::io::ErrorKind;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};

    use manifold_core::sound::Sound;

    /// The players tried, in turn: the first one there plays.
    #[cfg(target_os = "macos")]
    const PLAYERS: &[&str] = &["afplay"];
    #[cfg(not(target_os = "macos"))]
    const PLAYERS: &[&str] = &["paplay", "pw-play", "aplay"];

    /// Plays to the end, on this thread. A player that is there but fails (`paplay` without a
    /// PulseAudio server) hands over to the next one.
    pub fn play(sound: Sound, own: Option<PathBuf>, dir: Option<PathBuf>) {
        let Some(file) = own.or_else(|| built_in(sound, &dir?)) else { return };
        for player in PLAYERS {
            let child = Command::new(player)
                .arg(&file)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
            match child {
                Ok(mut child) => {
                    if child.wait().is_ok_and(|s| s.success()) {
                        return;
                    }
                }
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(e) => log::debug!("{player}: {e}"),
            }
        }
    }

    /// The built-in `sound` as a file in the data folder, which is what a player reads: written
    /// again whenever its bytes differ, as after an update.
    fn built_in(sound: Sound, dir: &Path) -> Option<PathBuf> {
        let (wav, file) = (sound.wav(), dir.join(format!("sound-{}.wav", sound.id())));
        if std::fs::read(&file).ok().as_deref() != Some(wav.as_slice()) {
            let written = manifold_config::atomic::write_atomic(&file, &wav);
            written.map_err(|e| log::debug!("{}: {e}", file.display())).ok()?;
        }
        Some(file)
    }
}
