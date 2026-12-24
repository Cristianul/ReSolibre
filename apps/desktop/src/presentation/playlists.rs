//! Library playlist actions and one bounded profile job at a time.
mod files;
use super::{Controller, PlayerWindow};
use crate::{NamedPlaylist, PlaylistAction, PlaylistMembership};
use resolibre_audio::session::{Command, SavedSession, Snapshot};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::thread::JoinHandle;

#[derive(Default)]
pub(super) struct State {
    catalog: files::Catalog,
    draft: Vec<String>,
    active: Vec<String>,
    inspected: HashSet<u64>,
    job: Option<JoinHandle<Result<Completion, &'static str>>>,
}

enum Completion {
    Scan(files::Catalog, HashSet<u64>),
    Saved(files::Catalog),
    LockChanged(files::Catalog, bool),
    Deleted {
        catalog: files::Catalog,
        name: String,
        remaining: Vec<String>,
        paths: Arc<[PathBuf]>,
    },
    FolderChanged(files::Catalog),
    Selection(Vec<String>, Arc<[PathBuf]>),
    Opened,
}

/// Keep playback settings live but never overwrite Library with a temporary selection.
pub(super) fn persistent_audio(snapshot: &Snapshot) -> SavedSession {
    let mut audio = snapshot.saved.clone();
    if let Some(library) = &snapshot.library {
        audio.paths = library.paths.clone();
        audio.label_keys = library.label_keys.clone();
        audio.current = library.current;
    }
    audio
}

impl State {
    /// Closing and reset wait for any active file transaction.
    pub(super) fn busy(&self) -> bool {
        self.job.is_some()
    }

    /// Show check order independently of alphabetical display order.
    fn show(&self, window: &PlayerWindow) {
        let rows = self
            .catalog
            .names
            .iter()
            .map(|name| NamedPlaylist {
                name: name.into(),
                locked: self
                    .catalog
                    .states
                    .get(name)
                    .is_some_and(|state| state.locked),
                membership: self
                    .catalog
                    .membership
                    .get(name)
                    .copied()
                    .unwrap_or_default(),
                position: self
                    .draft
                    .iter()
                    .position(|v| v == name)
                    .map_or(0, |i| i as i32 + 1),
            })
            .collect::<Vec<_>>();
        window.set_playlists(ModelRc::new(VecModel::from(rows)));
        window.set_playlist_folder(self.catalog.folder.to_string_lossy().as_ref().into());
        let label = self.active.join("  ·  ");
        window.set_playlists_label(label.into());
    }
}

impl Drop for State {
    /// Keep ownership of pending writes through unexpected window teardown.
    fn drop(&mut self) {
        if let Some(job) = self.job.take() {
            let _ = job.join();
        }
    }
}

/// Preserve queue order even when Ctrl-click selected the tracks in reverse order.
fn selected(snapshot: &Snapshot, ids: &HashSet<u64>) -> Result<Vec<PathBuf>, &'static str> {
    let paths = snapshot
        .tracks
        .iter()
        .zip(snapshot.saved.paths.iter())
        .filter(|(track, _)| ids.contains(&track.id))
        .map(|(_, path)| path.clone())
        .collect::<Vec<_>>();
    if paths.len() != ids.len() {
        return Err("Selection changed. Select tracks again");
    }
    Ok(paths)
}

/// Connect both menu modes to the same desktop session.
pub(super) fn connect(window: &PlayerWindow, controller: &Rc<RefCell<Controller>>) {
    let owner = Rc::downgrade(controller);
    let weak = window.as_weak();
    window.on_playlist_request(move |action, value, ids| {
        let (Some(owner), Some(window)) = (owner.upgrade(), weak.upgrade()) else {
            return;
        };
        let mut controller = owner.borrow_mut();
        if let Err(message) = controller.request_playlist(&window, action, value.to_string(), ids) {
            window.set_playlists_status(message.into());
        }
    });
}

impl Controller {
    /// Resolve occurrence identities on the worker, never copy network credentials into a file.
    fn request_playlist(
        &mut self,
        window: &PlayerWindow,
        action: PlaylistAction,
        value: String,
        ids: ModelRc<SharedString>,
    ) -> Result<(), &'static str> {
        use PlaylistAction::*;
        if window.get_external()
            || self.restoring()
            || self.close_started.is_some()
            || self.playlists.busy()
        {
            return Err("Library busy");
        }
        let state = &mut self.playlists;
        if action == Refresh {
            state.inspected.clear();
            state.draft.clone_from(&state.active);
            window.set_playlists(Default::default());
        }
        if action == Toggle {
            if let Some(i) = state.draft.iter().position(|n| n == &value) {
                state.draft.remove(i);
            } else if state.catalog.names.contains(&value) {
                state.draft.push(value);
            }
            state.show(window);
            window.set_playlists_status(
                format!("{} selected · Apply to load", state.draft.len()).into(),
            );
            return Ok(());
        }
        if action == Clear || (action == Apply && state.draft.is_empty()) {
            return self.activate(window, Vec::new(), Arc::from([]));
        }
        let (profile, lease) = self
            .storage
            .as_ref()
            .and_then(|store| store.playlist_profile())
            .ok_or("Writable profile unavailable")?;
        let snapshot = self.session.snapshot();
        let selection = ids
            .iter()
            .map(|id| id.parse::<u64>())
            .collect::<Result<HashSet<_>, _>>()
            .map_err(|_| "Invalid selection")?;
        if action == Remove
            && (selection.is_empty()
                || selection != state.inspected
                || state.catalog.membership.get(&value) != Some(&PlaylistMembership::Complete))
        {
            return Err("Selection changed. Reopen the menu");
        }
        let displayed = state.catalog.states.get(&value).copied();
        if matches!(action, Lock | Unlock | Delete)
            && (!selection.is_empty() || !state.inspected.is_empty() || displayed.is_none())
        {
            return Err("Playlist unavailable. Reopen Playlists");
        }
        let active = state.active.clone();
        let names = state.draft.clone();
        let location = state.catalog.folder.clone();
        let job = std::thread::Builder::new()
            .name("library-playlists".into())
            .spawn(move || {
                let _lease = lease;
                let mut catalog =
                    files::scan(&profile, (action == Folder).then_some(value.as_str()))?;
                if !matches!(action, Refresh | Folder) && catalog.folder != location {
                    return Err("Folder changed. Reopen Playlists");
                }
                match action {
                    Refresh => {
                        if !selection.is_empty() {
                            files::inspect(&mut catalog, &selected(&snapshot, &selection)?);
                        }
                        Ok(Completion::Scan(catalog, selection))
                    }
                    Lock | Unlock => {
                        let locked = action == Lock;
                        files::set_locked(
                            &mut catalog,
                            &value,
                            displayed.ok_or("Playlist unavailable")?,
                            locked,
                        )?;
                        Ok(Completion::LockChanged(catalog, locked))
                    }
                    Delete => {
                        // Prepare the remaining queue before deleting an active file.
                        let mut remaining = active;
                        let paths = if remaining.contains(&value) {
                            remaining.retain(|name| name != &value);
                            files::load(&catalog, &remaining)?
                        } else {
                            Arc::from([])
                        };
                        files::delete(
                            &mut catalog,
                            &value,
                            displayed.ok_or("Playlist unavailable")?,
                        )?;
                        Ok(Completion::Deleted {
                            catalog,
                            name: value,
                            remaining,
                            paths,
                        })
                    }
                    Remove => {
                        files::remove(&catalog, value, selected(&snapshot, &selection)?)?;
                        Ok(Completion::Saved(catalog))
                    }
                    Folder => Ok(Completion::FolderChanged(catalog)),
                    Apply => Ok(Completion::Selection(
                        names.clone(),
                        files::load(&catalog, &names)?,
                    )),
                    Create | Append => {
                        files::save(
                            &mut catalog,
                            value,
                            action == Create,
                            selected(&snapshot, &selection)?,
                        )?;
                        Ok(Completion::Saved(catalog))
                    }
                    OpenFolder => {
                        let program = if cfg!(windows) {
                            "explorer.exe"
                        } else {
                            "xdg-open"
                        };
                        let status = std::process::Command::new(program)
                            .arg(&catalog.folder)
                            .stderr(std::process::Stdio::null())
                            .status()
                            .map_err(|_| "Cannot open folder")?;
                        if !cfg!(windows) && !status.success() {
                            return Err("Cannot open folder");
                        }
                        Ok(Completion::Opened)
                    }
                    _ => Err("Invalid playlist action"),
                }
            })
            .map_err(|_| "Cannot start playlist worker")?;
        state.job = Some(job);
        window.set_playlists_busy(true);
        Ok(())
    }

    /// Switch the shared queue only after every requested file validated successfully.
    fn activate(
        &mut self,
        window: &PlayerWindow,
        names: Vec<String>,
        paths: Arc<[PathBuf]>,
    ) -> Result<(), &'static str> {
        if !names.is_empty() || !self.playlists.active.is_empty() {
            let selection = (!names.is_empty()).then_some(paths);
            self.expected_revision = self.session.submit(Command::Playlists(selection))?;
            self.local_error = None;
        }
        self.playlists.active = names;
        self.playlists.draft.clone_from(&self.playlists.active);
        self.playlists.show(window);
        window.set_playlists_done(window.get_playlists_done().wrapping_add(1));
        Ok(())
    }

    /// Publish results on the UI thread, ignoring late queue switches during shutdown or remote control.
    pub(super) fn poll_playlists(&mut self, window: &PlayerWindow) {
        let state = &mut self.playlists;
        if !state.active.is_empty() {
            let snapshot = self.session.snapshot();
            if snapshot.revision >= self.expected_revision && snapshot.library.is_none() {
                state.active.clear();
                state.draft.clear();
                state.show(window);
            }
        }
        if !state.job.as_ref().is_some_and(JoinHandle::is_finished) {
            return;
        }
        let Some(job) = state.job.take() else { return };
        window.set_playlists_busy(false);
        let result = job.join().unwrap_or(Err("Playlist worker failed"));
        let result = match result {
            Ok(Completion::Scan(catalog, inspected)) => {
                state.inspected = inspected;
                state.catalog = catalog;
                state.draft = state
                    .active
                    .iter()
                    .filter(|n| state.catalog.names.contains(n))
                    .cloned()
                    .collect();
                state.show(window);
                window.set_playlists_status(
                    if state.catalog.names.is_empty() {
                        "No playlists yet"
                    } else if state
                        .catalog
                        .membership
                        .values()
                        .any(|m| *m == PlaylistMembership::Unavailable)
                    {
                        "! Playlist unavailable"
                    } else if !state.inspected.is_empty() {
                        "✓ Remove…   − Add missing   ☐ Add"
                    } else {
                        "Check in playback order"
                    }
                    .into(),
                );
                Ok(())
            }
            Ok(Completion::FolderChanged(catalog))
                if !window.get_external() && self.close_started.is_none() =>
            {
                let changed = state.catalog.folder != catalog.folder;
                state.catalog = catalog;
                if changed {
                    self.activate(window, Vec::new(), Arc::from([]))
                } else {
                    window.set_playlists_done(window.get_playlists_done().wrapping_add(1));
                    Ok(())
                }
            }
            Ok(Completion::LockChanged(catalog, locked)) => {
                state.catalog = catalog;
                state.show(window);
                window.set_playlists_status(
                    if locked {
                        "Playlist locked"
                    } else {
                        "Playlist unlocked"
                    }
                    .into(),
                );
                Ok(())
            }
            Ok(Completion::Deleted {
                catalog,
                name,
                remaining,
                paths,
            }) => {
                state.catalog = catalog;
                state.draft.retain(|entry| entry != &name);
                window.set_playlists_status("Playlist deleted".into());
                if state.active.contains(&name)
                    && !window.get_external()
                    && self.close_started.is_none()
                {
                    self.activate(window, remaining, paths)
                } else {
                    state.show(window);
                    Ok(())
                }
            }
            Ok(Completion::Saved(catalog)) => {
                state.catalog = catalog;
                state.show(window);
                window.set_playlists_done(window.get_playlists_done().wrapping_add(1));
                Ok(())
            }
            Ok(Completion::Selection(names, paths))
                if !window.get_external() && self.close_started.is_none() =>
            {
                self.activate(window, names, paths)
            }
            Ok(_) => Ok(()),
            Err(error) => Err(error),
        };
        if let Err(message) = result {
            eprintln!("warn: playlist operation failed: {message}");
            window.set_playlists_status(message.into());
        }
    }
}
