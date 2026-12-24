//! Translate a confirmed explorer choice to the same commands as local drops and playback.

use super::{Controller, PlayerWindow};
use crate::picker::music::{Choice, Explorer};
use resolibre_audio::network::NetworkImport;
use resolibre_audio::session::Command;
#[cfg(test)]
use slint::ComponentHandle;

/// One validated selection, retained across the decision without repeating discovery.
pub(super) enum LibraryImport {
    Local(Vec<std::path::PathBuf>),
    Open(Vec<std::path::PathBuf>),
    Folder(Vec<std::path::PathBuf>),
    Network(NetworkImport),
}

impl Controller {
    /// Open one shared explorer from either host, excluding overlapping scans and preset transfers.
    pub(super) fn pick(&mut self, window: &PlayerWindow, append: bool) {
        if let Some(picker) = &self.picker {
            picker.present_service();
            return;
        }
        if window.get_external()
            || self.preset_picker.is_some()
            || self.close_started.is_some()
            || self.restoring()
            || !self.imports.reserve()
        {
            return;
        }
        match Explorer::show(window, append) {
            Ok(picker) => {
                picker.allow_service_resume(
                    self.background
                        .as_ref()
                        .is_some_and(|browser| browser.active()),
                );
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

    /// Manual login and Change server take precedence for the rest of this launch.
    fn poll_saved_catalog(&mut self) {
        let manual =
            self.background.is_some() || self.picker.as_ref().is_some_and(Explorer::service_active);
        if manual || self.close_started.is_some() {
            self.automatic.disable();
        }
        let peer = self
            .devices
            .as_ref()
            .and_then(|hub| hub.authenticated_session());
        let available = self.picker.is_none() && !self.restoring();
        let storage = self.storage.as_ref();
        if let Some(browser) = self.automatic.poll(peer.filter(|_| available), || {
            storage.and_then(|store| store.network_profile())
        }) {
            self.background = Some(browser);
        }
    }

    /// Pump the same authenticated page without occupying the file chooser or raising a window.
    fn poll_background(&mut self, window: &PlayerWindow) {
        let Some(browser) = self.background.as_mut() else {
            return;
        };
        let selection = browser.poll();
        if browser.finished() {
            self.background = None;
            return;
        }
        let Some(Choice::Network(batch)) = selection else {
            return;
        };
        if self.close_started.is_some() {
            return;
        }
        if batch.starts_playback() {
            self.submit(
                window,
                Command::ImportNetwork {
                    batch,
                    replace: false,
                },
            );
            return;
        }
        if window.get_external() || self.picker.is_some() || !self.imports.reserve() {
            browser.unavailable();
            return;
        }
        // The confirmation belongs to Library even when the catalog itself is hidden.
        browser.import_menu(true);
        self.offer_import(window, LibraryImport::Network(batch), true, (20., 180.));
    }

    /// Keep a cancelled worker owned through shutdown. Never dispatch an obsolete selection.
    pub(super) fn poll_picker(&mut self, window: &PlayerWindow) {
        self.poll_saved_catalog();
        self.poll_background(window);
        let Some(picker) = &self.picker else { return };
        if self.background.is_none()
            && self.close_started.is_none()
            && let Some(mut browser) = picker.take_hidden_service(window.get_in_tray())
        {
            browser.finish_decision();
            self.background = Some(browser);
        }
        picker.allow_service_resume(
            self.background
                .as_ref()
                .is_some_and(|browser| browser.active()),
        );
        if window.get_in_tray() {
            picker.window.invoke_cancel();
        }
        let selection = picker.poll();
        if matches!(selection, Some((Choice::ShowService, _))) {
            if let Some(browser) = self.background.take() {
                picker.resume_service(browser);
                window.set_service_active(true);
            }
            return;
        }
        let service = picker.service_active();
        // An explicitly entered new login supersedes the old hidden catalog.
        if service && let Some(browser) = self.background.as_mut() {
            browser.close();
        }
        let finished = picker.finished();
        let append = picker.append;
        window.set_service_active(service);
        if self.pending_import.is_some() && (!service || window.get_external()) {
            self.choose_import(window, -1);
        }

        // A live service owns the picker reservation even between imports.
        if !finished {
            if self.close_started.is_none() && service && !window.get_in_tray() {
                match selection {
                    Some((Choice::Library, _)) => window.invoke_show_library(),
                    Some((Choice::Network(batch), _)) => {
                        self.offer_import(window, LibraryImport::Network(batch), false, (0., 0.));
                    }
                    Some((Choice::ImportDecision(choice), _)) => self.choose_import(window, choice),
                    _ => {}
                }
            }
            return;
        }

        self.picker = None;
        if self.close_started.is_some() || window.get_in_tray() {
            self.imports.finish();
            window.set_picking(false);
            return;
        }
        let batch = match selection {
            Some((Choice::Files(paths), false)) if !append => LibraryImport::Open(paths),
            Some((Choice::Folder(paths), _)) => LibraryImport::Folder(paths),
            Some((Choice::Files(paths), _)) => LibraryImport::Local(paths),
            Some((Choice::Network(batch), _)) => LibraryImport::Network(batch),
            other => {
                self.imports.finish();
                window.set_picking(false);
                match other {
                    Some((Choice::Preview(track), _)) => {
                        self.submit(window, Command::OpenNetwork(track))
                    }
                    Some((Choice::Reconnect(folder), _)) => {
                        self.submit(window, Command::Reconnect(folder))
                    }
                    Some((Choice::Resume(request, folder), _)) => {
                        self.submit(window, Command::ResumeNetwork { request, folder })
                    }
                    _ => {}
                }
                return;
            }
        };
        self.offer_import(window, batch, true, (20., 180.));
    }

    /// Exercise the service overlay against a nonempty isolated Library without starting a stream.
    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn test_service_decision(
        picker: Explorer,
        service: &crate::MusicService,
    ) -> Explorer {
        use resolibre_audio::{AudioOutput, session::Session};
        use std::time::{Duration, Instant};

        let main = PlayerWindow::new().unwrap();
        let session = Session::start(AudioOutput::Silent).unwrap();
        let path = std::env::temp_dir().join("missing-service-fixture.wav");
        let revision = session.submit(Command::Add(vec![path])).unwrap();
        let start = Instant::now();
        while session.snapshot().revision < revision {
            assert!(start.elapsed() < Duration::from_secs(3));
            std::thread::sleep(Duration::from_millis(5));
        }
        let mut controller = Controller::new(session);
        assert!(controller.imports.reserve());
        controller.picker = Some(picker);
        service.invoke_add(0);
        controller.poll_picker(&main);
        assert!(service.get_import_menu() && !main.get_drop_menu());
        let explorer = controller.picker.as_ref().unwrap();
        let page = explorer.service_page().unwrap();
        assert!(page.busy);
        explorer.browse(page.page, resolibre_link::Browse::Add);
        controller.poll_picker(&main);
        assert!(service.get_import_menu());

        crate::ui_tests::send_key(service, slint::platform::Key::Escape);
        controller.poll_picker(&main);
        assert!(!service.get_import_menu() && controller.pending_import.is_none());
        assert_eq!(controller.session.snapshot().revision, revision);
        assert!(controller.imports.reserved());
        controller.picker.take().unwrap()
    }

    /// Close the PC view, navigate from the paired page and resume at the new offset.
    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn test_hidden_catalog(picker: Explorer, service: &crate::MusicService) -> Explorer {
        use resolibre_audio::{AudioOutput, session::Session};
        use resolibre_link::Browse;
        use std::time::{Duration, Instant};

        let main = PlayerWindow::new().unwrap();
        let mut controller = Controller::new(Session::start(AudioOutput::Silent).unwrap());
        assert!(controller.imports.reserve());
        let original = picker.service_page().unwrap();
        controller.picker = Some(picker);
        service.hide().unwrap();
        controller.poll_picker(&main);
        assert!(controller.picker.is_none() && !controller.imports.reserved());
        let hidden = controller.background.as_mut().unwrap();
        assert_eq!(hidden.remote_page().unwrap().page, original.page);
        hidden.browse(original.page, Browse::Move(1));
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            controller.poll_picker(&main);
            let page = controller
                .background
                .as_ref()
                .unwrap()
                .remote_page()
                .unwrap();
            assert!(!service.window().is_visible() && !page.failed);
            if !page.busy && page.offset == 12 {
                break;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        let hidden = controller.background.as_mut().unwrap();
        let moved = hidden.remote_page().unwrap();
        hidden.browse(original.page, Browse::Move(1));
        controller.poll_picker(&main);
        controller.pick(&main, false);
        crate::ui_tests::click(&controller.test_picker(), "Jellyfin");
        controller.poll_picker(&main);
        assert!(controller.background.is_none() && service.window().is_visible());
        let picker = controller.picker.take().unwrap();
        assert_eq!(picker.service_page().unwrap().page, moved.page);
        picker
    }

    /// Expose the real chooser only to compiled UI tests.
    #[cfg(test)]
    pub(crate) fn test_picker(&self) -> crate::MusicPicker {
        self.picker.as_ref().unwrap().window.clone_strong()
    }
}
