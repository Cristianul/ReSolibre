//! The profile contains a presence marker only. Installation keys and pins stay in the OS vault.
use crate::{picker::music::history::vault, profile_storage};
use sha2::{Digest, Sha256};
use std::path::Path;

pub(crate) const FILE: &str = "devices-v1";
pub(super) struct Store;

/// Keep peer identities distinct from NAS credentials and from every other profile.
fn key(profile: &Path) -> String {
    format!(
        "ReSolibre-devices-{:x}",
        Sha256::digest(profile.as_os_str().as_encoded_bytes())
    )
}

impl resolibre_link::PairingStore for Store {
    /// A new or reset profile must never pick up older credentials from an orphaned entry.
    fn read(&self) -> Result<Option<String>, &'static str> {
        let path = profile_storage::default_directory()?;
        let _lease = profile_storage::share_profile(&path)?;
        match profile_storage::read(&path, FILE, 8)?.as_deref() {
            Some(b"vault") => vault::read(&key(&path)).map(Some),
            None | Some(b"pending") => Ok(None),
            _ => Err("Invalid device profile"),
        }
    }

    /// Invalidate the previous pins before saving so an interrupted revocation fails closed.
    fn write(&self, value: &str) -> Result<(), &'static str> {
        let path = profile_storage::default_directory()?;
        let _lease = profile_storage::share_profile(&path)?;
        profile_storage::write(&path, FILE, b"pending")?;
        vault::store(&key(&path), value)?;
        profile_storage::write(&path, FILE, b"vault")
    }
}

/// Profile reset includes paired devices. Cache reset never reaches this function.
pub(crate) fn clear(path: &Path) -> Result<(), &'static str> {
    if path
        .join(FILE)
        .try_exists()
        .map_err(|_| "Cannot check device profile")?
    {
        vault::clear(&key(path))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// No account, device name or local path appears in a vault identifier.
    #[test]
    fn separate_profiles() {
        let a = key(Path::new("synthetic-profile-one"));
        let b = key(Path::new("synthetic-profile-two"));
        assert_ne!(a, b);
        assert!(!a.contains("synthetic"));
        assert!(a.starts_with("ReSolibre-devices-"));
    }
}
