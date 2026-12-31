//! Keeps the computer awake for as long as a [`Hold`] lives, with what the system has: a power
//! request on Windows, `caffeinate` on macOS, on Linux the desktop's own inhibitor. The screen goes
//! off as ever, and a sleep the user asks for (the menu, the lid) goes through. The hold ends with
//! the app, however that ends.

use trunkr_core::awake::Clocks;

pub use system::{battery, clocks};

/// Whether the computer is kept awake, for a test: none keeps it so.
#[cfg(test)]
pub struct Hold;

#[cfg(test)]
impl Hold {
    pub fn take() -> Option<Hold> {
        Some(Hold)
    }
}

#[cfg(not(test))]
pub use system::Hold;

#[cfg(windows)]
mod system {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Power::{
        GetSystemPowerStatus, PowerClearRequest, PowerCreateRequest, PowerRequestSystemRequired,
        PowerSetRequest, SYSTEM_POWER_STATUS,
    };
    use windows_sys::Win32::System::SystemInformation::GetTickCount64;
    use windows_sys::Win32::System::Threading::{
        POWER_REQUEST_CONTEXT_SIMPLE_STRING, REASON_CONTEXT, REASON_CONTEXT_0,
    };
    use windows_sys::Win32::System::WindowsProgramming::QueryUnbiasedInterruptTime;

    use super::Clocks;

    /// A power request of this app's, which `powercfg /requests` lists with its reason.
    #[cfg_attr(test, allow(dead_code))]
    pub struct Hold(HANDLE);

    #[cfg_attr(test, allow(dead_code))]
    impl Hold {
        pub fn take() -> Option<Hold> {
            let mut why: Vec<u16> = "Agents are working\0".encode_utf16().collect();
            let context = REASON_CONTEXT {
                Version: 0,
                Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
                Reason: REASON_CONTEXT_0 { SimpleReasonString: why.as_mut_ptr() },
            };
            // SAFETY: the context and its text live until the call returns, which copies them.
            let request = unsafe { PowerCreateRequest(&context) };
            if request.is_null() || request == INVALID_HANDLE_VALUE {
                log::warn!("no power request: {}", std::io::Error::last_os_error());
                return None;
            }
            let hold = Hold(request);
            // SAFETY: the handle is the request's, open until `hold` goes.
            if unsafe { PowerSetRequest(hold.0, PowerRequestSystemRequired) } == 0 {
                log::warn!("not kept awake: {}", std::io::Error::last_os_error());
                return None;
            }
            Some(hold)
        }
    }

    impl Drop for Hold {
        fn drop(&mut self) {
            // SAFETY: the handle is this hold's own, closed only here. One never set clears to
            // nothing.
            unsafe {
                PowerClearRequest(self.0, PowerRequestSystemRequired);
                CloseHandle(self.0);
            }
        }
    }

    /// Whether the computer runs on its battery.
    pub fn battery() -> bool {
        // SAFETY: plain numbers, for which all zero is a value; the call only writes into them.
        let mut power: SYSTEM_POWER_STATUS = unsafe { std::mem::zeroed() };
        // SAFETY: as above.
        unsafe { GetSystemPowerStatus(&mut power) != 0 && power.ACLineStatus == 0 }
    }

    pub fn clocks() -> Clocks {
        let mut awake = 0;
        // SAFETY: both only read clocks; the second writes the number it is given.
        let all = unsafe {
            QueryUnbiasedInterruptTime(&mut awake);
            GetTickCount64()
        };
        // It counts in 100 ns.
        Clocks { all, awake: awake / 10_000 }
    }
}

#[cfg(unix)]
mod system {
    use std::process::{Child, Command, Stdio};

    use super::Clocks;

    /// The program that holds the computer awake while it runs.
    #[cfg_attr(test, allow(dead_code))]
    pub struct Hold(Child);

    #[cfg_attr(test, allow(dead_code))]
    impl Hold {
        pub fn take() -> Option<Hold> {
            let mut commands = commands().into_iter();
            commands.find_map(|(program, args)| {
                let mut command = Command::new(program);
                // It ends with its input, also when the app is gone without a word.
                command.args(args).stdin(Stdio::piped());
                command.stdout(Stdio::null()).stderr(Stdio::null());
                let child = command.spawn();
                child.map_err(|e| log::debug!("{program}: {e}")).ok().map(Hold)
            })
        }
    }

    impl Drop for Hold {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// Only on mains power, and only as long as this app runs.
    #[cfg(target_os = "macos")]
    fn commands() -> Vec<(&'static str, Vec<String>)> {
        vec![(
            "/usr/bin/caffeinate",
            vec!["-s".into(), "-w".into(), std::process::id().to_string()],
        )]
    }

    /// What the desktop asks before it sends an idle computer to sleep: GNOME its session, the
    /// others the system's own list. `cat` ends once its input closes.
    #[cfg(not(target_os = "macos"))]
    fn commands() -> Vec<(&'static str, Vec<String>)> {
        let args = |list: &[&str]| list.iter().map(|a| (*a).to_owned()).collect::<Vec<_>>();
        let why = "Agents are working";
        let gnome = args(&["--inhibit", "suspend", "--reason", why, "cat"]);
        let system = args(&["--what=idle", "--who=Trunkr", &format!("--why={why}"), "cat"]);
        let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
        let on_gnome = desktop.split(':').any(|name| name.eq_ignore_ascii_case("gnome"));
        let own = on_gnome.then_some(("gnome-session-inhibit", gnome));
        own.into_iter().chain([("systemd-inhibit", system)]).collect()
    }

    /// `caffeinate -s` counts on mains power alone.
    #[cfg(target_os = "macos")]
    pub fn battery() -> bool {
        false
    }

    /// Whether the computer runs on its battery, as the kernel lists its supplies.
    #[cfg(not(target_os = "macos"))]
    pub fn battery() -> bool {
        let Ok(supplies) = std::fs::read_dir("/sys/class/power_supply") else { return false };
        let read = |dir: &std::path::Path, name: &str| {
            std::fs::read_to_string(dir.join(name)).unwrap_or_default().trim().to_owned()
        };
        let mut drains = false;
        for dir in supplies.flatten().map(|entry| entry.path()) {
            match read(&dir, "type").as_str() {
                "Mains" | "USB" if read(&dir, "online") == "1" => return false,
                // A mouse's battery is not the computer's.
                "Battery" if read(&dir, "scope") != "Device" => {
                    drains |= read(&dir, "status") == "Discharging";
                }
                _ => {}
            }
        }
        drains
    }

    pub fn clocks() -> Clocks {
        #[cfg(target_os = "macos")]
        let [all, awake] = [libc::CLOCK_MONOTONIC_RAW, libc::CLOCK_UPTIME_RAW];
        #[cfg(target_os = "linux")]
        let [all, awake] = [libc::CLOCK_BOOTTIME, libc::CLOCK_MONOTONIC];
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        let [all, awake] = [libc::CLOCK_MONOTONIC, libc::CLOCK_MONOTONIC];
        Clocks { all: read(all), awake: read(awake) }
    }

    fn read(clock: libc::clockid_t) -> u64 {
        let mut at = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        // SAFETY: the call only writes into the time it is given.
        unsafe { libc::clock_gettime(clock, &mut at) };
        (at.tv_sec as u64) * 1_000 + (at.tv_nsec as u64) / 1_000_000
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Both clocks run on, and this computer has not slept in between.
    #[test]
    fn the_clocks_run() {
        let before = clocks();
        std::thread::sleep(std::time::Duration::from_millis(60));
        let after = clocks();
        assert!(after.all > before.all && after.awake > before.awake, "{before:?} {after:?}");
        assert!(trunkr_core::awake::slept(before, after, 0).is_none());
        battery();
    }
}
