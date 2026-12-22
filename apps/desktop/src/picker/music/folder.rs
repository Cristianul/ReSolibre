//! One explicit path per request. Never pass a network address to a local filesystem API.

use super::Choice;
use crate::file_import::scan;
use resolibre_audio::network::{Directory, is_remote};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize};

#[derive(Clone)]
pub(super) enum Folder {
    Local(PathBuf),
    Remote(Directory),
}

impl Folder {
    /// Accept absolute local paths or explicitly supported network addresses only.
    pub fn parse(address: &str, user: &str, password: &str) -> Result<Self, &'static str> {
        let path = Path::new(address);
        if is_remote(path) {
            return Directory::new(address, user, password).map(Self::Remote);
        }
        let path = scan::local_path(address)?;
        if !user.is_empty() || !password.is_empty() {
            return Err("Clear the account and password for local paths");
        }
        Ok(Self::Local(path.to_owned()))
    }

    /// Show only the path, without private login fields.
    pub fn address(&self) -> &str {
        match self {
            Self::Local(path) => path.to_str().expect("only Unicode paths enter the browser"),
            Self::Remote(folder) => folder.address(),
        }
    }

    /// Stop at the local volume or remote host root.
    pub fn parent(&self) -> Option<Self> {
        match self {
            Self::Local(path) => path.parent().map(|path| Self::Local(path.to_owned())),
            Self::Remote(folder) => folder.parent().map(Self::Remote),
        }
    }

    /// Resolve one child from the current validated listing.
    pub fn child(&self, name: &str) -> Result<Self, &'static str> {
        match self {
            Self::Local(path) => Ok(Self::Local(path.join(name))),
            Self::Remote(folder) => folder.child(name).map(Self::Remote),
        }
    }

    /// One cancellable listing, resolved on the picker worker.
    pub fn list(&self, cancel: &AtomicBool) -> Result<Vec<(String, bool)>, &'static str> {
        match self {
            Self::Local(path) => scan::list(path, cancel),
            Self::Remote(folder) => Ok(folder.list(cancel)?.entries),
        }
    }

    /// Reject a typed file or empty folder instead of accidentally importing another selection.
    pub fn expand(self, cancel: &AtomicBool, found: &AtomicUsize) -> Result<Choice, &'static str> {
        match self {
            Self::Local(path) => {
                if !std::fs::symlink_metadata(&path).is_ok_and(|info| info.is_dir()) {
                    return Err("Cannot open this folder");
                }
                let selection = scan::expand_with_progress(vec![path], cancel, Some(found))?;
                if selection.paths.is_empty() {
                    return Err("No supported music in this folder");
                }
                Ok(Choice::Folder(selection.paths))
            }
            Self::Remote(folder) => {
                Ok(Choice::Network(folder.expand_with_progress(cancel, found)?))
            }
        }
    }

    /// Validate the complete file selection against its original listing before dispatch.
    pub fn files(self, names: Vec<String>) -> Result<Choice, &'static str> {
        match self {
            Self::Local(path) => {
                let paths: Vec<_> = names.into_iter().map(|name| path.join(name)).collect();
                resolibre_audio::session::validate_selection(&paths)?;
                Ok(Choice::Files(paths))
            }
            Self::Remote(folder) => Ok(Choice::Network(folder.files(&names)?)),
        }
    }
}
