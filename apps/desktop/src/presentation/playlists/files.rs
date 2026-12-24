//! Bounded, UTF-8 extended M3U files. Only ReSolibre-owned documents are editable.
use crate::{PlaylistMembership, profile_files, profile_storage};
use resolibre_audio::session::{MAX_SELECTION_BYTES, SavedSession};
use resolibre_core::queue::MAX_QUEUE_ITEMS;
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const SETTING: &str = "playlist-folder.txt";
const HEADER: &str = "#EXTM3U\n#RESOLIBRE:1\n";
const LOCK_MARKER: &str = "#RESOLIBRE:LOCKED\n";
const LOCKED: &str = "Playlist locked. Unlock it first";
const CHANGED: &str = "Playlist changed. Reopen Playlists";
const INVALID: &str = "Invalid ReSolibre playlist";
const LIMIT: &str = "Playlist selection too large";
const LOCATION: &str = "Choose an existing absolute folder";
const MAX_LISTS: usize = 128;

/// Retain a small version check for actions targeting an entire displayed file.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct FileState {
    pub locked: bool,
    length: u64,
    modified: std::time::SystemTime,
}

#[derive(Default)]
pub(super) struct Catalog {
    pub folder: PathBuf,
    pub names: Vec<String>,
    pub states: HashMap<String, FileState>,
    pub membership: HashMap<String, PlaylistMembership>,
}

/// Inspect only the bounded header for the dropdown, even for large playlists.
fn file_state(folder: &Path, name: &str) -> Result<FileState, &'static str> {
    if !valid_name(name) || !profile_storage::check_directory(folder)? {
        return Err(INVALID);
    }
    let file = profile_files::options()
        .read(true)
        .open(folder.join(format!("{name}.m3u8")))
        .map_err(|_| INVALID)?;
    if !profile_files::regular(&file).map_err(|_| INVALID)? {
        return Err(INVALID);
    }
    let metadata = file.metadata().map_err(|_| INVALID)?;
    let mut prefix = Vec::new();
    file.take((HEADER.len() + LOCK_MARKER.len()) as u64)
        .read_to_end(&mut prefix)
        .map_err(|_| INVALID)?;
    let body = prefix.strip_prefix(HEADER.as_bytes()).ok_or(INVALID)?;
    Ok(FileState {
        locked: body.starts_with(LOCK_MARKER.as_bytes()),
        length: metadata.len(),
        modified: metadata.modified().map_err(|_| INVALID)?,
    })
}

/// Resolve a private default or a user-selected existing location without following folder links.
pub(super) fn scan(profile: &Path, change: Option<&str>) -> Result<Catalog, &'static str> {
    profile_storage::ensure_directory(profile)?;
    let saved = if let Some(value) = change {
        value.to_owned()
    } else {
        String::from_utf8(profile_storage::read(profile, SETTING, 4096)?.unwrap_or_default())
            .map_err(|_| LOCATION)?
    };
    let default = profile.join("Playlists");
    let folder = if saved.is_empty() || Path::new(&saved) == default {
        profile_storage::ensure_directory(&default)?;
        default
    } else {
        let path = PathBuf::from(&saved);
        if !path.is_absolute()
            || saved.len() > 4096
            || saved.chars().any(char::is_control)
            || saved.starts_with("//")
            || saved.starts_with(r"\\")
            || path == profile
            || !profile_storage::check_directory(&path)?
        {
            return Err(LOCATION);
        }
        path
    };
    let mut names = Vec::new();
    for (index, item) in folder.read_dir().map_err(|_| LOCATION)?.enumerate() {
        if index >= 4096 {
            return Err("Too many files in playlist folder");
        }
        let entry = item.map_err(|_| LOCATION)?;
        let file = entry.file_name();
        let Some(name) = file.to_str().and_then(|s| s.strip_suffix(".m3u8")) else {
            continue;
        };
        if !entry.file_type().map_err(|_| LOCATION)?.is_file() || !valid_name(name) {
            continue;
        }
        if names.len() >= MAX_LISTS {
            return Err("Too many playlists");
        }
        names.push(name.to_owned());
    }
    names.sort_by_key(|name| name.to_lowercase());
    let mut states = HashMap::new();
    for name in &names {
        if let Ok(state) = file_state(&folder, name) {
            states.insert(name.clone(), state);
        }
    }
    if change.is_some() {
        profile_storage::write(profile, SETTING, saved.as_bytes())?;
    }
    Ok(Catalog {
        folder,
        names,
        states,
        ..Default::default()
    })
}

/// Restrict user names to one portable filename component including on Windows.
fn valid_name(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim()
        .to_uppercase();
    !name.is_empty()
        && name.len() <= 120
        && name.trim() == name
        && !name.starts_with('.')
        && !name.ends_with('.')
        && !name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
        && !name.chars().any(char::is_control)
        && !matches!(stem.as_str(), "CON" | "AUX" | "NUL" | "PRN")
        && !stem
            .strip_prefix("COM")
            .or_else(|| stem.strip_prefix("LPT"))
            .is_some_and(|suffix| suffix.len() == 1 && suffix.parse::<u8>().is_ok())
}

/// Reject line injection, URL credentials, nested playlists and non-media local paths.
fn validate(paths: Arc<[PathBuf]>) -> Result<Arc<[PathBuf]>, &'static str> {
    for path in paths.iter() {
        let text = path.to_str().ok_or("Playlist paths must be UTF-8")?;
        if text.chars().any(char::is_control)
            || text.starts_with("//")
            || text.starts_with(r"\\")
            || !resolibre_audio::media_formats::is_candidate(path)
        {
            return Err(INVALID);
        }
    }
    let saved = SavedSession {
        paths,
        ..Default::default()
    };
    saved.validate()?;
    Ok(saved.paths)
}

/// Read in check order with one aggregate byte and occurrence budget.
pub(super) fn load(catalog: &Catalog, names: &[String]) -> Result<Arc<[PathBuf]>, &'static str> {
    read_lists(catalog, names, true)
}

/// Validate the lock in the actual file being edited, independently of the displayed snapshot.
fn read_lists(
    catalog: &Catalog,
    names: &[String],
    allow_locked: bool,
) -> Result<Arc<[PathBuf]>, &'static str> {
    let mut paths = Vec::new();
    let mut remaining =
        MAX_SELECTION_BYTES + MAX_QUEUE_ITEMS + MAX_LISTS * (HEADER.len() + LOCK_MARKER.len());
    for name in names {
        if !catalog.names.contains(name) || !valid_name(name) {
            return Err("Playlist unavailable");
        }
        let data =
            profile_storage::read(&catalog.folder, &format!("{name}.m3u8"), remaining as u64)?
                .ok_or("Playlist missing")?;
        remaining -= data.len();
        let body = std::str::from_utf8(&data)
            .ok()
            .and_then(|s| s.strip_prefix(HEADER))
            .ok_or(INVALID)?;
        let body = match body.strip_prefix(LOCK_MARKER) {
            Some(_) if !allow_locked => return Err(LOCKED),
            Some(rest) => rest,
            None => body,
        };
        for line in body.lines() {
            if paths.len() >= MAX_QUEUE_ITEMS || line.len() > 4096 {
                return Err(LIMIT);
            }
            paths.push(PathBuf::from(line));
        }
    }
    validate(paths.into())
}

/// Require the same valid, regular playlist the user saw before a whole-file operation.
fn checked_playlist(
    catalog: &Catalog,
    name: &str,
    expected: FileState,
) -> Result<Arc<[PathBuf]>, &'static str> {
    if catalog.states.get(name) != Some(&expected) {
        return Err(CHANGED);
    }
    let paths = load(catalog, &[name.to_owned()])?;
    if file_state(&catalog.folder, name)? != expected {
        return Err(CHANGED);
    }
    Ok(paths)
}

/// Store the lock as an M3U comment in the same atomic transaction as the references.
pub(super) fn set_locked(
    catalog: &mut Catalog,
    name: &str,
    expected: FileState,
    locked: bool,
) -> Result<(), &'static str> {
    if locked == expected.locked {
        return Err(CHANGED);
    }
    let paths = checked_playlist(catalog, name, expected)?;
    let mut document = encode(paths.to_vec())?;
    if locked {
        document.insert_str(HEADER.len(), LOCK_MARKER);
    }
    profile_storage::write(
        &catalog.folder,
        &format!("{name}.m3u8"),
        document.as_bytes(),
    )?;
    catalog
        .states
        .insert(name.to_owned(), file_state(&catalog.folder, name)?);
    Ok(())
}

/// Unlink only the confirmed playlist document. Never follow or remove its media references.
pub(super) fn delete(
    catalog: &mut Catalog,
    name: &str,
    expected: FileState,
) -> Result<(), &'static str> {
    if expected.locked {
        return Err(LOCKED);
    }
    checked_playlist(catalog, name, expected)?;
    std::fs::remove_file(catalog.folder.join(format!("{name}.m3u8")))
        .map_err(|_| "Cannot delete playlist")?;
    catalog.names.retain(|entry| entry != name);
    catalog.states.remove(name);
    profile_files::sync_directory(&catalog.folder).map_err(|_| "Cannot flush playlist folder")
}

/// Inspect one bounded file at a time. Broken lists must never appear safe to append to.
pub(super) fn inspect(catalog: &mut Catalog, selection: &[PathBuf]) {
    let selected: HashSet<_> = selection.iter().map(|path| path.as_os_str()).collect();
    for name in &catalog.names {
        let membership = match load(catalog, std::slice::from_ref(name)) {
            Ok(paths) => {
                let found: HashSet<_> = paths
                    .iter()
                    .map(|path| path.as_os_str())
                    .filter(|path| selected.contains(path))
                    .collect();
                if found.is_empty() {
                    PlaylistMembership::Absent
                } else if found.len() == selected.len() {
                    PlaylistMembership::Complete
                } else {
                    PlaylistMembership::Partial
                }
            }
            Err(_) => PlaylistMembership::Unavailable,
        };
        catalog.membership.insert(name.clone(), membership);
    }
}

/// Remove every confirmed reference while retaining the order and repeats of other tracks.
pub(super) fn remove(
    catalog: &Catalog,
    name: String,
    selection: Vec<PathBuf>,
) -> Result<(), &'static str> {
    let mut pending: HashSet<_> = selection.iter().map(|path| path.as_os_str()).collect();
    if pending.is_empty() {
        return Err("Select tracks first");
    }
    let previous = read_lists(catalog, std::slice::from_ref(&name), false)?;
    let selected = pending.clone();
    let mut kept = Vec::new();
    for path in previous.iter() {
        if selected.contains(path.as_os_str()) {
            pending.remove(path.as_os_str());
        } else {
            kept.push(path.clone());
        }
    }
    if !pending.is_empty() {
        return Err("Playlist changed. Reopen the menu");
    }
    let document = encode(kept)?;
    profile_storage::write(
        &catalog.folder,
        &format!("{name}.m3u8"),
        document.as_bytes(),
    )
}

/// Validate the complete edit before writing anything.
fn encode(paths: Vec<PathBuf>) -> Result<String, &'static str> {
    let mut document = String::from(HEADER);
    for path in validate(paths.into())?.iter() {
        document.push_str(path.to_str().ok_or(INVALID)?);
        document.push('\n');
    }
    Ok(document)
}

/// Append only missing references, including when a file changed after the menu opened.
pub(super) fn save(
    catalog: &mut Catalog,
    name: String,
    create: bool,
    additions: Vec<PathBuf>,
) -> Result<(), &'static str> {
    if !valid_name(&name) {
        return Err("Invalid playlist name");
    }
    let file = format!("{name}.m3u8");
    let mut paths = if create {
        if catalog.names.len() >= MAX_LISTS {
            return Err("Too many playlists");
        }
        if catalog
            .names
            .iter()
            .any(|other| other.to_lowercase() == name.to_lowercase())
            || catalog
                .folder
                .join(&file)
                .try_exists()
                .map_err(|_| INVALID)?
        {
            return Err("Playlist already exists");
        }
        Vec::new()
    } else {
        if additions.is_empty() {
            return Err("Select tracks first");
        }
        read_lists(catalog, std::slice::from_ref(&name), false)?.to_vec()
    };
    let mut known: HashSet<_> = paths.iter().map(|path| path.as_os_str()).collect();
    let missing: Vec<_> = additions
        .iter()
        .filter(|path| known.insert(path.as_os_str()))
        .cloned()
        .collect();
    if !create && missing.is_empty() {
        return Err("Already in playlist. Reopen the menu");
    }
    paths.extend(missing);
    let document = encode(paths)?;
    if create {
        profile_storage::create(&catalog.folder, &file, document.as_bytes())?;
        catalog.names.push(name.clone());
    } else {
        profile_storage::write(&catalog.folder, &file, document.as_bytes())?;
    }
    catalog
        .states
        .insert(name.clone(), file_state(&catalog.folder, &name)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// Reopening preserves protection and playback. Stale menus cannot bypass it.
    #[test]
    fn playlist_lock_survives_reload_and_protects_every_edit() {
        let root = tempfile::tempdir().unwrap();
        let music = root.path().join("song.flac");
        fs::write(&music, b"untouched").unwrap();
        let mut catalog = scan(root.path(), None).unwrap();
        let name = "Mix".to_owned();
        save(&mut catalog, name.clone(), true, vec![music.clone()]).unwrap();
        let path = catalog.folder.join("Mix.m3u8");
        let unlocked = catalog.states[&name];
        let mut stale = scan(root.path(), None).unwrap();
        set_locked(&mut catalog, &name, unlocked, true).unwrap();
        let original = fs::read(&path).unwrap();

        let mut reopened = scan(root.path(), None).unwrap();
        let locked = reopened.states[&name];
        assert!(locked.locked);
        assert_eq!(
            load(&reopened, &reopened.names).unwrap().as_ref(),
            std::slice::from_ref(&music)
        );
        inspect(&mut reopened, std::slice::from_ref(&music));
        assert_eq!(reopened.membership[&name], PlaylistMembership::Complete);
        let other = root.path().join("other.flac");
        assert_eq!(
            save(&mut stale, name.clone(), false, vec![other]),
            Err(LOCKED)
        );
        assert_eq!(
            remove(&stale, name.clone(), vec![music.clone()]),
            Err(LOCKED)
        );
        assert!(delete(&mut stale, &name, unlocked).is_err());
        assert_eq!(delete(&mut reopened, &name, locked), Err(LOCKED));
        assert_eq!(fs::read(&path).unwrap(), original);

        set_locked(&mut reopened, &name, locked, false).unwrap();
        let current = reopened.states[&name];
        assert!(!current.locked);
        delete(&mut reopened, &name, current).unwrap();
        assert!(!path.exists());
        assert!(reopened.names.is_empty());
        assert_eq!(fs::read(&music).unwrap(), b"untouched");
    }

    /// Reject replacement, corrupt bodies and links even when the displayed name still matches.
    #[test]
    fn playlist_delete_rechecks_the_document() {
        let root = tempfile::tempdir().unwrap();
        let mut catalog = scan(root.path(), None).unwrap();
        save(&mut catalog, "Mix".into(), true, vec![]).unwrap();
        let path = catalog.folder.join("Mix.m3u8");
        let before = catalog.states["Mix"];
        fs::write(&path, encode(vec![root.path().join("new.mp3")]).unwrap()).unwrap();
        assert!(delete(&mut catalog, "Mix", before).is_err());
        assert!(path.exists());
        fs::write(&path, format!("{HEADER}../outside.mp3\n")).unwrap();
        let mut catalog = scan(root.path(), None).unwrap();
        let invalid = catalog.states["Mix"];
        assert!(delete(&mut catalog, "Mix", invalid).is_err());
        assert!(set_locked(&mut catalog, "Mix", invalid, true).is_err());
        assert!(path.exists());
        #[cfg(unix)]
        {
            let other = root.path().join("other.m3u8");
            fs::write(&other, HEADER).unwrap();
            fs::remove_file(&path).unwrap();
            std::os::unix::fs::symlink(&other, &path).unwrap();
            assert!(delete(&mut catalog, "Mix", invalid).is_err());
            assert!(path.is_symlink() && other.exists());
        }
    }

    /// Recheck membership at write time and keep unrelated repeats intact.
    #[test]
    fn membership_edits_validate_the_latest_playlist() {
        let root = tempfile::tempdir().unwrap();
        let mut catalog = scan(root.path(), None).unwrap();
        let name = "Mix".to_owned();
        let first = root.path().join("first.flac");
        let second = PathBuf::from("smb://nas/share/first.flac");
        let selection = vec![first.clone(), second.clone()];
        save(
            &mut catalog,
            name.clone(),
            true,
            vec![first.clone(), first.clone()],
        )
        .unwrap();
        let target = catalog.folder.join("Mix.m3u8");
        let original = fs::read(&target).unwrap();
        assert_eq!(load(&catalog, &catalog.names).unwrap().len(), 1);
        assert!(save(&mut catalog, name.clone(), false, vec![first.clone()]).is_err());
        assert!(remove(&catalog, name.clone(), selection.clone()).is_err());
        assert_eq!(fs::read(&target).unwrap(), original);
        inspect(&mut catalog, &selection);
        assert_eq!(catalog.membership[&name], PlaylistMembership::Partial);

        let repeated = vec![second.clone(), first.clone(), second.clone(), first.clone()];
        fs::write(&target, encode(repeated).unwrap()).unwrap();
        inspect(&mut catalog, &selection);
        assert_eq!(catalog.membership[&name], PlaylistMembership::Complete);
        remove(&catalog, name.clone(), vec![first]).unwrap();
        assert_eq!(
            load(&catalog, &catalog.names).unwrap().as_ref(),
            &[second.clone(), second.clone()]
        );
        remove(&catalog, name.clone(), vec![second]).unwrap();
        assert_eq!(fs::read(&target).unwrap(), HEADER.as_bytes());
        fs::write(&target, b"foreign").unwrap();
        inspect(&mut catalog, &selection);
        assert_eq!(catalog.membership[&name], PlaylistMembership::Unavailable);
        assert!(remove(&catalog, name, selection).is_err());
        assert_eq!(fs::read(target).unwrap(), b"foreign");
    }

    /// Reject untrusted file contents, filename traversal and collisions without modifying originals.
    #[test]
    fn playlist_files_are_bounded_and_scoped_to_the_chosen_folder() {
        let root = std::env::temp_dir().join(format!("resolibre-m3u8-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let profile = root.join("profile");
        let mut catalog = scan(&profile, None).unwrap();
        for name in ["..", "../outside", "CON", "a/b", "one\ntwo", "c:bad"] {
            assert!(save(&mut catalog, name.into(), true, vec![]).is_err());
        }
        let song = root.join("song.flac");
        save(&mut catalog, "First".into(), true, vec![song.clone()]).unwrap();
        assert!(save(&mut catalog, "first".into(), true, vec![]).is_err());
        let target = catalog.folder.join("First.m3u8");
        let original = fs::read(&target).unwrap();
        for path in [
            "smb://user:pw@nas/share/song.mp3",
            "https://nas/song.mp3",
            "relative.mp3",
            "/tmp/nested.m3u8",
            "/tmp/a\nb.mp3",
            "smb://nas/share/song?token=x.mp3",
        ] {
            assert!(save(&mut catalog, "First".into(), false, vec![path.into()]).is_err());
            assert_eq!(fs::read(&target).unwrap(), original);
        }
        let other = root.join("other");
        fs::create_dir(&other).unwrap();
        let foreign = other.join("First.m3u8");
        fs::write(&foreign, b"#EXTM3U\nother.mp3\n").unwrap();
        scan(&profile, other.to_str()).unwrap();
        let mut changed = scan(&profile, None).unwrap();
        assert_eq!(changed.folder, other);
        assert!(save(&mut changed, "First".into(), false, vec![song]).is_err());
        assert_eq!(fs::read(&foreign).unwrap(), b"#EXTM3U\nother.mp3\n");
        assert_eq!(scan(&profile, Some("")).unwrap().folder, catalog.folder);
        #[cfg(unix)]
        {
            fs::remove_file(&target).unwrap();
            std::os::unix::fs::symlink(&foreign, &target).unwrap();
            assert!(load(&catalog, &catalog.names).is_err());
        }
        fs::remove_dir_all(root).unwrap();
    }
}
