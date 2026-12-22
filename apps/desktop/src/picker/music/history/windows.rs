//! Per-user Windows Credential Manager entries, local to this machine.
use super::UNAVAILABLE;
use windows_sys::Win32::Foundation::{ERROR_NOT_FOUND, GetLastError};
use windows_sys::Win32::Security::Credentials::{
    CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree, CredReadW,
    CredWriteW,
};

/// Encode the application's fixed-format ASCII identifier as a terminated target name.
fn target(key: &str) -> Vec<u16> {
    key.encode_utf16().chain([0]).collect()
}

/// Copy only a bounded secret and release the native allocation even on invalid data.
pub fn read(key: &str) -> Result<String, &'static str> {
    let name = target(key);
    let mut pointer = std::ptr::null_mut();
    // SAFETY: name is terminated and pointer is a writable output slot.
    if unsafe { CredReadW(name.as_ptr(), CRED_TYPE_GENERIC, 0, &mut pointer) } == 0 {
        return Err(UNAVAILABLE);
    }
    // SAFETY: a successful read owns the credential and its blob until CredFree.
    let entry = unsafe { &*pointer };
    let size = entry.CredentialBlobSize as usize;
    let result = if (1..=1024).contains(&size) && !entry.CredentialBlob.is_null() {
        // SAFETY: CredentialBlobSize describes the readable allocation retained above.
        let bytes = unsafe { std::slice::from_raw_parts(entry.CredentialBlob, size) };
        String::from_utf8(bytes.to_vec()).map_err(|_| UNAVAILABLE)
    } else {
        Err(UNAVAILABLE)
    };
    // SAFETY: this is the unique allocation returned by CredReadW.
    unsafe { CredFree(pointer.cast()) };
    result
}

/// Persist only the validated password for this local user and target.
pub fn store(key: &str, password: &str) -> Result<(), &'static str> {
    let mut name = target(key);
    let entry = CREDENTIALW {
        Type: CRED_TYPE_GENERIC,
        TargetName: name.as_mut_ptr(),
        CredentialBlob: password.as_ptr().cast_mut(),
        CredentialBlobSize: password.len() as u32,
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        ..Default::default()
    };
    // SAFETY: the name and validated password outlive this synchronous input-only call.
    if unsafe { CredWriteW(&entry, 0) } == 0 {
        return Err(UNAVAILABLE);
    }
    Ok(())
}

/// An already removed secret needs no further cleanup.
pub fn clear(key: &str) -> Result<(), &'static str> {
    let name = target(key);
    // SAFETY: the target remains terminated and alive until deletion returns.
    if unsafe { CredDeleteW(name.as_ptr(), CRED_TYPE_GENERIC, 0) } == 0
        // SAFETY: inspect the calling thread's status immediately after deletion fails.
        && unsafe { GetLastError() } != ERROR_NOT_FOUND
    {
        return Err(UNAVAILABLE);
    }
    Ok(())
}
