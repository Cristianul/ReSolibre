//! Read-only, bounded directory expansion outside the UI and playback threads.

use resolibre_audio::session::{
    MAX_SCAN_BYTES, MAX_SCAN_ENTRIES, MAX_SELECTION_BYTES, PATH_LIMIT, TRACK_LIMIT,
    validate_selection,
};
use resolibre_core::queue::MAX_QUEUE_ITEMS;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const MAX_DEPTH: usize = 32;

pub struct Selection {
    pub paths: Vec<PathBuf>,
}

struct Scan<'a> {
    cancel: &'a AtomicBool,
    found: Option<&'a AtomicUsize>,
    started: Instant,
    entries: usize,
    traversal_bytes: usize,
    selected_bytes: usize,
    selection: Selection,
}

/// Expands roots in drop order and directory children in lexical order; no symlinks are followed.
pub fn expand(roots: Vec<PathBuf>, cancel: &AtomicBool) -> Result<Selection, &'static str> {
    expand_with_progress(roots, cancel, None)
}

/// Publish only accepted candidate counts, never private names or partial queue changes.
pub fn expand_with_progress(
    roots: Vec<PathBuf>,
    cancel: &AtomicBool,
    found: Option<&AtomicUsize>,
) -> Result<Selection, &'static str> {
    validate_selection(&roots)?;
    let mut scan = Scan::new(cancel);
    scan.found = found;
    for root in roots {
        scan.visit(root, 0)?;
    }
    Ok(scan.selection)
}

/// Accept ordinary drive or absolute local paths, including OS-mounted shares.
pub fn local_path(address: &str) -> Result<&Path, &'static str> {
    let path = Path::new(address);
    if !path.is_absolute()
        || address.starts_with("//")
        || address.len() > 4096
        || unsafe_name(address)
    {
        return Err("Enter an absolute folder path");
    }
    #[cfg(windows)]
    if !matches!(path.components().next(), Some(std::path::Component::Prefix(prefix))
            if matches!(prefix.kind(), std::path::Prefix::Disk(_)))
    {
        return Err("Use a drive path or smb:// for a share");
    }
    Ok(path)
}

/// Reject control characters and text overrides that could disguise the chosen path.
fn unsafe_name(name: &str) -> bool {
    name.chars()
        .any(|c| c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
}

/// List displayable children under the same traversal budget as recursive imports.
pub fn list(folder: &Path, cancel: &AtomicBool) -> Result<Vec<(String, bool)>, &'static str> {
    let mut scan = Scan::new(cancel);
    scan.account(folder)?;
    let metadata = std::fs::symlink_metadata(folder).map_err(|_| "Cannot read this folder")?;
    if !metadata.is_dir() {
        return Err("Select a folder to browse");
    }

    let mut rows = Vec::new();
    for child in scan.children(folder)? {
        scan.check()?;
        let Some(name) = child.file_name().and_then(|part| part.to_str()) else {
            continue;
        };
        if unsafe_name(name) {
            continue;
        }
        let kind = std::fs::symlink_metadata(&child).map_err(|_| "Cannot read a folder entry")?;
        if kind.is_dir() || (kind.is_file() && resolibre_audio::media_formats::is_candidate(&child))
        {
            rows.push((name.to_owned(), kind.is_dir()));
        }
    }
    rows.sort_by_key(|(_, folder)| !folder);
    Ok(rows)
}

impl<'a> Scan<'a> {
    /// Share limits and cancellation across every entry of one request.
    fn new(cancel: &'a AtomicBool) -> Self {
        Self {
            cancel,
            found: None,
            started: Instant::now(),
            entries: 0,
            traversal_bytes: 0,
            selected_bytes: 0,
            selection: Selection { paths: Vec::new() },
        }
    }

    /// Check every child before sorting, including hidden and unsupported entries.
    fn children(&mut self, path: &Path) -> Result<Vec<PathBuf>, &'static str> {
        let directory = std::fs::read_dir(path).map_err(|_| "Cannot read this folder")?;
        let mut children = Vec::new();
        for entry in directory {
            let child = entry.map_err(|_| "Cannot read a folder entry")?.path();
            self.account(&child)?;
            children.push(child);
        }
        children.sort();
        Ok(children)
    }

    /// Checks cancellation and cooperative time bounds between filesystem operations.
    fn check(&self) -> Result<(), &'static str> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err("Import cancelled");
        }
        if self.started.elapsed() > Duration::from_secs(600) {
            return Err("Folder import took too long; choose a smaller folder");
        }
        Ok(())
    }

    /// Bounds names retained during sorting, including unsupported entries.
    fn account(&mut self, path: &Path) -> Result<(), &'static str> {
        self.check()?;
        self.entries += 1;
        self.traversal_bytes = self.traversal_bytes.saturating_add(path.as_os_str().len());
        if self.entries > MAX_SCAN_ENTRIES || self.traversal_bytes > MAX_SCAN_BYTES {
            return Err("Folder is too large; choose a smaller folder");
        }
        if !path.is_absolute() || path.as_os_str().len() > 4096 {
            return Err("Invalid local file path");
        }
        Ok(())
    }

    /// Reads metadata only; unsupported files, links and special devices are skipped.
    fn visit(&mut self, path: PathBuf, depth: usize) -> Result<(), &'static str> {
        self.check()?;
        if depth > MAX_DEPTH {
            return Err("Folder nesting is too deep");
        }
        if depth == 0 {
            self.account(&path)?;
        }
        let metadata =
            std::fs::symlink_metadata(&path).map_err(|_| "Cannot read this file or folder")?;
        if metadata.is_dir() {
            for child in self.children(&path)? {
                self.visit(child, depth + 1)?;
            }
            return Ok(());
        }

        if !metadata.is_file() || !resolibre_audio::media_formats::is_candidate(&path) {
            return Ok(());
        }
        self.selected_bytes = self.selected_bytes.saturating_add(path.as_os_str().len());
        if self.selection.paths.len() >= MAX_QUEUE_ITEMS {
            return Err(TRACK_LIMIT);
        }
        if self.selected_bytes > MAX_SELECTION_BYTES {
            return Err(PATH_LIMIT);
        }
        self.selection.paths.push(path);
        if let Some(found) = self.found {
            found.store(self.selection.paths.len(), Ordering::Relaxed);
        }
        Ok(())
    }
}
