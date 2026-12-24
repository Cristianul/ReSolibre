//! One last successful network location per profile. Passwords never enter profile files.
use crate::profile_storage;
use resolibre_audio::network::Directory;
use sha2::{Digest, Sha256};
use std::path::Path;

#[cfg(target_os = "linux")]
#[path = "history/linux.rs"]
pub(crate) mod vault;
#[cfg(windows)]
#[path = "history/windows.rs"]
pub(crate) mod vault;

pub(crate) const FILE: &str = "network-v1.json";
const INVALID: &str = "Cannot read the last network location";
const UNAVAILABLE: &str = "Password store unavailable. Enter the password again.";
const SAVE_FAILED: &str = "Connected, but could not save the network login.";

pub struct Recent {
    pub address: String,
    pub account: String,
    pub saved: bool,
}

/// A login draft belongs to this single explicit connection, never to an edited host.
pub struct Login {
    pub address: String,
    pub account: String,
    pub password: String,
    pub saved: bool,
    pub remember: bool,
}

/// Keep protocol and explicit port in the credential scope while navigating a server.
fn origin(address: &str) -> Option<&str> {
    let (_, location) = address.split_once("://")?;
    let (host, _) = location.split_once('/')?;
    Some(&address[..address.len() - location.len() + host.len()])
}

/// Only early Jellyfin builds persisted an implicit port. Keep their original destination.
pub(crate) fn legacy_jellyfin_address(address: &str) -> Option<String> {
    let (scheme, location) = address.split_once("://")?;
    let port = match scheme {
        "jellyfin" => 8920,
        "jellyfin+http" => 8096,
        _ => return None,
    };
    let (host, path) = location.split_once('/')?;
    if host.contains(':') {
        return None;
    }
    Some(format!("{scheme}://{host}:{port}/{path}"))
}

impl Recent {
    /// Require a fresh login for legacy vault entries scoped without a port.
    /// Keep the original record available to Forget until a new connection succeeds.
    pub fn load_for_picker(profile: &Path) -> Result<Option<Self>, &'static str> {
        let mut recent = Self::load(profile)?;
        if let Some(login) = &mut recent
            && let Some(address) = legacy_jellyfin_address(&login.address)
        {
            login.address = address;
            login.saved = false;
        }
        // Old folder logins need explicit confirmation before switching to account-wide browsing.
        if let Some(login) = &mut recent
            && resolibre_audio::network::is_jellyfin(&login.address)
            && !resolibre_audio::network::is_server_root(&login.address)
        {
            login.address = format!("{}/", origin(&login.address).ok_or(INVALID)?);
            login.saved = false;
        }
        Ok(recent)
    }

    /// Compare complete directory components, including transport, host, port and share.
    pub(super) fn covers(&self, path: &Path) -> bool {
        let server = resolibre_audio::network::is_server_root(&self.address);
        // Jellyfin authenticates the account at the origin. Resume separately checks
        // membership in its current music views before binding any track.
        (!server || resolibre_audio::network::is_jellyfin(&self.address))
            && path
                .to_str()
                .is_some_and(|track| track.starts_with(&self.address))
    }

    /// Never suggest an unrelated account or transfer a saved password across directory scopes.
    pub(super) fn for_track(recent: Option<Self>, path: &Path) -> Option<Self> {
        let track = path.to_str()?;
        if let Some(recent) = recent
            && recent.covers(path)
        {
            return Some(recent);
        }
        let parent = if resolibre_audio::network::is_jellyfin(track) {
            origin(track)?
        } else {
            track.rsplit_once('/')?.0
        };
        Some(Self {
            address: format!("{parent}/"),
            account: String::new(),
            saved: false,
        })
    }

    /// Use only opaque attributes in credential manager entries and process arguments.
    fn key(&self, profile: &Path) -> Result<String, &'static str> {
        let mut digest = Sha256::new();
        digest.update(profile.as_os_str().as_encoded_bytes());
        digest.update([0]);
        digest.update(origin(&self.address).ok_or(INVALID)?);
        digest.update([0]);
        digest.update(self.account.as_bytes());
        Ok(format!("ReSolibre-{:x}", digest.finalize()))
    }

    /// Revalidate the untrusted profile before displaying text or looking up a secret.
    pub fn load(profile: &Path) -> Result<Option<Self>, &'static str> {
        let Some(bytes) = profile_storage::read(profile, FILE, 8192)? else {
            return Ok(None);
        };
        if bytes.is_empty() {
            return Ok(None);
        }
        let (address, account, saved): (String, String, bool) =
            serde_json::from_slice(&bytes).map_err(|_| INVALID)?;
        let check = if account.is_empty() { "" } else { "validation" };
        let folder = Directory::new(&address, &account, check).map_err(|_| INVALID)?;
        if folder.address() != address || (saved && account.is_empty()) {
            return Err(INVALID);
        }
        Ok(Some(Self {
            address,
            account,
            saved,
        }))
    }

    /// Serialize only the address, account and whether the OS owns a password.
    fn write(&self, profile: &Path) -> Result<(), &'static str> {
        let bytes = serde_json::to_vec(&(&self.address, &self.account, self.saved))
            .map_err(|_| SAVE_FAILED)?;
        profile_storage::write(profile, FILE, &bytes)
    }

    /// Only advance an existing login after successful navigation on its own server.
    pub fn navigate(profile: &Path, address: &str) -> Result<(), &'static str> {
        if let Some(mut recent) = Self::load(profile)?
            && origin(&recent.address) == origin(address)
            && recent.address != address
        {
            recent.address = address.to_owned();
            recent.write(profile)?;
        }
        Ok(())
    }
}

impl Login {
    /// Read a password only for an unchanged login in this profile.
    pub fn connect(&mut self, profile: Option<&Path>) -> Result<Directory, &'static str> {
        if self.saved {
            let profile = profile.ok_or(UNAVAILABLE)?;
            let previous = Recent::load(profile)?.ok_or(UNAVAILABLE)?;
            if !previous.saved
                || previous.address != self.address
                || previous.account != self.account
            {
                return Err(UNAVAILABLE);
            }
            self.password = vault::read(&previous.key(profile)?)?;
        }
        Directory::new(&self.address, &self.account, &self.password)
    }

    /// Commit only after listing succeeds. Replacing the one saved login retires its old secret.
    pub fn commit(self, profile: &Path, address: &str) -> Result<(), &'static str> {
        let mut next = Recent {
            address: address.to_owned(),
            account: self.account,
            saved: self.remember && !self.password.is_empty(),
        };
        let key = next.key(profile)?;
        if let Some(old) = Recent::load(profile)?
            && old.saved
            && (!next.saved || old.key(profile)? != key)
        {
            vault::clear(&old.key(profile)?)?;
        }
        if next.saved && !self.saved {
            // Reserve the reference before touching the vault so a failed write cannot orphan a secret.
            next.write(profile)?;
            if vault::store(&key, &self.password).is_err() {
                next.saved = false;
                next.write(profile)?;
                return Err(SAVE_FAILED);
            }
            return Ok(());
        }
        next.write(profile)
    }
}

/// Remove the saved login without touching playback or contacting a network host.
pub(crate) fn clear_secret(profile: &Path) -> Result<(), &'static str> {
    if let Some(old) = Recent::load(profile)?
        && old.saved
    {
        vault::clear(&old.key(profile)?)?;
    }
    Ok(())
}

/// Forget the network form independently of the Library and active playback session.
pub fn forget(profile: &Path) -> Result<(), &'static str> {
    clear_secret(profile)?;
    profile_storage::write(profile, FILE, &[])
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
