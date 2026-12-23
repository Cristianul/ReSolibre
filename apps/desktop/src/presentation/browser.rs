//! Translate a confirmed explorer choice to the same commands as local drops and playback.

use super::{Controller, PlayerWindow};
use crate::picker::music::{Choice, Explorer};
use resolibre_audio::network::NetworkImport;
use resolibre_audio::session::Command;
#[cfg(test)]
use slint::ComponentHandle;

pub(super) enum DropBatch {
    Local(Vec<std::path::PathBuf>),
    Network(NetworkImport),
}

impl Controller {
    /// Open one shared explorer from either host, excluding overlapping scans and preset transfers.
    pub(super) fn pick(&mut self, window: &PlayerWindow, append: bool) {
        if window.get_external()
            || self.preset_picker.is_some()
            || self.picker.is_some()
            || self.close_started.is_some()
            || self.restoring()
            || !self.imports.reserve()
        {
            return;
        }
        match Explorer::show(window, append) {
            Ok(picker) => {
                self.picker = Some(picker);
                window.set_picking(true);
            }
            Err(message) => {
                self.imports.finish();
                self.local_error = Some(message.into());
                window.set_error_message(message.into());
            }
        }
    }

    /// Offer the pending occurrence once. Cancelling leaves the restored Library offline.
    pub(super) fn offer_reconnect(
        &mut self,
        window: &PlayerWindow,
        snapshot: &resolibre_audio::session::Snapshot,
    ) {
        let Some(request) = snapshot.reconnect else {
            return;
        };
        if self.offered_reconnect == Some(request)
            || self.picker.is_some()
            || self.restoring()
            || window.get_in_tray()
            || self.preset_picker.is_some()
        {
            return;
        }
        let Some(path) = snapshot
            .current
            .and_then(|index| snapshot.saved.paths.get(index))
        else {
            return;
        };
        if !self.imports.reserve() {
            return;
        }
        self.offered_reconnect = Some(request);
        let profile = self
            .storage
            .as_ref()
            .and_then(|store| store.network_profile());
        match Explorer::reconnect(window, request, path.clone(), profile) {
            Ok(picker) => {
                self.picker = Some(picker);
                window.set_picking(true);
            }
            Err(message) => {
                self.imports.finish();
                self.local_error = Some(message.into());
            }
        }
    }

    /// Keep a cancelled worker owned through shutdown. Never dispatch an obsolete selection.
    pub(super) fn poll_picker(&mut self, window: &PlayerWindow) {
        let Some(picker) = &self.picker else { return };
        if window.get_in_tray() {
            picker.window.invoke_cancel();
        }
        let selection = picker.poll();
        if !picker.finished() {
            return;
        }
        let append = picker.append;
        self.picker = None;
        self.imports.finish();
        window.set_picking(false);
        if self.close_started.is_some() {
            return;
        }
        let Some((choice, offer)) = selection else {
            return;
        };
        let command = match choice {
            Choice::Files(paths) | Choice::Folder(paths) if offer => {
                self.offer_selection(window, DropBatch::Local(paths));
                return;
            }
            Choice::Network(batch) => {
                self.offer_selection(window, DropBatch::Network(batch));
                return;
            }
            Choice::Folder(paths) => Command::ImportFolder(paths),
            Choice::Files(paths) if append => Command::Add(paths),
            Choice::Files(paths) => Command::Open(paths),
            Choice::Preview(track) => Command::OpenNetwork(track),
            Choice::Reconnect(folder) => Command::Reconnect(folder),
            Choice::Resume(request, folder) => Command::ResumeNetwork { request, folder },
        };
        self.submit(window, command);
    }

    /// An explicit Add or cross-window drop offers the existing replacement decision.
    fn offer_selection(&mut self, window: &PlayerWindow, batch: DropBatch) {
        if self.imports.reserve() {
            self.offer_drop(window, batch, true, (20., 180.));
        }
    }

    /// Expose the real chooser only to compiled UI tests.
    #[cfg(test)]
    pub(crate) fn test_picker(&self) -> crate::MusicPicker {
        self.picker.as_ref().unwrap().window.clone_strong()
    }
}
