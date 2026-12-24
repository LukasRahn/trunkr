//! Who may open the broker's pipe: this user and SYSTEM, nobody else. Windows' default for a
//! named pipe also lets Everyone and Anonymous read, which is enough to take all of its
//! connections; and a process of lower integrity (a sandbox) gets nothing either.
#![cfg(windows)]

use std::ptr::null_mut;
use std::sync::Arc;

use manifold_askpass::net::listen;
use manifold_askpass::{Broker, Opts};
use windows_sys::Win32::Foundation::{HANDLE, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    ConvertSecurityDescriptorToStringSecurityDescriptorW, ConvertSidToStringSidW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{
    DACL_SECURITY_INFORMATION, GetKernelObjectSecurity, GetTokenInformation,
    LABEL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, TOKEN_QUERY,
    TOKEN_USER, TokenUser,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

fn from_wide(p: *const u16) -> String {
    // SAFETY: a NUL-terminated string from the system.
    let len = (0..).take_while(|&i| unsafe { *p.add(i) } != 0).count();
    // SAFETY: `len` units are valid.
    String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(p, len) })
}

/// This user's SID, as `S-1-5-21-…`.
fn user_sid() -> String {
    // SAFETY: plain token queries into a buffer sized by the first call.
    unsafe {
        let mut token: HANDLE = null_mut();
        assert_ne!(OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token), 0);
        let mut len = 0;
        GetTokenInformation(token, TokenUser, null_mut(), 0, &mut len);
        // u64s: TOKEN_USER holds a pointer.
        let mut buf = vec![0u64; (len as usize).div_ceil(8)];
        assert_ne!(
            GetTokenInformation(token, TokenUser, buf.as_mut_ptr().cast(), len, &mut len),
            0
        );
        let user = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut text = null_mut();
        assert_ne!(ConvertSidToStringSidW(user.User.Sid, &mut text), 0);
        let sid = from_wide(text);
        LocalFree(text.cast());
        sid
    }
}

/// The pipe's DACL and label as SDDL, read through a handle of our own (which takes one of the
/// broker's connections for a moment).
fn sddl(address: &str) -> String {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    const READ_CONTROL: u32 = 0x0002_0000;
    let pipe = std::fs::OpenOptions::new().access_mode(READ_CONTROL).open(address).unwrap();
    let handle = pipe.as_raw_handle() as HANDLE;
    let what = OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION | LABEL_SECURITY_INFORMATION;
    let mut needed = 0;
    // SAFETY: the size query of an open handle's descriptor, then the read into a buffer that big.
    unsafe { GetKernelObjectSecurity(handle, what, null_mut(), 0, &mut needed) };
    // u64s: a self-relative descriptor wants pointer alignment.
    let mut buf = vec![0u64; (needed as usize).div_ceil(8)];
    // SAFETY: as above.
    let ok = unsafe {
        GetKernelObjectSecurity(handle, what, buf.as_mut_ptr().cast(), needed, &mut needed)
    };
    assert_ne!(ok, 0, "GetKernelObjectSecurity: {}", std::io::Error::last_os_error());
    let sd: PSECURITY_DESCRIPTOR = buf.as_mut_ptr().cast();
    let mut text = null_mut();
    // SAFETY: `sd` is a valid descriptor.
    let ok = unsafe {
        ConvertSecurityDescriptorToStringSecurityDescriptorW(
            sd,
            SDDL_REVISION_1,
            what,
            &mut text,
            null_mut(),
        )
    };
    assert_ne!(ok, 0);
    let s = from_wide(text);
    // SAFETY: allocated by the system for us.
    unsafe { LocalFree(text.cast()) };
    s
}

#[test]
fn only_this_user_and_system_may_open_the_pipe() {
    let dir = tempfile::tempdir().unwrap();
    let server = listen(Arc::new(Broker::new(Opts::default())), dir.path()).unwrap();
    let acl = sddl(server.address());
    let sid = user_sid();
    // Owned by this user (the helper checks that), even when the app runs elevated.
    assert!(acl.starts_with(&format!("O:{sid}D:")), "{acl}");
    // Protected (no inherited entries), exactly two grants.
    assert!(acl.contains("D:P"), "{acl}");
    let dacl = acl.split("S:").next().unwrap();
    let grants: Vec<&str> = dacl.split('(').skip(1).filter(|a| a.starts_with("A;")).collect();
    assert_eq!(grants.len(), 2, "{acl}");
    assert!(grants.iter().any(|a| a.ends_with(";;;SY)")), "{acl}");
    assert!(grants.iter().any(|a| a.ends_with(&format!(";;;{sid})"))), "{acl}");
    // Medium integrity, no read up and no write up: a sandboxed process cannot even connect.
    assert!(acl.contains("(ML;;NWNR;;;ME)"), "{acl}");
}
