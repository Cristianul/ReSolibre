//! Devices chooses a destination. The local audio owner runs independently of the visible player.
mod projection;
mod routing;
pub(crate) mod vault;
use crate::{Devices, PlayerWindow, SuggestedDevice, TrackRow, presentation::Controller};
use resolibre_audio::session::{Command, Snapshot};
use resolibre_link::{Action, Endpoint, State};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant},
};

pub(crate) struct Hub {
    endpoint: Endpoint,
    dialog: Devices,
    target: Option<u64>,
    requested: Option<bool>,
    previous: bool,
    peer: Option<State>,
    page: Option<(u64, u64)>,
    rows: Rc<VecModel<TrackRow>>,
    identity: Option<(u64, u64, Option<usize>)>,
    catalog: projection::Catalog,
    revision: u64,
    image_key: Option<(u64, u64, bool)>,
    image: std::sync::Arc<str>,
    prompt: String,
    next: Instant,
    warning: String,
    unmuted: u8,
    suggestions: Vec<resolibre_link::Suggestion>,
}

impl Hub {
    /// Start a receiver that can resume only a previously verified connection.
    fn new(dialog: Devices) -> Self {
        Self {
            endpoint: Endpoint::remembered(false, "ReSolibre PC", vault::Store),
            dialog,
            target: None,
            requested: None,
            previous: false,
            peer: None,
            page: None,
            rows: Rc::default(),
            identity: None,
            catalog: Default::default(),
            revision: 0,
            image_key: None,
            image: "".into(),
            prompt: String::new(),
            next: Instant::now(),
            warning: String::new(),
            unmuted: 50,
            suggestions: Vec::new(),
        }
    }

    /// Only confirmed peers with a valid state can initiate a saved catalog login.
    pub fn authenticated_session(&self) -> Option<u64> {
        self.endpoint
            .link
            .has_authenticated_peer()
            .then_some(self.endpoint.session)
    }

    /// Prevent late approvals and let an in-flight revocation finish before shutdown.
    pub fn closing(&self) -> bool {
        self.endpoint.closing()
    }

    /// Keep a disconnected remote isolated until reauthenticated or explicitly switched.
    pub fn external(&self) -> bool {
        self.target.is_some()
    }

    /// Capture the displayed occurrence so a drag cannot move a replacement track.
    pub fn seek_target(&self) -> Option<(u64, u64)> {
        Some((self.target?, self.peer.as_ref()?.revision))
    }

    /// Force the local artwork and Library to be rebuilt once when returning to this PC.
    pub fn restoring(&mut self) -> bool {
        std::mem::take(&mut self.previous)
    }

    /// Compare the exact session and catalog before translating a row selection.
    pub fn select(&mut self, w: &PlayerWindow, id: &str) {
        let Some((session, catalog)) = self.page else {
            return;
        };
        if let Some(index) = id
            .strip_prefix(&format!("peer-{session}-{catalog}-"))
            .and_then(|v| v.parse().ok())
        {
            self.transmit(w, Action::Select(index));
        }
    }

    /// Convert visible commands without executing any of them against the local session.
    pub fn send(&mut self, w: &PlayerWindow, command: Command) {
        let Some(peer) = &self.peer else { return };
        if matches!(command, Command::ToggleMute) {
            let volume = if peer.volume == 0 {
                self.unmuted
            } else {
                self.unmuted = peer.volume;
                0
            };
            self.transmit(w, Action::Volume(volume));
        } else if let Some(action) = routing::action(peer, command) {
            self.transmit(w, action);
        } else {
            w.set_error_message("Available on this PC only".into());
        }
    }

    /// Reject controls if the displayed state was disconnected or replaced during a gesture.
    fn transmit(&self, w: &PlayerWindow, action: Action) {
        let Some(peer) = &self.peer else { return };
        let volume = match &action {
            Action::Volume(value) => Some(*value),
            _ => None,
        };
        if self.target != Some(self.endpoint.session)
            || !self.endpoint.link.send(peer.revision, action)
        {
            w.set_error_message("Device busy or track changed".into());
        } else {
            if let Some(value) = volume {
                w.set_volume(value.into());
            }
            w.set_error_message("".into());
        }
    }

    /// Populate the ordinary searchable Library incrementally without cloning an entire queue.
    fn library(&mut self, w: &PlayerWindow, peer: &State) {
        let session = self.endpoint.session;
        let catalog = peer.catalog;
        if self.page != Some((session, catalog)) {
            self.page = Some((session, catalog));
            self.rows = Rc::default();
            w.set_tracks(ModelRc::from(self.rows.clone()));
        }
        let offset = self.rows.row_count();
        if offset < self.endpoint.link.loaded() {
            let batch = self.endpoint.link.rows(catalog, offset);
            let rows = batch.into_iter().enumerate().map(|(i, row)| {
                let index = i + offset;
                TrackRow {
                    id: format!("peer-{session}-{catalog}-{index}").into(),
                    title: row.title.as_str().into(),
                    search_text: row.title.to_lowercase().into(),
                    duration: crate::library_duration::track(
                        (row.duration > 0).then_some(row.duration),
                    )
                    .into(),
                    number: (index + 1).to_string().into(),
                }
            });
            self.rows.extend(rows);
        }
        w.set_library_duration(w.get_device_name());
        let loaded = self.rows.row_count();
        w.set_analysis_summary(if loaded < peer.total as usize {
            format!("{loaded} / {} loaded", peer.total).into()
        } else {
            "".into()
        });
    }

    /// Drop any prior device's private content before showing the disconnected state.
    fn clear(&mut self, w: &PlayerWindow) {
        self.peer = None;
        self.page = None;
        self.rows = Rc::default();
        w.set_tracks(ModelRc::default());
        crate::artwork::show(w, None);
        w.set_analysis_summary("".into());
        w.set_library_duration("".into());
        w.set_error_message("".into());
    }

    /// Refresh the same main window, with stale peer actions disabled on loss of connection.
    fn display(&mut self, w: &PlayerWindow, peer: Option<State>) {
        if peer.is_some()
            && self.peer.is_none()
            && self.requested.is_none()
            && self.endpoint.external()
        {
            self.requested = Some(true);
        }
        if let Some(external) = self.requested.take() {
            self.clear(w);
            self.target = external.then_some(self.endpoint.session);
            w.set_external(external);
            self.dialog.set_external(external);
            if external {
                w.set_device_name(self.dialog.get_device());
            }
        }
        if !self.external() {
            return;
        }
        self.previous = true;
        let Some(peer) = peer.filter(|_| self.target == Some(self.endpoint.session)) else {
            if self.peer.is_some() {
                self.clear(w);
            }
            projection::render(w, &State::default());
            w.set_track_title("Disconnected · choose Devices".into());
            w.set_device_name("Devices".into());
            return;
        };
        if self.peer.as_ref().and_then(|s| s.cover.as_ref()) != peer.cover.as_ref() {
            if let Some(bytes) = peer.cover.as_deref().and_then(resolibre_link::pixels) {
                let side = resolibre_link::SIDE as u32;
                let image = slint::SharedPixelBuffer::<slint::Rgb8Pixel>::clone_from_slice(
                    &bytes, side, side,
                );
                w.set_cover_image(slint::Image::from_rgb8(image));
                w.set_has_cover(true);
            } else {
                crate::artwork::show(w, None);
            }
        }
        self.library(w, &peer);
        projection::render(w, &peer);
        self.peer = Some(peer);
    }

    /// Keep a stable list during pointer gestures and refresh only on actual presence changes.
    fn show_suggestions(&mut self) {
        let suggestions = self.endpoint.suggestions();
        if suggestions != self.suggestions {
            let rows = suggestions
                .iter()
                .map(|row| SuggestedDevice {
                    name: row.name.as_str().into(),
                    address: row.address.as_str().into(),
                })
                .collect::<Vec<_>>();
            self.dialog
                .set_suggestions(ModelRc::new(VecModel::from(rows)));
            self.suggestions = suggestions;
        }
        let (address, _) = self.endpoint.network();
        self.dialog.set_local_address(address.into());
        self.dialog.set_discovering(self.endpoint.discovering);
    }

    /// Open a small approval prompt even if the device picker was closed.
    fn prompt(&mut self, status: &str, connected: bool) {
        let comparing = status.starts_with("Compare ");
        let verifying = status.starts_with("Verifying ");
        let (count, storage) = self.endpoint.pairings();
        self.dialog.set_pairings(count as i32);
        self.dialog.set_storage(storage.into());
        self.dialog.set_device(self.endpoint.link.device().into());
        self.dialog.set_incoming(self.endpoint.incoming);
        self.dialog.set_compare(comparing || verifying);
        self.dialog.set_pending(verifying || status == "Connecting");
        self.dialog.set_connected(connected);
        self.dialog.set_status(status.into());
        if !connected && !comparing && !verifying {
            self.show_suggestions();
        }
        let warning = if !self.warning.is_empty() {
            self.warning.as_str()
        } else if !self.endpoint.notice.is_empty() {
            self.endpoint.notice.as_str()
        } else {
            self.endpoint.network().1
        };
        self.dialog.set_warning(warning.into());
        if comparing && self.prompt != status {
            self.prompt = status.into();
            self.warning.clear();
            if self.dialog.show().is_err() {
                self.endpoint.disconnect();
            }
        }
    }

    /// Pump both directions independently of popup visibility or selected playback destination.
    pub fn tick(
        &mut self,
        w: &PlayerWindow,
        s: &Snapshot,
        picker: Option<&crate::picker::music::Explorer>,
        background: Option<&mut crate::picker::music::Browser>,
    ) -> Option<Command> {
        if self.next > Instant::now() && self.requested.is_none() {
            return None;
        }
        self.next = Instant::now() + Duration::from_millis(95);
        self.endpoint.poll();
        let (status, peer) = self.endpoint.view();
        self.prompt(&status, peer.is_some());
        self.display(w, peer);
        if status != "Connected" {
            return None;
        }
        let offset = self.endpoint.link.offset();
        let catalog = self.catalog.observe(s, offset, Instant::now());
        let key = (s.generation, self.catalog.structure, s.current);
        if self.identity != Some(key) {
            self.identity = Some(key);
            self.revision += 1;
        }
        let art = (s.generation, s.cover_revision, s.cover_pending);
        if self.image_key != Some(art) {
            self.image_key = Some(art);
            self.image = projection::cover_pixels(s).into();
        }
        let link = &self.endpoint.link;
        let mut state = projection::state(s, self.revision, offset, self.image.clone());
        state.catalog = catalog;
        state.service = picker
            .and_then(|p| p.service_page())
            .or_else(|| background.as_ref()?.remote_page());
        match link.update(state)? {
            Action::Service { page, intent } => {
                if let Some(browser) = background.filter(|browser| browser.active()) {
                    browser.browse(page, intent);
                } else {
                    picker?.browse(page, intent);
                }
                None
            }
            action => routing::command(s, action),
        }
    }
}

/// Keep pairing and playback alive after dismissing the picker. Closing a pending request rejects it.
pub fn connect(window: &PlayerWindow, controller: &Rc<RefCell<Controller>>) {
    let Ok(dialog) = Devices::new() else {
        eprintln!("warn: Devices unavailable");
        return;
    };
    let owner = Rc::downgrade(controller);
    dialog.on_pair(move |ip| {
        if let Some(owner) = owner.upgrade()
            && let Some(h) = owner.borrow_mut().devices.as_mut()
        {
            h.warning = h.endpoint.open(&ip).err().unwrap_or("").into();
        }
    });
    let owner = Rc::downgrade(controller);
    dialog.on_confirm(move |code| {
        if let Some(owner) = owner.upgrade()
            && let Some(h) = owner.borrow().devices.as_ref()
        {
            h.endpoint.link.confirm(&code);
        }
    });
    let owner = Rc::downgrade(controller);
    dialog.on_forget(move |all| {
        if let Some(owner) = owner.upgrade()
            && let Some(h) = owner.borrow_mut().devices.as_mut()
        {
            h.endpoint.forget(all);
            h.warning.clear();
            h.requested = Some(false);
        }
    });
    let owner = Rc::downgrade(controller);
    dialog.on_disconnect(move || {
        if let Some(owner) = owner.upgrade()
            && let Some(h) = owner.borrow_mut().devices.as_mut()
        {
            h.endpoint.disconnect();
            if h.dialog.get_compare() {
                let _ = h.dialog.hide();
            }
        }
    });
    let owner = Rc::downgrade(controller);
    dialog.on_add_address(move |ip| {
        if let Some(owner) = owner.upgrade()
            && let Some(h) = owner.borrow_mut().devices.as_mut()
        {
            match h.endpoint.add(&ip) {
                Ok(()) => {
                    h.warning.clear();
                    h.dialog.set_adding(false);
                    h.dialog.set_address("".into());
                    h.show_suggestions();
                }
                Err(message) => h.warning = message.into(),
            }
        }
    });
    let owner = Rc::downgrade(controller);
    dialog.on_discover(move |enabled| {
        if let Some(owner) = owner.upgrade()
            && let Some(h) = owner.borrow_mut().devices.as_mut()
        {
            h.endpoint.discover(enabled);
        }
    });
    let owner = Rc::downgrade(controller);
    dialog.on_select(move |external| {
        if let Some(owner) = owner.upgrade()
            && let Some(h) = owner.borrow_mut().devices.as_mut()
        {
            if external && h.endpoint.view().1.is_none() {
                return;
            }
            h.endpoint.select(h.endpoint.session, external);
            if external || h.external() {
                h.requested = Some(external);
            }
            let _ = h.dialog.hide();
        }
    });
    let owner = Rc::downgrade(controller);
    dialog.window().on_close_requested(move || {
        if let Some(owner) = owner.upgrade()
            && let Some(h) = owner.borrow_mut().devices.as_mut()
            && h.dialog.get_compare()
        {
            h.endpoint.disconnect();
        }
        slint::CloseRequestResponse::HideWindow
    });
    let owner = Rc::downgrade(controller);
    window.on_devices(move || {
        if let Some(owner) = owner.upgrade()
            && let Some(h) = owner.borrow_mut().devices.as_mut()
        {
            h.show_suggestions();
            let _ = h.dialog.show();
        }
    });
    controller.borrow_mut().devices = Some(Hub::new(dialog));
}
