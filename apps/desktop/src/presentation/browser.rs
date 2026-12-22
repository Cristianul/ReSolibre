//! Single browser job per controller. Closing cancels and invalidates outstanding results.

use super::{Controller, PlayerWindow};
use crate::{NetworkAction, NetworkRow};
use resolibre_audio::network::{Directory, Listing, NetworkImport, NetworkTrack};
use resolibre_audio::session::Command;
use slint::{ComponentHandle, ModelRc, VecModel};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread::{self, JoinHandle};

pub(super) enum DropBatch {
    Local(Vec<std::path::PathBuf>),
    Network(NetworkImport),
}

enum Completion {
    Listed(Listing),
    Imported(NetworkImport),
}

struct Job {
    cancel: Arc<AtomicBool>,
    worker: JoinHandle<Result<Completion, &'static str>>,
}

#[derive(Default)]
pub(super) struct Browser {
    listing: Option<Listing>,
    job: Option<Job>,
}

impl Browser {
    /// Start exactly one bounded listing or recursive import, never on the UI thread.
    fn start(
        &mut self,
        window: &PlayerWindow,
        folder: Directory,
        recursive: bool,
    ) -> Result<(), &'static str> {
        if self.job.is_some() {
            return Err("Wait for the current network request");
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let observed = cancel.clone();
        let worker = thread::Builder::new()
            .name("network-library".into())
            .spawn(move || {
                if recursive {
                    folder.expand(&observed).map(Completion::Imported)
                } else {
                    folder.list(&observed).map(Completion::Listed)
                }
            })
            .map_err(|_| "Cannot start network browser")?;
        self.job = Some(Job { worker, cancel });
        window.set_network_busy(true);
        window.set_network_message(
            if recursive {
                "Reading folders…"
            } else {
                "Connecting…"
            }
            .into(),
        );
        Ok(())
    }

    /// Drop all browser credentials immediately and retire any stale completion during polling.
    pub(super) fn cancel(&mut self) {
        self.listing = None;
        if let Some(job) = &self.job {
            job.cancel.store(true, Ordering::Release);
        }
    }

    /// Join only after the network helper and its I/O have finished.
    pub(super) fn finished(&mut self) -> bool {
        if self
            .job
            .as_ref()
            .is_some_and(|job| !job.worker.is_finished())
        {
            return false;
        }
        if let Some(job) = self.job.take() {
            let _ = job.worker.join();
        }
        true
    }
}

impl Drop for Browser {
    /// Ensure exceptional window destruction also reaps the private reader.
    fn drop(&mut self) {
        self.cancel();
        if let Some(job) = self.job.take() {
            let _ = job.worker.join();
        }
    }
}

impl Controller {
    /// Keep a stale directory completion from replacing newer user intent after close.
    pub(super) fn poll_browser(&mut self, window: &PlayerWindow) {
        if self
            .browser
            .job
            .as_ref()
            .is_none_or(|job| !job.worker.is_finished())
        {
            return;
        }
        let Some(job) = self.browser.job.take() else {
            return;
        };
        let result = job.worker.join().unwrap_or(Err("Network browser stopped"));
        window.set_network_busy(false);
        window.set_network_message("".into());
        if job.cancel.load(Ordering::Acquire) {
            return;
        }
        match result {
            Ok(Completion::Listed(listing)) => {
                let rows = listing
                    .entries
                    .iter()
                    .map(|(name, folder)| NetworkRow {
                        name: name.as_str().into(),
                        folder: *folder,
                    })
                    .collect::<Vec<_>>();
                window.set_network_rows(ModelRc::new(VecModel::from(rows)));
                window.set_network_location(listing.folder.address().into());
                window.set_network_up(listing.folder.parent().is_some());
                self.browser.listing = Some(listing);
            }
            Ok(Completion::Imported(batch)) => self.offer_network(window, batch),
            Err(error) => {
                eprintln!("warn: {error}");
                window.set_network_message(error.into());
            }
        }
    }

    /// Use the same Add/Replace confirmation as native drops. Never overwrite another batch.
    fn offer_network(&mut self, window: &PlayerWindow, batch: NetworkImport) {
        if !self.imports.reserve() {
            window.set_network_message("Finish the current import first".into());
            return;
        }
        self.offer_drop(window, DropBatch::Network(batch), true, (20., 180.));
    }

    /// Resolve a row only against the listing that produced it and the matching login.
    fn browse_action(
        &mut self,
        window: &PlayerWindow,
        action: NetworkAction,
        index: i32,
    ) -> Result<(), &'static str> {
        use NetworkAction::*;
        if matches!(action, Close | Change) {
            self.browser.cancel();
            window.set_network_rows(ModelRc::default());
            window.set_network_location("".into());
            window.set_network_message("".into());
            return Ok(());
        }
        if self.browser.job.is_some() || self.imports.reserved() {
            return Ok(());
        }
        let Some(listing) = &self.browser.listing else {
            return Ok(());
        };
        let folder = listing.folder.clone();
        window.set_network_message("".into());
        match action {
            Up => {
                if let Some(parent) = folder.parent() {
                    self.browser.start(window, parent, false)?;
                }
            }
            ImportFolder => self.browser.start(window, folder, true)?,
            Reconnect => self.submit(window, Command::Reconnect(folder)),
            Add | Open => {
                let Some((name, directory)) = listing.entries.get(index as usize) else {
                    return Ok(());
                };
                if *directory {
                    self.browser
                        .start(window, folder.child(name)?, action == Add)?;
                } else if action == Add {
                    self.offer_network(window, folder.file(name)?);
                } else {
                    self.submit(window, Command::OpenNetwork(folder.play(name)?));
                }
            }
            Close | Change => {}
        }
        Ok(())
    }
}

/// Keep Slint callbacks free of I/O and avoid retaining a host after destruction.
pub(super) fn connect(window: &PlayerWindow, controller: &Rc<RefCell<Controller>>) {
    let owner = Rc::downgrade(controller);
    let weak = window.as_weak();
    window.on_network_connect(move |address, user, password, play| {
        let (Some(window), Some(owner)) = (weak.upgrade(), owner.upgrade()) else {
            return;
        };
        let mut controller = owner.borrow_mut();
        if controller.browser.job.is_some() || controller.imports.reserved() {
            return;
        }
        window.set_network_message("".into());
        let result = if play {
            NetworkTrack::new(&address, &user, &password)
                .map(|track| controller.submit(&window, Command::OpenNetwork(track)))
        } else {
            Directory::new(&address, &user, &password)
                .and_then(|folder| controller.browser.start(&window, folder, false))
        };
        if let Err(message) = result {
            window.set_network_message(message.into());
        }
    });
    let owner = Rc::downgrade(controller);
    let weak = window.as_weak();
    window.on_network_action(move |action, index| {
        let (Some(window), Some(owner)) = (weak.upgrade(), owner.upgrade()) else {
            return;
        };
        if let Err(error) = owner.borrow_mut().browse_action(&window, action, index) {
            window.set_network_message(error.into());
        }
    });
}
