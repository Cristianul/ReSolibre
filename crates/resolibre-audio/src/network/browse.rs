//! Explicit, read-only remote references. Server roots are navigation-only for SMB and Jellyfin.

#[path = "catalog.rs"]
pub mod catalog;

use super::{NetworkTrack, Source};
use crate::session::{
    MAX_SCAN_BYTES, MAX_SCAN_ENTRIES, MAX_SELECTION_BYTES, PATH_LIMIT, TRACK_LIMIT,
    validate_selection,
};
use resolibre_core::queue::MAX_QUEUE_ITEMS;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use std::time::{Duration, Instant};

const INVALID: &str = "Invalid network folder entry";
const FAILED: &str = "Cannot list this folder. Check access, address and server support.";

#[derive(Clone)]
pub struct Directory {
    address: Arc<str>,
    login: Arc<(String, String)>,
    jellyfin: Arc<std::sync::OnceLock<String>>,
}

pub struct Listing {
    pub folder: Directory,
    pub entries: Vec<(String, bool)>,
}

pub struct NetworkImport {
    pub(crate) start: Option<Arc<catalog::Preview>>,
    pub(crate) folder: Directory,
    pub(crate) paths: Vec<PathBuf>,
}

/// Recognize the reserved wire prefixes without resolving any local or remote path.
pub fn is_remote(path: &Path) -> bool {
    path.to_str().is_some_and(|text| {
        [
            "smb://",
            "smb3://",
            "ftp://",
            "ftps://",
            "sftp://",
            "jellyfin://",
            "jellyfin+http://",
        ]
        .iter()
        .any(|prefix| text.starts_with(prefix))
    })
}

/// Use the same navigation-only boundary for live and remembered locations.
pub fn is_server_root(address: &str) -> bool {
    (address.starts_with("smb://") || address.starts_with("smb3://") || super::is_jellyfin(address))
        && address.matches('/').count() == 3
}

/// Check stored addresses without opening a connection or providing real credentials.
pub(crate) fn valid_reference(path: &Path) -> bool {
    let Some(address) = path.to_str() else {
        return false;
    };
    is_remote(path) && NetworkTrack::request(address, "", "", "restore").is_ok()
}

impl Directory {
    /// Normalize one optional trailing slash and validate the destination before retaining a login.
    pub fn new(address: &str, user: &str, password: &str) -> Result<Self, &'static str> {
        if address.ends_with("//") {
            return Err(INVALID);
        }
        let address = address.strip_suffix('/').unwrap_or(address);
        let canonical = format!("{address}/");
        NetworkTrack::request(Self::request_path(&canonical), user, password, "list")?;
        Ok(Self {
            address: canonical.into(),
            login: Arc::new((user.into(), password.into())),
            jellyfin: Default::default(),
        })
    }

    /// Keep a slash for a host root only. Child paths are always literal.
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

    /// Select a share or music library before importing or reconnecting.
    pub fn is_server(&self) -> bool {
        is_server_root(&self.address)
    }

    /// Move up one component without leaving the selected host.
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
            address: address.into(),
            login: self.login.clone(),
            jellyfin: self.jellyfin.clone(),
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
            address: format!("{address}/").into(),
            login: self.login.clone(),
            jellyfin: self.jellyfin.clone(),
        })
    }

    /// Only the profile stores this opaque label key. It carries no playback authority.
    pub(crate) fn label_key(&self, path: &Path) -> [u8; 32] {
        resolibre_storage::metadata::network_reference(
            path.to_str().unwrap_or_default(),
            &self.login.0,
        )
    }

    /// An explicit reconnect may renew this login, never replace another live account.
    pub(crate) fn same_user(&self, other: &Self) -> bool {
        self.login.0 == other.login.0
    }

    /// Detect a fresh login for the same user when reusing a queued song.
    pub(crate) fn same_session(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.jellyfin, &other.jellyfin)
    }

    /// Test an exact prefix ending in slash, never just a matching server name.
    pub(crate) fn contains(&self, path: &Path) -> bool {
        !self.is_server()
            && path
                .to_str()
                .is_some_and(|value| value.starts_with(self.address.as_ref()))
    }

    /// Reuse a single authenticated session across this login's independent readers.
    fn authenticated(&self, address: &str, mode: &str) -> Result<NetworkTrack, &'static str> {
        NetworkTrack::with_session(
            address,
            &self.login.0,
            &self.login.1,
            mode,
            self.jellyfin.get().map(String::as_str),
        )
    }

    /// Bind credentials only to a validated descendant of the directory the user opened.
    pub(crate) fn resolve(&self, path: &Path) -> Result<NetworkTrack, &'static str> {
        if !self.contains(path) {
            return Err(INVALID);
        }
        self.authenticated(path.to_str().ok_or(INVALID)?, "play")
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
        self.files(&[name.to_owned()])
    }

    /// Import only literal leaf names, all bound to this directory's original login.
    pub fn files(&self, names: &[String]) -> Result<NetworkImport, &'static str> {
        if names.len() > resolibre_core::queue::MAX_QUEUE_ITEMS {
            return Err(crate::session::TRACK_LIMIT);
        }
        let mut paths = Vec::with_capacity(names.len());
        for name in names {
            self.play(name)?;
            paths.push(format!("{}{name}", self.address).into());
        }
        validate_selection(&paths)?;
        Ok(NetworkImport {
            start: None,
            folder: self.clone(),
            paths,
        })
    }

    /// Read one folder. A failed operation never becomes an empty successful listing.
    pub fn list(&self, cancel: &AtomicBool) -> Result<Listing, &'static str> {
        let entries = self.read(false, cancel, &AtomicUsize::new(0))?;
        Ok(Listing {
            folder: self.clone(),
            entries,
        })
    }

    /// Expand a subtree in deterministic order and reject the entire batch on overflow.
    pub fn expand(&self, cancel: &AtomicBool) -> Result<NetworkImport, &'static str> {
        self.expand_with_progress(cancel, &AtomicUsize::new(0))
    }

    /// Publish only validated track counts while keeping the result private until completion.
    pub fn expand_with_progress(
        &self,
        cancel: &AtomicBool,
        found: &AtomicUsize,
    ) -> Result<NetworkImport, &'static str> {
        if self.is_server() {
            return Err("Choose a shared folder or music library first");
        }
        let entries = self.read(true, cancel, found)?;
        if entries.is_empty() {
            return Err("No supported music in this folder");
        }
        let paths: Vec<PathBuf> = entries
            .into_iter()
            .map(|(name, _)| format!("{}{name}", self.address).into())
            .collect();
        validate_selection(&paths)?;
        Ok(NetworkImport {
            start: None,
            folder: self.clone(),
            paths,
        })
    }

    /// Enforce time and allocation limits even if a server stops responding mid-list.
    fn read(
        &self,
        recursive: bool,
        cancel: &AtomicBool,
        found: &AtomicUsize,
    ) -> Result<Vec<(String, bool)>, &'static str> {
        if cancel.load(Ordering::Acquire) {
            return Err("Cancelled");
        }
        let mode = if recursive { "tree" } else { "list" };
        let request = self.authenticated(Self::request_path(&self.address), mode)?;
        let jellyfin = super::is_jellyfin(&self.address);
        let failure = if jellyfin {
            "Jellyfin failed. Check transport, port, login and library access."
        } else if self.is_server() {
            "Cannot list shares. Check login or enter server/share."
        } else if self.address.starts_with("sftp://") {
            "SFTP failed. Check the SSH known_hosts entry, login and path."
        } else {
            FAILED
        };
        let source = Source::start(request).map_err(|_| failure)?;
        let end = Instant::now() + Duration::from_secs(if recursive { 600 } else { 12 });
        if jellyfin {
            // Keep the private session outside listing data and saved paths.
            let deadline = end.min(Instant::now() + Duration::from_secs(12));
            let mut size = [0; 2];
            source
                .receive_until(&mut size, deadline, cancel)
                .map_err(|_| failure)?;
            let length = usize::from(u16::from_be_bytes(size));
            if !(33..=544).contains(&length) {
                return Err(failure);
            }
            let mut session = vec![0; length];
            source
                .receive_until(&mut session, deadline, cancel)
                .map_err(|_| failure)?;
            let _ = self
                .jellyfin
                .set(String::from_utf8(session).map_err(|_| failure)?);
        }
        let mut scan = Scan::default();
        loop {
            let deadline = end.min(Instant::now() + Duration::from_secs(20));
            let receive = |bytes: &mut [u8]| {
                source
                    .receive_until(bytes, deadline, cancel)
                    .map_err(|error| match error.kind() {
                        std::io::ErrorKind::TimedOut => {
                            "Folder scan timed out. Check the connection."
                        }
                        std::io::ErrorKind::Interrupted => "Cancelled",
                        _ => failure,
                    })
            };
            let mut header = [0; 8];
            receive(&mut header)?;
            let size = u64::from_be_bytes(header);
            if size == 0 {
                break;
            }
            if size == 1 {
                return Err("Folder scan limit reached. Choose a smaller folder.");
            }
            // One page contains at most 128 names of up to 4096 bytes plus JSON escaping.
            if size > 2 * 1024 * 1024 {
                return Err(INVALID);
            }
            let mut bytes = vec![0; size as usize];
            receive(&mut bytes)?;
            let entries: Vec<(String, bool)> =
                serde_json::from_slice(&bytes).map_err(|_| INVALID)?;
            scan.add(self, entries, recursive)?;
            found.store(scan.rows.len(), Ordering::Relaxed);
        }
        let mut rows: Vec<_> = scan.rows.into_iter().collect();
        if !recursive {
            rows.sort_by_key(|(_, folder)| !folder);
        }
        Ok(rows)
    }

    /// Revalidate helper output before constructing references or showing untrusted text.
    fn validate(
        &self,
        entries: Vec<(String, bool)>,
        recursive: bool,
    ) -> Result<Vec<(String, bool)>, &'static str> {
        if entries.len() > 128 {
            return Err(INVALID);
        }
        let mut rows = Vec::new();
        for (name, folder) in entries {
            if (self.is_server() && (!folder || name.ends_with('$')))
                || (!recursive && name.contains('/'))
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
                let path = format!("{}{name}", self.address);
                if !valid_reference(Path::new(&path)) {
                    return Err(INVALID);
                }
            }
            rows.push((name, folder));
        }

        rows.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        rows.dedup();
        Ok(rows)
    }
}

#[derive(Default)]
struct Scan {
    rows: BTreeSet<(String, bool)>,
    entries: usize,
    bytes: usize,
    selected: usize,
}

impl Scan {
    /// Count all helper output, including duplicate or unsupported names, against scan budgets.
    fn add(
        &mut self,
        root: &Directory,
        page: Vec<(String, bool)>,
        recursive: bool,
    ) -> Result<(), &'static str> {
        self.entries += page.len().max(1);
        self.bytes += page.iter().map(|(name, _)| name.len()).sum::<usize>();
        if self.entries > MAX_SCAN_ENTRIES || self.bytes > MAX_SCAN_BYTES {
            return Err(INVALID);
        }
        for entry in root.validate(page, recursive)? {
            let length = root.address.len() + entry.0.len();
            if !self.rows.insert(entry) {
                continue;
            }
            if recursive {
                if self.rows.len() > MAX_QUEUE_ITEMS {
                    return Err(TRACK_LIMIT);
                }
                self.selected += length;
                if self.selected > MAX_SELECTION_BYTES {
                    return Err(PATH_LIMIT);
                }
            } else if self.rows.len() > MAX_QUEUE_ITEMS {
                return Err("Too many entries to display in one folder");
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Share boundaries, credentials and relative names must never cross an origin.
    #[test]
    fn listing_is_scoped_and_untrusted() {
        let folder = Directory::new("smb://nas/music/", "alice", "secret").unwrap();
        let server = folder.parent().unwrap();
        assert!(server.is_server() && server.parent().is_none());
        assert_eq!(server.child("music").unwrap().address(), folder.address());
        assert!(!server.contains(Path::new("smb://nas/music/file.wav")));
        assert!(
            server
                .validate(vec![("file.wav".into(), false)], false)
                .is_err()
        );
        assert!(server.validate(vec![("IPC$".into(), true)], false).is_err());
        assert!(server.expand(&AtomicBool::new(false)).is_err());
        let files = folder
            .files(&["song.wav".into(), "two.flac".into()])
            .unwrap();
        assert_eq!(files.paths.len(), 2);
        assert!(
            folder
                .files(&["song.wav".into(), "other/two.flac".into()])
                .is_err()
        );
        assert!(folder.files(&[]).is_err());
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
                .validate(vec![("a".into(), true); 129], false)
                .is_err()
        );
        assert!(Directory::new("smb://nas", "", "").unwrap().is_server());
        assert!(Directory::new("smb://nas/IPC$", "", "").is_err());
        assert!(Directory::new("ftp://nas/", "user", "password").is_err());
    }

    /// Full addresses count once across pages. Later pages still require full validation.
    #[test]
    fn scan_checks_each_page_and_counts_the_root_in_the_path_budget() {
        let folder = Directory::new("smb://nas/music", "", "").unwrap();
        let page = vec![("disc/a.flac".to_owned(), false)];
        let mut scan = Scan {
            selected: MAX_SELECTION_BYTES - "smb://nas/music/disc/a.flac".len(),
            ..Scan::default()
        };
        scan.add(&folder, page.clone(), true).unwrap();
        scan.add(&folder, page, true).unwrap();
        assert_eq!(scan.selected, MAX_SELECTION_BYTES);
        assert_eq!(scan.rows.len(), 1);
        assert_eq!(scan.entries, 2);
        assert_eq!(
            scan.add(&folder, vec![("../b.flac".into(), false)], true),
            Err(INVALID)
        );
        assert_eq!(
            scan.add(&folder, vec![("b.flac".into(), false)], true),
            Err(PATH_LIMIT)
        );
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
