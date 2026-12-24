//! Presentation bindings, file chooser lifetime and snapshot-to-view conversion.

use crate::library_search::rows::{Marks, Tracks};
use crate::{PlayerWindow, picker::Picker, submit};
use resolibre_audio::session::{Command, Session, Snapshot};
use resolibre_core::queue::{QueueAction, RepeatMode};
use resolibre_core::session::{SessionState, Volume};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

mod browser;
use browser::LibraryImport;
mod playlists;
mod presets;
mod reset;

pub struct Controller {
    pub(crate) devices: Option<crate::devices::Hub>,
    session: Session,
    playlists: playlists::State,
    storage: Option<crate::session_store::SessionStore>,
    pending_presets: Option<std::path::PathBuf>,
    reset: reset::ResetState,
    shutdown_requested: bool,
    restore_revision: Option<u64>,
    presets: Option<crate::preset_store::PresetStore>,
    preset_picker: Option<Picker>,
    preset_export: Option<resolibre_core::equalizer::preset::Preset>,
    preset_draft: Option<resolibre_core::equalizer::Equalizer>,
    picker: Option<crate::picker::music::Explorer>,
    automatic: crate::picker::music::AutoLogin,
    background: Option<crate::picker::music::Browser>,
    offered_reconnect: Option<(u64, u64)>,
    imports: crate::file_import::Importer,
    pending_import: Option<LibraryImport>,
    expected_revision: u64,
    queue_revision: u64,
    analysis_pending: usize,
    analysis_marks: std::sync::Arc<
        std::collections::BTreeMap<u64, resolibre_audio::session::LibraryAnalysisStatus>,
    >,
    cover_revision: u64,
    next_cover_revision: u64,
    artwork_next: bool,
    pub(crate) generation: u64,
    close_started: Option<Instant>,
    local_error: Option<String>,
    spectrum: crate::live_spectrum::View,
}

impl Controller {
    /// Starts with empty presentation state; the worker supplies authoritative data.
    pub fn new(session: Session) -> Self {
        Self {
            session,
            devices: None,
            storage: None,
            pending_presets: None,
            reset: Default::default(),
            shutdown_requested: false,
            restore_revision: None,
            presets: None,
            preset_picker: None,
            preset_export: None,
            preset_draft: None,
            picker: None,
            automatic: Default::default(),
            background: None,
            offered_reconnect: None,
            imports: Default::default(),
            pending_import: None,
            playlists: Default::default(),
            expected_revision: 0,
            queue_revision: 0,
            analysis_marks: Default::default(),
            analysis_pending: 0,
            cover_revision: 0,
            next_cover_revision: 0,
            artwork_next: false,
            generation: 0,
            close_started: None,
            local_error: None,
            spectrum: Default::default(),
        }
    }

    /// Updates badge observations independently of queue models, preserving active row gestures.
    fn refresh_analysis_marks(&mut self, window: &PlayerWindow, snapshot: &Snapshot) {
        use resolibre_audio::session::LibraryAnalysisStatus as Status;
        if self.analysis_pending == snapshot.analysis_pending
            && std::sync::Arc::ptr_eq(&self.analysis_marks, &snapshot.library_analysis)
        {
            return;
        }
        self.analysis_pending = snapshot.analysis_pending;
        if !std::sync::Arc::ptr_eq(&self.analysis_marks, &snapshot.library_analysis) {
            window.set_analysis_states(Marks::project(
                &snapshot.library_analysis,
                &snapshot.library_bpm,
            ));
            self.analysis_marks = snapshot.library_analysis.clone();
        }
        let complete = self
            .analysis_marks
            .values()
            .filter(|status| **status == Status::Complete)
            .count();
        let failed = self
            .analysis_marks
            .values()
            .filter(|status| **status == Status::Failed)
            .count();
        window.set_analysis_pending(snapshot.analysis_pending as i32);
        let summary = if failed > 0 {
            format!("{complete} done · {failed} failed")
        } else if complete > 0 {
            format!("{complete} analyzed")
        } else {
            String::new()
        };
        window.set_analysis_summary(summary.into());
    }

    /// Returns the last accepted command revision so auxiliary views can reject pre-request snapshots.
    pub(crate) fn expected_revision(&self) -> u64 {
        self.expected_revision
    }

    /// Copies the typed session observation for auxiliary views without exposing native handles.
    pub(crate) fn snapshot(&self) -> Snapshot {
        self.session.snapshot()
    }

    /// Starts per-user adapters; storage failures remain visible without disabling playback.
    pub fn start_default_storage(&mut self) {
        match crate::profile_storage::default_directory() {
            Ok(directory) => {
                self.pending_presets = Some(directory.clone());
                self.start_session_storage(directory);
            }
            Err(error) => {
                eprintln!("warn: {error}");
                self.local_error = Some(error.into());
            }
        }
    }

    /// Attaches only the current profile's preset adapter; tests supply an isolated directory.
    pub fn start_presets(&mut self, directory: std::path::PathBuf) {
        match crate::preset_store::PresetStore::start(directory) {
            Ok(store) => self.presets = Some(store),
            Err(error) => {
                eprintln!("warn: {error}");
                self.local_error = Some(error.into());
            }
        }
    }

    /// Attaches session persistence independently of named EQ presets; tests use private profiles.
    pub fn start_session_storage(&mut self, directory: std::path::PathBuf) {
        match crate::session_store::SessionStore::start(directory) {
            Ok(store) => self.storage = Some(store),
            Err(error) => {
                eprintln!("warn: {error}");
                self.local_error = Some(error.into());
            }
        }
    }

    /// Prevents startup restore from racing new controls; no user command is silently discarded.
    pub fn restoring(&self) -> bool {
        self.storage.as_ref().is_some_and(|store| {
            store.loading() || (!store.profile_available() && self.close_started.is_none())
        }) || self
            .restore_revision
            .is_some_and(|revision| self.session.snapshot().revision < revision)
    }

    /// Waits for initial state, but lets profile errors appear instead of hiding the app forever.
    pub fn startup_pending(&self) -> bool {
        self.storage.as_ref().is_some_and(|store| store.loading())
            || self
                .restore_revision
                .is_some_and(|revision| self.session.snapshot().revision < revision)
            || self.presets.as_ref().is_some_and(|store| store.busy())
    }

    /// Polls storage and restores through the worker before accepting fresh user intent.
    fn poll_storage(&mut self, window: &PlayerWindow) {
        let Some(store) = self.storage.as_mut() else {
            return;
        };
        let result = store.poll(self.close_started.is_some());
        let profile_available = store.profile_available();
        match result {
            Ok(Some(saved)) => {
                saved.interface.apply(window);
                // Restore must be the first worker command. Wait for the saved order too.
                let restored = self.session.submit(Command::Restore(saved.audio));
                let order = saved.interface.library_order;
                let ready = restored.and_then(|revision| {
                    if order == crate::LibraryOrder::Queue {
                        return Ok(revision);
                    }
                    self.session.submit(Command::SetLibraryOrder(order.into()))
                });
                match ready {
                    Ok(revision) => {
                        self.expected_revision = revision;
                        self.restore_revision = Some(revision);
                    }
                    Err(error) => {
                        eprintln!("warn: {error}");
                        self.local_error = Some(error.into());
                        self.storage = None;
                    }
                }
            }
            Ok(None) => {}
            Err(error) => {
                eprintln!("warn: {error}");
                self.local_error = Some(error.into());
            }
        }
        if profile_available && let Some(directory) = self.pending_presets.take() {
            self.start_presets(directory);
        }
    }

    /// Route visible player actions only. Incoming peer and OS events retain the local session.
    pub(crate) fn dispatch(&mut self, window: &PlayerWindow, command: Command) {
        if window.get_external() {
            if let Some(hub) = self.devices.as_mut() {
                hub.send(window, command);
            }
            return;
        }
        self.submit(window, command);
    }

    /// Rejects stale observations until the latest accepted command is processed.
    pub fn submit(&mut self, window: &PlayerWindow, command: Command) {
        self.try_submit(window, command);
    }

    /// Return whether the worker accepted the intent before storing its preference.
    fn try_submit(&mut self, window: &PlayerWindow, command: Command) -> bool {
        if self.close_started.is_some() || self.restoring() {
            window.set_error_message("Session is starting or closing; please wait".into());
            return false;
        }
        match self.session.submit(command) {
            Ok(revision) => {
                self.expected_revision = revision;
                self.local_error = None;
                true
            }
            Err(message) => {
                self.local_error = Some(message.into());
                window.set_error_message(message.into());
                false
            }
        }
    }

    /// Cancels the chooser; refresh drains accepted commands before final save and cleanup.
    pub fn close(&mut self) {
        if let Some(devices) = self.devices.as_ref() {
            devices.closing();
        }
        if matches!(
            self.reset,
            reset::ResetState::Failed | reset::ResetState::Done
        ) {
            let _ = slint::quit_event_loop();
            return;
        }
        if self.close_started.is_none() {
            self.close_started = Some(Instant::now());
            self.spectrum.stop();
            if let Some(picker) = &self.picker {
                picker.window.invoke_cancel();
            }
            if let Some(browser) = &mut self.background {
                browser.close();
            }
            self.preset_picker = None;
            self.preset_export = None;
            self.preset_draft = None;
            self.pending_import = None;
            self.imports.close();
        }
    }

    /// Polls bounded picker/session state; a slow close remains visible, never detached.
    pub fn refresh(&mut self, window: &PlayerWindow) {
        if self.poll_reset(window) {
            return;
        }
        self.poll_storage(window);
        self.poll_playlists(window);
        window.set_settings_loading(self.restoring());
        let snapshot = self.session.snapshot();
        if !self.restoring()
            && snapshot.revision >= self.expected_revision
            && let Some(store) = self.storage.as_mut()
        {
            store.observe(crate::session_store::StoredSession {
                audio: playlists::persistent_audio(&snapshot),
                interface: crate::interface_state::InterfaceState::capture(window),
            });
        }
        self.poll_presets(window);

        if let Some(started) = self.close_started {
            window.set_drop_menu(false);
            self.poll_picker(window);
            let imports_finished = self.imports.close()
                && self.picker.is_none()
                && self.background.is_none()
                && !self.automatic.busy();
            if self.playlists.busy()
                || self.restoring()
                || snapshot.revision < self.expected_revision
            {
                window.set_error_message("Finishing session changes…".into());
                return;
            }
            if !self.shutdown_requested {
                self.session.request_shutdown();
                self.shutdown_requested = true;
            }
            if self.devices.as_ref().is_some_and(|hub| hub.closing()) {
                window.set_error_message("Finishing device storage…".into());
                return;
            }
            self.devices.take();
            if !imports_finished {
                window.set_error_message("Cancelling folder import…".into());
                return;
            }
            if self.storage.as_ref().is_some_and(|store| store.busy()) {
                window.set_error_message("Saving session…".into());
                return;
            }
            if self.presets.as_ref().is_some_and(|store| store.busy()) {
                window.set_error_message("Finishing preset storage…".into());
                return;
            }

            match self.session.finish() {
                Ok(true) => {
                    if self.reset.requested() {
                        self.start_reset(window);
                    } else {
                        let _ = slint::quit_event_loop();
                    }
                }
                Ok(false) => {
                    if started.elapsed() > Duration::from_secs(5) {
                        window.set_error_message("Still waiting for audio cleanup…".into());
                    }
                }
                Err(message) => {
                    eprintln!("error: {message}");
                    let _ = slint::quit_event_loop();
                }
            }
            return;
        }
        self.poll_picker(window);
        if !self.restoring() && self.picker.is_none() && snapshot.revision >= self.expected_revision
        {
            self.poll_import(window);
        }
        let snapshot = self.session.snapshot();
        if snapshot.revision < self.expected_revision {
            return;
        }
        if let Some(devices) = self.devices.as_mut() {
            let incoming = devices.tick(
                window,
                &snapshot,
                self.picker.as_ref(),
                self.background.as_mut(),
            );
            if let Some(command) = incoming {
                self.submit(window, command);
            }
            if window.get_external() {
                self.spectrum.stop();
                return;
            }
            if self.devices.as_mut().is_some_and(|hub| hub.restoring()) {
                self.queue_revision = u64::MAX;
                self.cover_revision = u64::MAX;
                self.analysis_pending = usize::MAX;
                self.analysis_marks = Default::default();
                crate::artwork::show(window, None);
            }
        }
        self.offer_reconnect(window, &snapshot);
        self.generation = snapshot.generation;
        if snapshot.queue_revision != self.queue_revision {
            window.set_tracks(Tracks::from_snapshot(&snapshot));
            window.set_library_duration(crate::library_duration::total(&snapshot.tracks).into());
            self.queue_revision = snapshot.queue_revision;
        }
        self.refresh_analysis_marks(window, &snapshot);
        let artwork_next = snapshot.display_next && snapshot.audible_next.is_some();
        if snapshot.cover_revision != self.cover_revision
            || snapshot.next_cover_revision != self.next_cover_revision
            || artwork_next != self.artwork_next
        {
            if artwork_next != self.artwork_next {
                crate::artwork::show(window, None);
            }
            crate::artwork::update(window, &snapshot);
            self.cover_revision = snapshot.cover_revision;
            self.next_cover_revision = snapshot.next_cover_revision;
            self.artwork_next = artwork_next;
        }
        window.set_analysis_enabled(
            snapshot
                .audible_next
                .filter(|_| artwork_next)
                .map(|next| next.index)
                .or(snapshot.current)
                .and_then(|index| snapshot.tracks.get(index))
                .is_some(),
        );
        show_snapshot(window, &snapshot);
        if snapshot.reconnect.is_some() && self.picker.is_some() {
            window.set_state_label("Reconnecting to network audio…".into());
        }
        self.spectrum.observe(window, &snapshot);
        let error = self.local_error.as_ref().or(snapshot.error.as_ref());
        window.set_error_message(error.map(String::as_str).unwrap_or("").into());
        if self.session.is_finished() && !snapshot.finished {
            window
                .set_error_message("Playback worker stopped unexpectedly; reopen ReSolibre".into());
        }
    }

    /// Exposes the single bounded inbox to both native window hosts.
    pub fn import_inbox(&self) -> Rc<RefCell<crate::file_import::Inbox>> {
        self.imports.inbox.clone()
    }

    /// Expand dropped folders without blocking playback and ignore empty results.
    fn poll_import(&mut self, window: &PlayerWindow) {
        if let Some(notice) = self.imports.take_notice() {
            self.local_error = Some(notice.into());
        }
        if let Some(result) = self.imports.poll() {
            match result {
                Ok(ready) if ready.selection.paths.is_empty() => {
                    window.set_import_status("".into());
                    self.imports.finish();
                }
                Ok(ready) => {
                    self.offer_import(
                        window,
                        LibraryImport::Local(ready.selection.paths),
                        ready.target == crate::file_import::Target::Playlist,
                        ready.position,
                    );
                }
                Err(error) => {
                    eprintln!("warn: {error}");
                    self.local_error = Some(error.into());
                    window.set_import_status("".into());
                    self.imports.finish();
                }
            }
        }
        if self.imports.scanning() {
            window.set_import_status("Reading dropped files and folders…".into());
        }
        window.set_picking(self.imports.reserved());
    }

    /// Hold one complete selection until the receiving window confirms a Library operation.
    fn offer_import(
        &mut self,
        window: &PlayerWindow,
        batch: LibraryImport,
        library: bool,
        position: (f32, f32),
    ) {
        if self.pending_import.is_some() {
            return;
        }
        if window.get_external() {
            if self.picker.is_none() {
                self.imports.finish();
                window.set_picking(false);
            }
            window.set_import_status("".into());
            window.set_error_message("Switch to This PC to import music".into());
            return;
        }

        self.local_error = None;
        let snapshot = self.session.snapshot();
        let saved = snapshot.library.as_ref().unwrap_or(&snapshot.saved);
        let direct_play =
            matches!(&batch, LibraryImport::Network(selection) if selection.starts_playback());
        self.pending_import = Some(batch);
        if saved.paths.is_empty() || direct_play {
            self.choose_import(window, 0);
            return;
        }
        if let Some(picker) = &self.picker {
            picker.import_menu(true);
        } else {
            window.set_drop_playlist(library && window.get_playlist_visible());
            window.set_drop_x(position.0);
            window.set_drop_y(position.1);
            window.set_drop_menu(true);
            window.set_import_status("Add music or replace the library?".into());
        }
    }

    /// Consumes one menu decision through shared session commands; dismissal changes nothing.
    fn choose_import(&mut self, window: &PlayerWindow, choice: i32) {
        if choice != -1 && choice != 0 && choice != 1 {
            return;
        }
        let choice = if window.get_external() { -1 } else { choice };
        if choice >= 0 && (self.close_started.is_some() || self.restoring()) {
            return;
        }
        let Some(ready) = self.pending_import.take() else {
            return;
        };
        window.set_drop_menu(false);
        window.set_import_status("".into());
        if let Some(picker) = &self.picker {
            picker.import_menu(false);
        } else {
            window.set_picking(false);
            self.imports.finish();
            if let Some(browser) = &mut self.background {
                browser.finish_decision();
            }
        }
        if choice == -1 {
            return;
        }
        let command = match ready {
            LibraryImport::Local(paths) | LibraryImport::Open(paths) if choice == 1 => {
                Command::Replace(paths)
            }
            LibraryImport::Open(paths) => Command::Open(paths),
            LibraryImport::Folder(paths) => Command::ImportFolder {
                paths,
                replace: choice == 1,
            },
            LibraryImport::Local(paths) => Command::Add(paths),
            LibraryImport::Network(batch) => Command::ImportNetwork {
                batch,
                replace: choice == 1,
            },
        };
        self.submit(window, command);
        if self.picker.is_some() && !window.get_playlist_visible() {
            window.invoke_show_library();
        }
    }
}

/// Converts finite engine seconds into a display without claiming physical audio position.
pub(crate) fn clock_label(seconds: Option<f64>) -> String {
    match seconds {
        Some(value) if value.is_finite() && value >= 0.0 => {
            let total = value.min(u32::MAX as f64) as u64;
            format!("{}:{:02}", total / 60, total % 60)
        }
        _ => "—:—".into(),
    }
}

/// Updates display properties; queue models are replaced only on queue revisions.
fn show_snapshot(window: &PlayerWindow, snapshot: &Snapshot) {
    crate::equalizer::show(window, snapshot);
    crate::playback_edges::show(window, snapshot);
    let incoming = snapshot.audible_next;
    let display_next = snapshot.display_next && incoming.is_some();
    if snapshot.network && (snapshot.current.is_none() || snapshot.catalog_preview.is_some()) {
        let title = snapshot
            .catalog_preview
            .as_ref()
            .map_or("Network track", |item| item.title.as_str());
        window.set_track_title(title.into());
    } else if let Some(track) = snapshot
        .current
        .and_then(|index| snapshot.tracks.get(index))
    {
        window.set_track_title(track.title.as_str().into());
    } else {
        window.set_track_title("Your music. Ready when you are.".into());
    }
    let incoming_title = incoming
        .and_then(|next| snapshot.tracks.get(next.index))
        .map(|track| track.title.as_str())
        .unwrap_or("");
    window.set_incoming_title(incoming_title.into());
    window.set_title_mix_progress(if display_next {
        1.0
    } else {
        incoming.map_or(0.0, |next| next.gain as f32)
    });
    let label = match snapshot.state {
        SessionState::Idle => "Open a local audio file to begin",
        SessionState::Loading => "Loading local audio…",
        SessionState::Playing => "Playing · Local audio",
        SessionState::Paused => "Paused · Local audio",
        SessionState::Stopped => "Stopped · Play to restart",
        SessionState::Ended => "Playback finished · Play to restart",
        SessionState::Failed => "Playback failed · Play to retry, or choose another track",
    };
    let label = if snapshot.network {
        match snapshot.state {
            SessionState::Loading => "Connecting to network audio…",
            SessionState::Playing => "Playing · Network audio",
            SessionState::Paused => "Paused · Network audio",
            _ => label,
        }
    } else {
        label
    };
    let label = match snapshot.scanning {
        Some(resolibre_core::session::ScanDirection::Forward) => "Scanning forward · 3×",
        Some(resolibre_core::session::ScanDirection::Backward) => "Scanning backward · 3×",
        None => label,
    };
    let label = match snapshot.edge_status {
        resolibre_audio::session::EdgeStatus::Pending => "Detecting track edges…",
        resolibre_audio::session::EdgeStatus::Unavailable => {
            "TRIM/FADE unavailable · Original audio"
        }
        _ => label,
    };
    window.set_state_label(label.into());
    crate::track_info::show(window, snapshot);
    window.set_playing(snapshot.state == SessionState::Playing);
    window.set_can_play(snapshot.network || !snapshot.tracks.is_empty());
    window.set_can_seek(if display_next {
        incoming.is_some_and(|next| next.seekable)
    } else {
        snapshot.seekable && snapshot.duration.is_some()
    });
    window.set_can_previous(snapshot.can_previous);
    window.set_previous_navigates(snapshot.previous_navigates);
    window.set_can_next(snapshot.can_next);
    window.set_shuffle(snapshot.shuffle);
    window.set_repeat_mode(match snapshot.repeat {
        RepeatMode::Off => crate::RepeatState::Off,
        RepeatMode::All => crate::RepeatState::All,
        RepeatMode::One => crate::RepeatState::One,
    });
    let displayed_index = if display_next {
        incoming.map(|next| next.index)
    } else {
        snapshot.current
    };
    let other_index = incoming.and_then(|next| {
        if display_next {
            snapshot.current
        } else {
            Some(next.index)
        }
    });
    let displayed_position = if display_next {
        incoming.map(|next| next.position)
    } else {
        snapshot.position
    };
    let displayed_duration = if display_next {
        incoming.map(|next| next.duration)
    } else {
        snapshot.duration
    };
    window.set_current(displayed_index.map(|index| index as i32).unwrap_or(-1));
    window.set_other_current(other_index.map(|index| index as i32).unwrap_or(-1));
    window.set_position(displayed_position.unwrap_or(0.0) as f32);
    window.set_duration(displayed_duration.unwrap_or(1.0) as f32);
    window.set_time_label(clock_label(displayed_position).into());
    window.set_duration_label(clock_label(displayed_duration).into());
    let mix_remaining = if display_next && snapshot.mix_enabled {
        incoming
            .and_then(|next| next.mix_region)
            .and_then(|_| snapshot.mix_region.zip(snapshot.position))
            .and_then(|(region, position)| {
                let remaining = region.end - position;
                remaining.is_finite().then_some(remaining.max(0.0))
            })
    } else {
        None
    };
    let mix_remaining_label = mix_remaining
        .map(|seconds| format!("MIX ≈{}", clock_label(Some(seconds.ceil()))))
        .unwrap_or_default();
    window.set_mix_remaining_label(mix_remaining_label.into());
    window.set_volume(snapshot.volume.percent() as f32);
}

/// Binds a transport action without retaining a strong UI reference in its callbacks.
fn transport(
    window: &PlayerWindow,
    controller: &Rc<RefCell<Controller>>,
    action: fn() -> Command,
) -> impl Fn() + 'static {
    let weak = window.as_weak();
    let controller = Rc::clone(controller);
    move || {
        if let Some(window) = weak.upgrade() {
            submit(&window, &controller, action());
        }
    }
}

/// Wires controls once; changing lower panels never reconstructs the session.
pub fn connect(window: &PlayerWindow, controller: &Rc<RefCell<Controller>>) {
    {
        window.set_network_available(true);
        let owner = Rc::downgrade(controller);
        let weak = window.as_weak();
        window.on_open_network(move |address, user, password| {
            let (Some(window), Some(owner)) = (weak.upgrade(), owner.upgrade()) else {
                return "Session unavailable".into();
            };
            match resolibre_audio::network::NetworkTrack::new(&address, &user, &password) {
                Ok(track) => {
                    owner
                        .borrow_mut()
                        .submit(&window, Command::OpenNetwork(track));
                    "".into()
                }
                Err(message) => message.into(),
            }
        });
    }
    let weak = window.as_weak();
    let owner = Rc::downgrade(controller);
    window.on_choose_library_order(move |order| {
        let (Some(window), Some(owner)) = (weak.upgrade(), owner.upgrade()) else {
            return;
        };
        if window.get_external() || !window.get_playlists_label().is_empty() {
            return;
        }
        let command = Command::SetLibraryOrder(order.into());
        if owner.borrow_mut().try_submit(&window, command) {
            window.set_library_order(order);
        }
    });
    let reset_window = window.as_weak();
    let reset_controller = controller.clone();
    window.on_reset_application(move || {
        if let Some(window) = reset_window.upgrade() {
            reset_controller.borrow_mut().request_reset(&window);
        }
    });
    window.set_settings_loading(controller.borrow().restoring());
    window.set_reduced_motion(std::env::var_os("RESOUL_REDUCED_MOTION").is_some());
    let weak = window.as_weak();
    let owner = Rc::downgrade(controller);
    window.on_drop_choice(move |choice| {
        if let (Some(window), Some(controller)) = (weak.upgrade(), owner.upgrade())
            && window.get_drop_menu()
        {
            controller.borrow_mut().choose_import(&window, choice);
        }
    });
    playlists::connect(window, controller);
    crate::equalizer::connect(window, controller);
    crate::transport_scan::connect(window, controller);
    crate::playback_edges::connect(window, controller);
    window.on_toggle_mute(transport(window, controller, || Command::ToggleMute));
    let weak = window.as_weak();
    let controls = Rc::clone(controller);
    window.on_adjust_volume(move |delta| {
        if let Some(window) = weak.upgrade() {
            submit(&window, &controls, Command::AdjustVolume(delta as i32));
        }
    });
    let weak = window.as_weak();
    let controls = Rc::clone(controller);
    window.on_seek_relative(move |delta| {
        if let Some(window) = weak.upgrade() {
            let generation = controls.borrow().generation;
            submit(
                &window,
                &controls,
                Command::SeekRelative {
                    generation,
                    seconds: delta as i32,
                },
            );
        }
    });
    window.on_play_pause(transport(window, controller, || Command::TogglePause));
    window.on_stop(transport(window, controller, || Command::Stop));
    window.on_analyze_all(transport(window, controller, || Command::AnalyzeAll));
    window.on_cancel_library_analysis(transport(window, controller, || Command::CancelAllAnalysis));
    let weak = window.as_weak();
    let controls = Rc::clone(controller);
    window.on_edit_selection(move |selected, remove| {
        use slint::Model;
        let Some(window) = weak.upgrade() else { return };
        let Ok(ids) = selected
            .iter()
            .map(|id| id.parse::<u64>())
            .collect::<Result<Vec<_>, _>>()
        else {
            return;
        };
        let command = if remove {
            Command::RemoveTracks(ids)
        } else {
            Command::AnalyzeTracks(ids)
        };
        submit(&window, &controls, command);
    });
    let weak = window.as_weak();
    let controls = Rc::clone(controller);
    window.on_analyze_track(move |id| {
        if let (Some(window), Ok(id)) = (weak.upgrade(), id.parse::<u64>()) {
            submit(&window, &controls, Command::AnalyzeTrack { id });
        }
    });
    window.on_toggle_shuffle(transport(window, controller, || {
        Command::Queue(QueueAction::ToggleShuffle)
    }));
    window.on_cycle_repeat(transport(window, controller, || {
        Command::Queue(QueueAction::CycleRepeat)
    }));
    window.on_next(transport(window, controller, || Command::Next));
    window.on_previous(transport(window, controller, || Command::Previous));
    // Gesture state is independent: a snapshot can disable/cancel the slider while
    // the controller is already borrowed for refresh. Cancellation must not reborrow it.
    let remote_gesture = Rc::new(Cell::new(None));
    let remote = Rc::clone(&remote_gesture);
    let gesture_generation = Rc::new(Cell::new(None));
    let incoming_gesture = Rc::new(Cell::new(false));
    let incoming_target = Rc::new(Cell::new(None::<f64>));
    let incoming_id = Rc::new(Cell::new(None::<u64>));
    let gesture = Rc::clone(&gesture_generation);
    let incoming = Rc::clone(&incoming_gesture);
    let track_id = Rc::clone(&incoming_id);
    let controls = Rc::clone(controller);
    window.on_seek_started(move || {
        let controls = controls.borrow();
        gesture.set(Some(controls.generation));
        remote.set(controls.devices.as_ref().and_then(|hub| hub.seek_target()));
        let snapshot = controls.snapshot();
        incoming.set(
            snapshot.display_next && !controls.devices.as_ref().is_some_and(|hub| hub.external()),
        );
        track_id.set(
            snapshot
                .audible_next
                .filter(|_| snapshot.display_next)
                .and_then(|next| snapshot.tracks.get(next.index))
                .map(|track| track.id),
        );
    });
    let gesture = Rc::clone(&gesture_generation);
    let incoming = Rc::clone(&incoming_gesture);
    let target = Rc::clone(&incoming_target);
    let track_id = Rc::clone(&incoming_id);
    let controls = Rc::clone(controller);
    let weak = window.as_weak();
    let remote = Rc::clone(&remote_gesture);
    window.on_seek_ended(move || {
        // Only the final pointer position crosses the link. A local gesture stays local.
        if let Some(selected) = remote.take() {
            if let Some(seconds) = target.take()
                && let Some(window) = weak.upgrade()
                && let Some(hub) = controls.borrow_mut().devices.as_mut()
                && hub.seek_target() == Some(selected)
            {
                hub.send(
                    &window,
                    Command::Seek {
                        generation: gesture.get().unwrap_or_default(),
                        seconds,
                    },
                );
            }
        } else if incoming.replace(false)
            && let Some(seconds) = target.take()
            && let Some(window) = weak.upgrade()
            && !window.get_external()
        {
            let snapshot = controls.borrow().snapshot();
            let generation = if snapshot
                .current
                .and_then(|index| snapshot.tracks.get(index))
                .is_some_and(|track| Some(track.id) == track_id.get())
            {
                snapshot.generation
            } else {
                gesture.get().unwrap_or(snapshot.generation)
            };
            submit(
                &window,
                &controls,
                Command::Seek {
                    generation,
                    seconds,
                },
            );
        }
        gesture.set(None);
        track_id.set(None);
    });
    let weak = window.as_weak();
    let controls = Rc::clone(controller);
    window.on_seek(move |seconds| {
        if let Some(window) = weak.upgrade() {
            if remote_gesture.get().is_some() || incoming_gesture.get() {
                incoming_target.set(Some(seconds as f64));
                return;
            }
            if gesture_generation.get().is_some() && window.get_external() {
                return;
            }
            let generation = gesture_generation
                .get()
                .unwrap_or(controls.borrow().generation);
            submit(
                &window,
                &controls,
                Command::Seek {
                    generation,
                    seconds: seconds as f64,
                },
            );
        }
    });
    let weak = window.as_weak();
    let controls = Rc::clone(controller);
    window.on_change_volume(move |percent| {
        if let (Some(window), Some(volume)) = (weak.upgrade(), Volume::from_percent(percent as f64))
        {
            submit(&window, &controls, Command::Volume(volume));
        }
    });
    let weak = window.as_weak();
    let controls = Rc::clone(controller);
    window.on_glide_volume(move |percent| {
        if let (Some(window), Some(volume)) = (weak.upgrade(), Volume::from_percent(percent as f64))
        {
            submit(&window, &controls, Command::GlideVolume(volume));
        }
    });
    let weak = window.as_weak();
    let controls = Rc::clone(controller);
    window.on_select_track(move |id| {
        if let Some(window) = weak.upgrade()
            && window.get_external()
        {
            if let Some(hub) = controls.borrow_mut().devices.as_mut() {
                hub.select(&window, &id);
            }
        } else {
            queue_action(&weak, &controls, id, QueueAction::Select);
        }
    });
    let weak = window.as_weak();
    let controls = Rc::clone(controller);
    window.on_remove_track(move |id| queue_action(&weak, &controls, id, QueueAction::Remove));
    let weak = window.as_weak();
    let controls = Rc::clone(controller);
    window.on_move_track(move |id, forward| {
        queue_action(&weak, &controls, id, |id| QueueAction::Move { id, forward });
    });
    let weak = window.as_weak();
    let controls = Rc::clone(controller);
    window.on_reorder_track(move |id, target, after| {
        if let Ok(target) = target.parse::<u64>() {
            queue_action(&weak, &controls, id, |id| QueueAction::MoveTo {
                id,
                target,
                after,
            });
        }
    });
    let weak = window.as_weak();
    let controls = Rc::clone(controller);
    window.on_open_files(move || {
        if let Some(window) = weak.upgrade() {
            controls.borrow_mut().pick(&window, false);
        }
    });
    let weak = window.as_weak();
    let controls = Rc::clone(controller);
    window.on_add_files(move || {
        if let Some(window) = weak.upgrade() {
            controls.borrow_mut().pick(&window, true);
        }
    });
    let weak = window.as_weak();
    let resize_timer = slint::Timer::default();
    window.on_eq_visibility_changed(move |_| {
        if let Some(window) = weak.upgrade() {
            let size = window
                .window()
                .size()
                .to_logical(window.window().scale_factor());
            resize_for_equalizer(&window, &resize_timer, size.width);
        }
    });
}

#[cfg(test)]
mod mix_view_tests {
    use super::*;
    use resolibre_audio::session::{AudibleNext, TrackLabel};
    use resolibre_core::playback_edges::PlaybackRegion;

    /// The incoming title becomes fully visible near overlap start instead of fading through the whole mix.
    #[test]
    fn title_switches_early_without_an_empty_middle() {
        use i_slint_backend_testing::ElementHandle;

        i_slint_backend_testing::init_no_event_loop();
        let window = PlayerWindow::new().unwrap();
        window.show().unwrap();
        window.set_track_title("Outgoing".into());
        window.set_incoming_title("Incoming".into());
        window.set_title_mix_progress(0.01);
        assert!(
            ElementHandle::find_by_accessible_label(&window, "Show current track in library")
                .next()
                .is_some()
        );
        window.set_title_mix_progress(0.1);
        assert!(
            ElementHandle::find_by_accessible_label(&window, "Show incoming track in library")
                .next()
                .is_some()
        );
    }

    /// Overlap highlights both occurrences; Next changes the displayed track and seek timeline without audio handover.
    #[test]
    fn incoming_focus_switches_display_without_changing_session_identity() {
        i_slint_backend_testing::init_no_event_loop();
        let window = PlayerWindow::new().unwrap();
        let tracks = [
            TrackLabel {
                network: false,
                lossless: false,
                id: 1,
                title: "Outgoing".into(),
                search_text: String::new(),
                duration_seconds: Some(16),
            },
            TrackLabel {
                network: false,
                lossless: false,
                id: 2,
                title: "Incoming".into(),
                search_text: String::new(),
                duration_seconds: Some(16),
            },
        ];
        let mut snapshot = Snapshot {
            tracks: tracks.into(),
            current: Some(0),
            state: SessionState::Playing,
            position: Some(12.0),
            duration: Some(16.0),
            seekable: true,
            can_next: true,
            mix_enabled: true,
            mix_region: Some(PlaybackRegion {
                start: 8.0,
                end: 15.0,
            }),
            audible_next: Some(AudibleNext {
                index: 1,
                position: 2.0,
                duration: 16.0,
                gain: 0.4,
                mix_region: Some(PlaybackRegion {
                    start: 0.0,
                    end: 7.0,
                }),
                seekable: true,
                stream_info: None,
            }),
            ..Default::default()
        };
        show_snapshot(&window, &snapshot);
        assert_eq!(window.get_current(), 0);
        assert_eq!(window.get_other_current(), 1);
        assert_eq!(window.get_track_title(), "Outgoing");
        assert_eq!(window.get_incoming_title(), "Incoming");
        assert!((window.get_title_mix_progress() - 0.4).abs() < 0.001);
        assert_eq!(window.get_position(), 12.0);
        assert_eq!(window.get_mix_remaining_label(), "");

        snapshot.display_next = true;
        show_snapshot(&window, &snapshot);
        assert_eq!(window.get_current(), 1);
        assert_eq!(window.get_other_current(), 0);
        assert_eq!(window.get_position(), 2.0);
        assert_eq!(window.get_duration(), 16.0);
        assert_eq!(window.get_title_mix_progress(), 1.0);
        assert!(window.get_can_seek());
        assert_eq!(window.get_mix_remaining_label(), "MIX ≈0:03");

        snapshot.current = Some(1);
        snapshot.audible_next = None;
        snapshot.display_next = false;
        snapshot.position = Some(3.0);
        show_snapshot(&window, &snapshot);
        assert_eq!(window.get_current(), 1);
        assert_eq!(window.get_other_current(), -1);
        assert_eq!(window.get_track_title(), "Incoming");
        assert_eq!(window.get_title_mix_progress(), 0.0);
        assert!(window.get_can_seek());
        assert_eq!(window.get_mix_remaining_label(), "");
    }
}

/// Expands before the drawer slides out, but shrinks only after its closing animation.
/// Restarting this one-shot timer cancels obsolete sizes during rapid reversals.
pub(crate) fn resize_for_equalizer(window: &PlayerWindow, timer: &slint::Timer, width: f32) {
    if window.get_initializing() {
        timer.stop();
        let height = window.invoke_window_height_for_eq(window.get_eq_expanded());
        window
            .window()
            .set_size(slint::LogicalSize::new(window.get_initial_width(), height));
        return;
    }
    let weak = window.as_weak();
    let closing_delay = if window.get_eq_expanded() {
        0
    } else {
        window.get_drawer_duration().max(0) as u64
    };
    timer.start(
        slint::TimerMode::SingleShot,
        Duration::from_millis(closing_delay + 16),
        move || {
            if let Some(window) = weak.upgrade()
                && !window.get_closing()
            {
                let height = window.invoke_window_height_for_eq(window.get_eq_expanded());
                window
                    .window()
                    .set_size(slint::LogicalSize::new(width, height));
            }
        },
    );
}

/// Converts an opaque display ID at one boundary and dispatches the shared queue action.
fn queue_action(
    window: &slint::Weak<PlayerWindow>,
    controller: &Rc<RefCell<Controller>>,
    id: slint::SharedString,
    action: impl FnOnce(u64) -> QueueAction,
) {
    if let Some(window) = window.upgrade()
        && let Ok(id) = id.parse::<u64>()
    {
        submit(&window, controller, Command::Queue(action(id)));
    }
}

#[cfg(test)]
#[path = "session_restore_tests.rs"]
mod session_restore_tests;
