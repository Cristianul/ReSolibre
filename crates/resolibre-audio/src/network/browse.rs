//! Explicit, read-only remote references. Only imported addresses survive a restart.

use super::{NetworkTrack, Source};
use crate::session::validate_selection;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

const INVALID: &str = "Invalid network folder entry";
const FAILED: &str = "Cannot list this folder. Check access, address and server support.";

#[derive(Clone)]
pub struct Directory {
    address: String,
    login: Arc<(String, String)>,
}

pub struct Listing {
    pub folder: Directory,
    pub entries: Vec<(String, bool)>,
}

pub struct NetworkImport {
    pub(crate) folder: Directory,
    pub(crate) paths: Vec<PathBuf>,
}

/// Recognize the reserved wire prefixes without resolving any local or remote path.
pub fn is_remote(path: &Path) -> bool {
    path.to_str().is_some_and(|text| {
        ["smb://", "smb3://", "ftp://", "ftps://"]
            .iter()
            .any(|prefix| text.starts_with(prefix))
    })
}

/// Check stored addresses without opening a connection or providing real credentials.
pub(crate) fn valid_reference(path: &Path) -> bool {
    let Some(address) = path.to_str() else {
        return false;
    };
    is_remote(path) && NetworkTrack::request(address, "", "", "restore").is_ok()
}

impl Directory {
    /// Normalize one optional trailing slash and validate the share before retaining a login.
    pub fn new(address: &str, user: &str, password: &str) -> Result<Self, &'static str> {
        let address = address.strip_suffix('/').unwrap_or(address);
        let canonical = format!("{address}/");
        NetworkTrack::request(Self::request_path(&canonical), user, password, "list")?;
        Ok(Self {
            address: canonical,
            login: Arc::new((user.into(), password.into())),
        })
    }

    /// Keep a slash for the FTP root only. Child paths are always literal.
    fn request_path(address: &str) -> &str {
        if address.matches('/').count() == 3 {
            address
        } else {
            address.strip_suffix('/').unwrap_or(address)
        }
    }

    /// Return the current address for the browser, never including the account.
    pub fn address(&self) -> &str {
        &self.address
    }

    /// Move up one component without crossing the share or FTP host.
    pub fn parent(&self) -> Option<Self> {
        let (above, _) = self.address.strip_suffix('/')?.rsplit_once('/')?;
        if !above.contains("://") {
            return None;
        }
        let address = format!("{above}/");
        NetworkTrack::request(
            Self::request_path(&address),
            &self.login.0,
            &self.login.1,
            "list",
        )
        .ok()?;
        Some(Self {
            address,
            login: self.login.clone(),
        })
    }

    /// Return a child directory on the same origin after a listing selection.
    pub fn child(&self, name: &str) -> Result<Self, &'static str> {
        if name.contains('/') || name.is_empty() {
            return Err(INVALID);
        }
        let address = format!("{}{name}", self.address);
        NetworkTrack::request(&address, &self.login.0, &self.login.1, "list")?;
        Ok(Self {
            address: format!("{address}/"),
            login: self.login.clone(),
        })
    }

    /// An explicit reconnect may renew this login, never replace another live account.
    pub(crate) fn same_user(&self, other: &Self) -> bool {
        self.login.0 == other.login.0
    }

    /// Test an exact prefix ending in slash, never just a matching server name.
    pub(crate) fn contains(&self, path: &Path) -> bool {
        path.to_str()
            .is_some_and(|value| value.starts_with(&self.address))
    }

    /// Bind credentials only to a validated descendant of the directory the user opened.
    pub(crate) fn resolve(&self, path: &Path) -> Result<NetworkTrack, &'static str> {
        if !self.contains(path) {
            return Err(INVALID);
        }
        NetworkTrack::new(path.to_str().ok_or(INVALID)?, &self.login.0, &self.login.1)
    }

    /// Preview one child immediately without adding it to the saved queue.
    pub fn play(&self, name: &str) -> Result<NetworkTrack, &'static str> {
        if name.contains('/') {
            return Err(INVALID);
        }
        self.resolve(Path::new(&format!("{}{name}", self.address)))
    }

    /// Add one validated leaf through the same bounded batch as a recursive import.
    pub fn file(&self, name: &str) -> Result<NetworkImport, &'static str> {
        self.play(name)?;
        Ok(NetworkImport {
            folder: self.clone(),
            paths: vec![format!("{}{name}", self.address).into()],
        })
    }

    /// Read one folder. A failed operation never becomes an empty successful listing.
    pub fn list(&self, cancel: &AtomicBool) -> Result<Listing, &'static str> {
        let entries = self.read(false, cancel)?;
        Ok(Listing {
            folder: self.clone(),
            entries,
        })
    }

    /// Expand a subtree in deterministic order and reject the entire batch on overflow.
    pub fn expand(&self, cancel: &AtomicBool) -> Result<NetworkImport, &'static str> {
        let entries = self.read(true, cancel)?;
        if entries.is_empty() {
            return Err("No supported music in this folder");
        }
        let paths: Vec<PathBuf> = entries
            .into_iter()
            .map(|(name, _)| format!("{}{name}", self.address).into())
            .collect();
        validate_selection(&paths)?;
        Ok(NetworkImport {
            folder: self.clone(),
            paths,
        })
    }

    /// Enforce time and allocation limits even if a server stops responding mid-list.
    fn read(
        &self,
        recursive: bool,
        cancel: &AtomicBool,
    ) -> Result<Vec<(String, bool)>, &'static str> {
        if cancel.load(Ordering::Acquire) {
            return Err("Cancelled");
        }
        let mode = if recursive { "tree" } else { "list" };
        let request = NetworkTrack::request(
            Self::request_path(&self.address),
            &self.login.0,
            &self.login.1,
            mode,
        )?;
        let source = Source::start(request).map_err(|_| FAILED)?;
        let end = Instant::now() + Duration::from_secs(if recursive { 45 } else { 12 });
        let mut header = [0; 8];
        source
            .receive_until(&mut header, end, cancel)
            .map_err(|_| FAILED)?;
        let size = u64::from_be_bytes(header);
        if !(2..=10 * 1024 * 1024).contains(&size) {
            return Err(INVALID);
        }
        let mut bytes = vec![0; size as usize];
        source
            .receive_until(&mut bytes, end, cancel)
            .map_err(|_| FAILED)?;
        let entries = serde_json::from_slice(&bytes).map_err(|_| INVALID)?;
        self.validate(entries, recursive)
    }

    /// Revalidate helper output before constructing references or showing untrusted text.
    fn validate(
        &self,
        entries: Vec<(String, bool)>,
        recursive: bool,
    ) -> Result<Vec<(String, bool)>, &'static str> {
        if entries.len() > 16384 {
            return Err(INVALID);
        }
        let mut rows = Vec::new();
        for (name, folder) in entries {
            if (!recursive && name.contains('/'))
                || (recursive && folder)
                || name
                    .chars()
                    .any(|c| matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
            {
                return Err(INVALID);
            }
            if folder {
                self.child(&name)?;
            } else {
                if !crate::media_formats::is_candidate(Path::new(&name)) {
                    continue;
                }
                self.resolve(Path::new(&format!("{}{name}", self.address)))?;
            }
            rows.push((name, folder));
        }
        rows.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        rows.dedup();
        Ok(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Share boundaries, credentials and relative names must never cross an origin.
    #[test]
    fn listing_is_scoped_and_untrusted() {
        let folder = Directory::new("smb://nas/music/", "alice", "secret").unwrap();
        assert!(folder.parent().is_none());
        assert!(Directory::new("smb://nas/music//", "", "").is_err());
        assert!(!folder.same_user(&Directory::new("smb://nas/music", "bob", "secret").unwrap()));
        let child = folder.child("Straße").unwrap();
        assert_eq!(child.parent().unwrap().address(), folder.address());
        assert!(
            folder
                .resolve(Path::new("smb://nas/music2/file.wav"))
                .is_err()
        );
        assert!(
            folder
                .resolve(Path::new("smb://other/music/file.wav"))
                .is_err()
        );
        assert!(
            folder
                .resolve(Path::new("ftp://nas/music/file.wav"))
                .is_err()
        );
        for name in ["..", ".", "a/b", "sub\\dir", "a\n", "a:b", "a%", ""] {
            assert!(folder.child(name).is_err());
        }
        for name in [
            "../file.wav",
            "data\n.wav",
            "a\\file.wav",
            "a\u{202e}.wav",
            "/bad.wav",
        ] {
            assert!(folder.validate(vec![(name.into(), false)], true).is_err());
        }
        let ftp = Directory::new("ftp://server", "", "").unwrap();
        assert!(ftp.parent().is_none());
        assert_eq!(
            ftp.child("music").unwrap().parent().unwrap().address(),
            "ftp://server/"
        );
        assert!(folder.expand(&AtomicBool::new(true)).is_err());
        assert!(
            folder
                .validate(vec![("a".into(), true); 16385], false)
                .is_err()
        );
        assert!(Directory::new("smb://nas", "", "").is_err());
        assert!(Directory::new("smb://nas/IPC$", "", "").is_err());
        assert!(Directory::new("ftp://nas/", "user", "password").is_err());
    }

    /// Only media files are eligible. Duplicate entries cannot inflate an import.
    #[test]
    fn imported_references_are_validated_without_authentication() {
        let folder = Directory::new("smb3://nas/music", "user", "password").unwrap();
        let rows = folder
            .validate(
                vec![
                    ("z.flac".into(), false),
                    ("z.flac".into(), false),
                    ("a".into(), true),
                    ("list.m3u".into(), false),
                ],
                false,
            )
            .unwrap();
        assert_eq!(rows, vec![("a".into(), true), ("z.flac".into(), false)]);
        let batch = folder.file("Știință.mp3").unwrap();
        assert_eq!(
            batch.paths[0].to_str(),
            Some("smb3://nas/music/Știință.mp3")
        );
        assert!(valid_reference(&batch.paths[0]));
        assert!(!valid_reference(Path::new(
            "smb://user:pass@nas/music/a.mp3"
        )));
        assert!(crate::platform::open_media(&batch.paths[0], true).is_err());
    }
}
