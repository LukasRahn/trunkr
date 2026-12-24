//! DPAPI, the Windows keystore: wraps bytes so that only this Windows user can unwrap them.

use std::io;
use std::ptr;
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_AUDIT, CRYPTPROTECT_LOCAL_MACHINE, CRYPTPROTECT_UI_FORBIDDEN,
    CryptProtectData, CryptUnprotectData,
};
use zeroize::{Zeroize, Zeroizing};

/// Wraps `data` exactly as Chromium wraps its key: description `Chromium`, flag
/// `CRYPTPROTECT_AUDIT` (read back from a key Electron 43 made).
pub(crate) fn protect(data: &[u8]) -> io::Result<Vec<u8>> {
    protect_as(data, CRYPTPROTECT_AUDIT)
}

pub(crate) fn protect_as(data: &[u8], flags: u32) -> io::Result<Vec<u8>> {
    let input = input_blob(data)?;
    let description: Vec<u16> = "Chromium".encode_utf16().chain([0]).collect();
    let mut output = CRYPT_INTEGER_BLOB { cbData: 0, pbData: ptr::null_mut() };
    // SAFETY: `input` and `description` outlive the call; Windows allocates `output`, and `take`
    // frees it.
    let ok = unsafe {
        CryptProtectData(
            &input,
            description.as_ptr(),
            ptr::null(),
            ptr::null(),
            ptr::null(),
            flags,
            &mut output,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the call succeeded, so `output` is a buffer Windows allocated for us.
    Ok(unsafe { take(output) }.to_vec())
}

/// Unwraps what [`protect`] (or Chromium) wrapped. Never shows a dialog: a blob that would need
/// one fails instead. Refuses a machine-scope blob, which every user of this machine can unwrap
/// (#511): as a key it would be no secret, and neither app ever makes one.
pub(crate) fn unprotect(blob: &[u8]) -> io::Result<Zeroizing<Vec<u8>>> {
    if header_flags(blob).is_some_and(|f| f & CRYPTPROTECT_LOCAL_MACHINE != 0) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "machine-scope DPAPI blob"));
    }
    let input = input_blob(blob)?;
    let mut output = CRYPT_INTEGER_BLOB { cbData: 0, pbData: ptr::null_mut() };
    // SAFETY: as in `protect`; a null description pointer means "don't return it".
    let ok = unsafe {
        CryptUnprotectData(
            &input,
            ptr::null_mut(),
            ptr::null(),
            ptr::null(),
            ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: as in `protect`.
    Ok(unsafe { take(output) })
}

/// The flags `CryptProtectData` got, from the blob's header: after the version, the provider
/// GUID, the master key's version and its GUID (see `blob_is_shaped_like_chromiums`).
fn header_flags(blob: &[u8]) -> Option<u32> {
    Some(u32::from_le_bytes(blob.get(40..44)?.try_into().ok()?))
}

fn input_blob(data: &[u8]) -> io::Result<CRYPT_INTEGER_BLOB> {
    let len = u32::try_from(data.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "too large for DPAPI"))?;
    // DPAPI only reads its input; the `*mut` is the struct's type, not a write.
    Ok(CRYPT_INTEGER_BLOB { cbData: len, pbData: data.as_ptr().cast_mut() })
}

/// Copies a buffer Windows allocated, wipes it and frees it.
///
/// # Safety
/// `blob` must come from a successful DPAPI call and not be used again.
unsafe fn take(blob: CRYPT_INTEGER_BLOB) -> Zeroizing<Vec<u8>> {
    if blob.pbData.is_null() {
        return Zeroizing::new(Vec::new());
    }
    // SAFETY: per the contract, `pbData` points at `cbData` bytes that we own now.
    unsafe {
        let bytes = std::slice::from_raw_parts_mut(blob.pbData, blob.cbData as usize);
        let copy = Zeroizing::new(bytes.to_vec());
        bytes.zeroize();
        LocalFree(blob.pbData.cast());
        copy
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let blob = protect(b"key material").unwrap();
        assert_eq!(&unprotect(&blob).unwrap()[..], b"key material");
    }

    #[test]
    fn blob_does_not_contain_the_data() {
        let data = [0x5a; 32];
        let blob = protect(&data).unwrap();
        assert!(!blob.windows(data.len()).any(|w| w == data));
    }

    #[test]
    fn blob_is_shaped_like_chromiums() {
        // DPAPI blob header: version, provider GUID, master-key version, master-key GUID, flags,
        // description length (bytes, with the terminator), description.
        let blob = protect(b"x").unwrap();
        let u32_at = |at: usize| u32::from_le_bytes(blob[at..at + 4].try_into().unwrap());
        assert_eq!(u32_at(0), 1);
        assert_eq!(u32_at(40), CRYPTPROTECT_AUDIT);
        let description: Vec<u8> = "Chromium\0".encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert_eq!(u32_at(44) as usize, description.len());
        assert_eq!(&blob[48..48 + description.len()], &description[..]);
    }

    #[test]
    fn junk_does_not_unwrap() {
        assert!(unprotect(b"").is_err());
        assert!(unprotect(&[1; 64]).is_err());
        let mut blob = protect(b"x").unwrap();
        let last = blob.len() - 1;
        blob[last] ^= 1;
        assert!(unprotect(&blob).is_err());
    }
}
