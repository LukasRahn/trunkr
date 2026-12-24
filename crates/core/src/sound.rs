//! The agents' sounds (#758): one when an agent comes to need the user, one when an agent finishes
//! in a pane the user is not looking at. Built in as short WAVs made here, so there is no asset
//! file, or a WAV file of the user's own. The app plays them (its `sound`).

use std::path::{Component, Path, PathBuf, Prefix};

use serde_json::Value;

/// `settings.sounds`: the switch, on unless `false`. Synced, as the notification switches are.
pub const KEY: &str = "sounds";
/// `settings.soundFiles`: the user's own file per sound, by [`Sound::id`]. On this device only: a
/// path names a file here.
pub const FILES_KEY: &str = "soundFiles";

/// The built-in sounds: mono, 16 bit, at this rate.
const RATE: u32 = 22_050;
/// How long one note sounds, in seconds.
const NOTE: f32 = 0.4;
/// How long the cat's meow lasts (#748).
const MEOW: f32 = 0.6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sound {
    /// An agent came to need the user: a question or an approval.
    NeedsYou,
    /// An agent finished in a pane the user does not look at.
    Done,
    /// The title-bar cat (#748). Not in [`Sound::ALL`]: Settings has no own file for it.
    Meow,
}

impl Sound {
    pub const ALL: [Sound; 2] = [Sound::NeedsYou, Sound::Done];

    /// Its key in [`FILES_KEY`].
    pub fn id(self) -> &'static str {
        match self {
            Sound::NeedsYou => "needsYou",
            Sound::Done => "done",
            Sound::Meow => "meow",
        }
    }

    /// The built-in sound as a WAV file's bytes: two rising notes (E5, A5) for needs you, one
    /// lower note (C5) for done.
    pub fn wav(self) -> Vec<u8> {
        // When each note starts (s), its pitch (Hz) and how loud it is.
        let notes: &[(f32, f32, f32)] = match self {
            Sound::NeedsYou => &[(0.0, 659.25, 0.28), (0.14, 880.0, 0.28)],
            Sound::Done => &[(0.0, 523.25, 0.3)],
            Sound::Meow => return wav_bytes(&meow()),
        };
        let end = notes.iter().map(|n| n.0).fold(0.0, f32::max) + NOTE;
        let mut samples = vec![0.0; (end * RATE as f32) as usize];
        for &(start, pitch, gain) in notes {
            add_note(&mut samples, start, pitch, gain);
        }
        wav_bytes(&samples)
    }
}

/// One note from `start` on: a sine with a soft overtone, up in 5 ms, then dying away, its last
/// 20 ms faded to nothing, so it neither starts nor ends with a click.
fn add_note(out: &mut [f32], start: f32, pitch: f32, gain: f32) {
    let first = (start * RATE as f32) as usize;
    let len = (NOTE * RATE as f32) as usize;
    for (i, sample) in out.iter_mut().skip(first).take(len).enumerate() {
        let t = i as f32 / RATE as f32;
        let envelope = (t / 0.005).min(1.0) * (-t / 0.12).exp() * ((NOTE - t) / 0.02).min(1.0);
        let phase = std::f32::consts::TAU * pitch * t;
        *sample += gain * envelope * (phase.sin() + 0.25 * (2.0 * phase).sin());
    }
}

/// The cat's meow (#748): one note that glides up by half and down again past where it began,
/// its overtones loudest round a middle that rises and falls with it, as a mouth opens and closes.
fn meow() -> Vec<f32> {
    let len = (MEOW * RATE as f32) as usize;
    let mut out = Vec::with_capacity(len);
    let mut phase = 0.0f32;
    for i in 0..len {
        let t = i as f32 / RATE as f32;
        // Up for the first 0.18 s, then down until 0.55 s.
        let up = (t / 0.18).min(1.0);
        let down = ((t - 0.18) / 0.37).clamp(0.0, 1.0);
        let pitch = 580.0 * (1.0 + 0.55 * up - 0.65 * down);
        let middle = 900.0 + 900.0 * up - 800.0 * down;
        phase += std::f32::consts::TAU * pitch / RATE as f32;
        let mut voice = 0.0;
        for h in 1..=6 {
            let f = h as f32;
            let weight = (-((f * pitch - middle) / 700.0).powi(2)).exp();
            voice += weight * (f * phase).sin();
        }
        let envelope = (t / 0.05).min(1.0) * ((MEOW - t) / 0.25).clamp(0.0, 1.0);
        out.push(0.22 * envelope * voice);
    }
    out
}

/// `samples` (-1 to 1) as a PCM WAV file.
fn wav_bytes(samples: &[f32]) -> Vec<u8> {
    let data = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + samples.len() * 2);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    // The format: 16 bytes of it, PCM, one channel, the rate, bytes a second and a frame, bits.
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&RATE.to_le_bytes());
    out.extend_from_slice(&(RATE * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data.to_le_bytes());
    for s in samples {
        let s = (s.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16;
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

/// Whether a file that begins with `head` is a WAV, the one kind every system here plays.
pub fn is_wav(head: &[u8]) -> bool {
    head.len() >= 12 && head.starts_with(b"RIFF") && &head[8..12] == b"WAVE"
}

/// Whether `path` may be played as an own sound: absolute (no player reads it as an option), and
/// on Windows on a drive. Never a share: opening one hands the user's Windows login to whoever
/// serves it, and an agent can write the config.
pub fn playable_path(path: &Path) -> bool {
    let on_disk = match path.components().next() {
        Some(Component::Prefix(p)) => matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)),
        _ => !cfg!(windows),
    };
    path.is_absolute() && on_disk
}

/// The user's own file for `sound` in `settings` (the config's), if one is set and
/// [`playable_path`].
pub fn own_file(settings: Option<&Value>, sound: Sound) -> Option<PathBuf> {
    let path = Path::new(settings?.get(FILES_KEY)?.get(sound.id())?.as_str()?);
    playable_path(path).then(|| path.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn samples(wav: &[u8]) -> Vec<i16> {
        wav[44..].as_chunks::<2>().0.iter().map(|&b| i16::from_le_bytes(b)).collect()
    }

    #[test]
    fn the_built_in_sounds_are_short_soft_wavs_without_a_click() {
        for sound in [Sound::NeedsYou, Sound::Done, Sound::Meow] {
            let wav = sound.wav();
            assert!(is_wav(&wav), "{sound:?}");
            let riff = u32::from_le_bytes(wav[4..8].try_into().unwrap()) as usize;
            let data = u32::from_le_bytes(wav[40..44].try_into().unwrap()) as usize;
            assert_eq!((riff + 8, data + 44), (wav.len(), wav.len()), "{sound:?}");
            let s = samples(&wav);
            let seconds = s.len() as f32 / RATE as f32;
            assert!(seconds > 0.2 && seconds < 1.0, "{sound:?}: {seconds} s");
            // Starts and ends at rest: no click.
            assert_eq!(s[0], 0, "{sound:?}");
            assert!(s[s.len() - 1].abs() < 200, "{sound:?} ends at {}", s[s.len() - 1]);
            // Heard, yet well below full scale.
            let peak = s.iter().map(|v| v.unsigned_abs()).max().unwrap();
            assert!(peak > 3000 && peak < 20000, "{sound:?}: {peak}");
        }
        assert_ne!(Sound::NeedsYou.wav(), Sound::Done.wav());
        assert!(!Sound::ALL.contains(&Sound::Meow), "#748: no own file for her in Settings");
    }

    #[test]
    fn only_a_wav_counts_as_one() {
        assert!(is_wav(b"RIFF\x24\0\0\0WAVEfmt "));
        assert!(!is_wav(b"ID3\x04\0\0\0\0\0\0\0\0"), "an mp3");
        assert!(!is_wav(b"RIFF"), "too short");
    }

    #[test]
    fn an_own_file_is_an_absolute_path_on_this_device() {
        let at = |path: &str| json!({ FILES_KEY: { "done": path } });
        let here = if cfg!(windows) { r"C:\Sounds\done.wav" } else { "/home/me/done.wav" };
        assert_eq!(own_file(Some(&at(here)), Sound::Done), Some(PathBuf::from(here)));
        assert_eq!(own_file(Some(&at(here)), Sound::NeedsYou), None, "set for done only");
        for not in ["done.wav", "-v.wav", ""] {
            assert_eq!(own_file(Some(&at(not)), Sound::Done), None, "{not}");
        }
        assert_eq!(own_file(Some(&json!({ FILES_KEY: { "done": 7 } })), Sound::Done), None);
        assert_eq!(own_file(None, Sound::Done), None);
        if cfg!(windows) {
            for share in [r"\\host\share\done.wav", r"\\?\UNC\host\share\done.wav", r"\done.wav"] {
                assert_eq!(own_file(Some(&at(share)), Sound::Done), None, "{share}");
            }
            let verbatim = r"\\?\C:\Sounds\done.wav";
            assert!(own_file(Some(&at(verbatim)), Sound::Done).is_some());
        }
    }
}
