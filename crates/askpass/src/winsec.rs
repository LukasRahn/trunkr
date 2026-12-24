//! Handles and the pipe security of the askpass broker, also a pane holder's (#765): this user
//! and SYSTEM only, and the owner check a client makes before it sends anything.

use std::ffi::OsStr;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{
    ACE_HEADER, ACL, GetAce, GetKernelObjectSecurity, GetSecurityDescriptorOwner,
    GetSecurityDescriptorSacl, GetSidIdentifierAuthority, GetSidSubAuthority,
    GetSidSubAuthorityCount, GetTokenInformation, LABEL_SECURITY_INFORMATION,
    OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES,
    SECURITY_MANDATORY_LABEL_AUTHORITY, SYSTEM_MANDATORY_LABEL_ACE, TOKEN_QUERY, TOKEN_USER,
    TokenUser,
};
use windows_sys::Win32::System::Threading::{CreateEventW, GetCurrentProcess, OpenProcessToken};

/// A handle its owner closes.
pub struct Owned(pub HANDLE);

// SAFETY: a pipe or event handle may be used and closed from any thread.
unsafe impl Send for Owned {}
// SAFETY: as above; the kernel serializes what needs it.
unsafe impl Sync for Owned {}

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: the handle is open and owned here alone.
        unsafe { CloseHandle(self.0) };
    }
}

pub fn event() -> io::Result<Owned> {
    // SAFETY: plain manual-reset event, unnamed, unset.
    let h = unsafe { CreateEventW(null(), 1, 0, null()) };
    if h.is_null() { Err(io::Error::last_os_error()) } else { Ok(Owned(h)) }
}

pub fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

/// The pipe's security: this user and SYSTEM only (Windows' default lets Everyone and
/// Anonymous read, enough to take every connection), protected from inherited entries, and a
/// medium integrity label with no read up and no write up, so a sandboxed process of this
/// user cannot connect either.
pub struct Security(PSECURITY_DESCRIPTOR);

// SAFETY: the descriptor is only read after it is made, from whichever thread holds it.
unsafe impl Send for Security {}

impl Drop for Security {
    fn drop(&mut self) {
        // SAFETY: allocated by ConvertStringSecurityDescriptorToSecurityDescriptorW.
        unsafe { LocalFree(self.0) };
    }
}

impl Security {
    pub fn new() -> io::Result<Security> {
        Security::labelled("S:(ML;;NWNR;;;ME)")
    }

    /// [`Security::new`] with the SACL `label` (a test's stand-in for the pipe of a sandboxed
    /// process: a low label, or none).
    pub(crate) fn labelled(label: &str) -> io::Result<Security> {
        // Owned by this user explicitly (an elevated process would default to Administrators):
        // the helper checks the owner of what it opens.
        let sid = user_sid()?;
        let sddl = format!("O:{sid}D:P(A;;GA;;;SY)(A;;GA;;;{sid}){label}");
        let mut sd: PSECURITY_DESCRIPTOR = null_mut();
        // SAFETY: NUL-terminated SDDL; `sd` receives a LocalAlloc'd descriptor.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide(&sddl).as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                null_mut(),
            )
        };
        if ok == 0 { Err(io::Error::last_os_error()) } else { Ok(Security(sd)) }
    }

    pub fn attributes(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.0,
            bInheritHandle: 0,
        }
    }
}

/// This process's user, as `S-1-5-21-…`.
pub fn user_sid() -> io::Result<String> {
    let mut token: HANDLE = null_mut();
    // SAFETY: the current process's pseudo-handle; the token is closed by `Owned`.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let token = Owned(token);
    let mut len = 0;
    // SAFETY: the size query.
    unsafe { GetTokenInformation(token.0, TokenUser, null_mut(), 0, &mut len) };
    // u64s: TOKEN_USER holds a pointer.
    let mut buf = vec![0u64; (len as usize).div_ceil(8)];
    // SAFETY: `buf` holds `len` bytes, aligned for TOKEN_USER.
    if unsafe { GetTokenInformation(token.0, TokenUser, buf.as_mut_ptr().cast(), len, &mut len) }
        == 0
    {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: filled by GetTokenInformation(TokenUser).
    let sid = unsafe { (*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid };
    sid_string(sid)
}

/// A SID as `S-1-5-…`.
fn sid_string(sid: PSID) -> io::Result<String> {
    let mut text: *mut u16 = null_mut();
    // SAFETY: a valid SID; `text` is LocalAlloc'd and freed below.
    if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: NUL-terminated.
    let len = (0..).take_while(|&i| unsafe { *text.add(i) } != 0).count();
    // SAFETY: `len` units are valid.
    let s = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, len) });
    // SAFETY: allocated by ConvertSidToStringSidW.
    unsafe { LocalFree(text.cast()) };
    Ok(s)
}

/// The descriptor of the object behind `handle`, with what `what` asks for (the handle needs
/// READ_CONTROL, which GENERIC_READ includes).
fn descriptor(handle: HANDLE, what: u32) -> io::Result<Vec<u64>> {
    let mut needed = 0;
    // SAFETY: the size query of an open handle's descriptor.
    unsafe { GetKernelObjectSecurity(handle, what, null_mut(), 0, &mut needed) };
    // u64s: a self-relative descriptor wants pointer alignment.
    let mut buf = vec![0u64; (needed as usize).div_ceil(8)];
    // SAFETY: `buf` holds `needed` bytes.
    let ok = unsafe {
        GetKernelObjectSecurity(handle, what, buf.as_mut_ptr().cast(), needed, &mut needed)
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(buf)
}

/// The owner of the object behind `handle`, as `S-1-5-…` (the handle needs READ_CONTROL).
// The handle is only passed on to the kernel, never dereferenced here.
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub fn owner_sid(handle: HANDLE) -> io::Result<String> {
    let mut buf = descriptor(handle, OWNER_SECURITY_INFORMATION)?;
    let (mut owner, mut defaulted): (PSID, i32) = (null_mut(), 0);
    // SAFETY: `buf` is the descriptor just read.
    if unsafe { GetSecurityDescriptorOwner(buf.as_mut_ptr().cast(), &mut owner, &mut defaulted) }
        == 0
        || owner.is_null()
    {
        return Err(io::Error::last_os_error());
    }
    sid_string(owner)
}

/// `SYSTEM_MANDATORY_LABEL_ACE_TYPE` and `SECURITY_MANDATORY_MEDIUM_RID`, from a windows-sys
/// feature (`Win32_System_SystemServices`) this crate needs for nothing else.
const LABEL_ACE: u8 = 0x11;
const MEDIUM_RID: u32 = 0x2000;

/// Whether the pipe behind `handle` carries a medium (or higher) integrity label and no other
/// (#898), as the broker's own ([`Security::new`]) does. A sandboxed (Low) process of this user
/// owns the pipes it makes too, but may not label one above its own level. Fails closed: no
/// label, an inherit-only one (nothing a pipe holds inherits) and one of another shape do not
/// pass. The handle needs READ_CONTROL.
// The handle is only passed on to the kernel, never dereferenced here.
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub fn labelled_medium(handle: HANDLE) -> io::Result<bool> {
    let mut buf = descriptor(handle, LABEL_SECURITY_INFORMATION)?;
    let (mut present, mut sacl, mut defaulted): (i32, *mut ACL, i32) = (0, null_mut(), 0);
    // SAFETY: `buf` is the descriptor just read; `sacl` points into it.
    let ok = unsafe {
        GetSecurityDescriptorSacl(buf.as_mut_ptr().cast(), &mut present, &mut sacl, &mut defaulted)
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    if present == 0 || sacl.is_null() {
        return Ok(false);
    }
    let mut medium = false;
    // SAFETY: a valid ACL inside `buf`.
    let count = unsafe { (*sacl).AceCount };
    for at in 0..u32::from(count) {
        let mut ace = null_mut();
        // SAFETY: `at` is below the ACL's count; `ace` points into `buf`.
        if unsafe { GetAce(sacl, at, &mut ace) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: every ACE starts with its header (ACEs are DWORD-aligned).
        let header = unsafe { *ace.cast::<ACE_HEADER>() };
        if header.AceType != LABEL_ACE {
            continue;
        }
        let at_sid = std::mem::offset_of!(SYSTEM_MANDATORY_LABEL_ACE, SidStart);
        // SAFETY: a label ACE's SID starts at `SidStart`, inside the ACE.
        let sid: PSID = unsafe { ace.cast::<u8>().add(at_sid) }.cast();
        // SAFETY: a valid SID: its authority, its count of sub-authorities and the first of them.
        let (authority, subs) =
            unsafe { ((*GetSidIdentifierAuthority(sid)).Value, *GetSidSubAuthorityCount(sid)) };
        // A label is `S-1-16-<level>`, on the pipe itself.
        if header.AceFlags != 0
            || authority != SECURITY_MANDATORY_LABEL_AUTHORITY.Value
            || subs != 1
        {
            return Ok(false);
        }
        // SAFETY: as above.
        if unsafe { *GetSidSubAuthority(sid, 0) } < MEDIUM_RID {
            return Ok(false);
        }
        medium = true;
    }
    Ok(medium)
}
