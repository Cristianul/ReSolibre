//! Local shortcuts only. Never probe a drive or contact a share to populate the sidebar.

use std::path::{Path, PathBuf};

/// Put the user's home first, followed by mounted locations without duplicates.
pub(super) fn locations() -> Vec<PathBuf> {
    let mut places = Vec::new();
    if let Some(home) = std::env::home_dir() {
        add(&mut places, home);
    }
    volumes(&mut places);
    places
}

/// Only expose paths that can round-trip through the editor without ambiguity.
fn add(places: &mut Vec<PathBuf>, path: PathBuf) {
    if places.len() < 128
        && path
            .to_str()
            .is_some_and(|text| crate::file_import::scan::local_path(text).is_ok())
        && !places.contains(&path)
    {
        places.push(path);
    }
}

/// Read drive letters, including mapped shares, without opening their roots.
#[cfg(windows)]
fn volumes(places: &mut Vec<PathBuf>) {
    // SAFETY: this parameterless query returns a bit mask and retains no references.
    let mask = unsafe { windows_sys::Win32::Storage::FileSystem::GetLogicalDrives() };
    for letter in b'A'..=b'Z' {
        if mask & (1 << (letter - b'A')) != 0 {
            add(places, PathBuf::from(format!("{}:\\", char::from(letter))));
        }
    }
}

/// Include FUSE mount roots (including KIO and GVfs), even outside conventional mount points.
#[cfg(target_os = "linux")]
fn volumes(places: &mut Vec<PathBuf>) {
    use std::io::{BufRead, BufReader, Read};

    add(places, PathBuf::from("/"));
    let Ok(file) = std::fs::File::open("/proc/self/mountinfo") else {
        return;
    };
    for line in BufReader::new(file.take(1024 * 1024))
        .lines()
        .map_while(Result::ok)
    {
        if let Some(mount) = mount_point(&line) {
            add(places, mount);
        }
    }
}

/// Decode the mount point alone. Server addresses, account names and options stay private.
#[cfg(target_os = "linux")]
fn mount_point(line: &str) -> Option<PathBuf> {
    let (fields, backing) = line.split_once(" - ")?;
    let kind = backing.split_whitespace().next()?;
    let encoded = fields.split_whitespace().nth(4)?;
    let path = PathBuf::from(encoded.replace(r"\040", " ").replace(r"\134", "\\"));
    let shared = matches!(
        kind,
        "cifs"
            | "smb3"
            | "nfs"
            | "nfs4"
            | "9p"
            | "fuse.sshfs"
            | "fuse.kio-fuse"
            | "fuse.gvfsd-fuse"
            | "fuse.rclone"
            | "fuse.curlftpfs"
    );
    if shared
        || ["/run/media", "/media", "/mnt"]
            .iter()
            .any(|root| path.starts_with(root))
    {
        return Some(path);
    }
    None
}

/// Other Unix hosts can navigate from the filesystem root.
#[cfg(not(any(windows, target_os = "linux")))]
fn volumes(places: &mut Vec<PathBuf>) {
    add(places, PathBuf::from("/"));
}

/// Give the home directory a familiar name and keep nested mount points distinguishable.
pub(super) fn label(path: &Path) -> String {
    if std::env::home_dir().as_deref() == Some(path) {
        return "Home".into();
    }
    if path == Path::new("/") {
        return "File system".into();
    }
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    /// Sidebar discovery never interprets mount credentials or a source as a path.
    #[test]
    fn mounted_shares_use_the_local_target_only() {
        for kind in [
            "cifs",
            "smb3",
            "fuse.sshfs",
            "fuse.kio-fuse",
            "fuse.gvfsd-fuse",
        ] {
            let line = format!(r"10 2 0:1 / /vol/Music\040NAS rw - {kind} private rw");
            assert_eq!(mount_point(&line), Some("/vol/Music NAS".into()));
        }
        assert!(mount_point("10 2 0:1 / /sys rw - sysfs sysfs rw").is_none());
        assert!(mount_point("10 2 0:1 / /run/doc rw - fuse.portal portal rw").is_none());
        assert!(mount_point("broken").is_none());
    }
}
