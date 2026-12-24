//! Single-use, mutually confirmed playback sessions. No file or credential API.
mod artwork_transfer;
mod catalog;
mod discovery;
mod endpoint;
pub use discovery::Suggestion;
mod service;
pub use service::{Browse, ServicePage, ServiceRow, service_label};
mod trust;
mod wire;
pub use catalog::{Format, PAGE, RGB, Row, SIDE, artwork, label, pixels};
pub use endpoint::Endpoint;
pub use trust::PairingStore;

use resolibre_core::equalizer::Equalizer;
use serde::{Deserialize, Serialize};
use std::{
    net::Ipv4Addr,
    sync::{Arc, Mutex},
    thread,
};

#[derive(Default, Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct State {
    pub revision: u64,
    pub title: String,
    pub playing: bool,
    pub position: u32,
    pub duration: u32,
    pub volume: u8,
    pub enabled: bool,
    pub bands: [f64; 10],
    pub preamp: f64,
    pub queue: Vec<Row>,
    pub index: Option<u32>,
    pub catalog: u64,
    pub artist: String,
    pub format: Option<Format>,
    pub bpm: Option<f64>,
    #[serde(skip)]
    pub cover: Option<Arc<str>>,
    pub shuffle: bool,
    pub repeat: u8,
    pub trim: bool,
    pub fade: u8,
    pub mix: bool,
    pub first: u32,
    pub total: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<ServicePage>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum Action {
    Service { page: u64, intent: Browse },
    Play(bool),
    Next,
    Stop,
    Shuffle,
    Repeat,
    Trim,
    Fade,
    Mix,
    Previous,
    Seek(u32),
    Volume(u8),
    Select(u32),
    Band { index: usize, db: f64 },
    Preamp(f64),
    Enabled(bool),
}

impl Action {
    /// A fast drag may supersede its own unsent value, never a different control.
    fn replaces(&self, older: &Action) -> bool {
        match (self, older) {
            (Self::Volume(_), Self::Volume(_))
            | (Self::Seek(_), Self::Seek(_))
            | (Self::Preamp(_), Self::Preamp(_)) => true,
            (
                Self::Band { index, .. },
                Self::Band {
                    index: previous, ..
                },
            ) => index == previous,
            _ => false,
        }
    }
}

impl State {
    /// Limit text and decoded values even for an already paired peer.
    fn valid(&self) -> bool {
        self.volume <= 100
            && self.valid_media()
            && self.service.as_ref().is_none_or(ServicePage::valid)
            && self.total <= 50000
            && self.duration <= i32::MAX as u32
            && self.position <= i32::MAX as u32
            && self.first.saturating_add(self.queue.len() as u32) <= self.total
            && Equalizer::new(self.enabled, self.bands, self.preamp).is_ok()
    }
    /// Validate commands against the active queue and current stream.
    pub fn accepts(&self, a: &Action) -> bool {
        match a {
            Action::Service { page, intent } => self
                .service
                .as_ref()
                .is_some_and(|s| s.accepts(*page, intent)),
            Action::Volume(n) => *n <= 100,
            Action::Seek(n) => self.duration > 0 && *n <= self.duration,
            Action::Select(i) => *i < self.total,
            Action::Band { index, db } => *index < 10 && (-12.0..=12.0).contains(db),
            Action::Preamp(db) => (-2.0..=2.0).contains(db),
            _ => true,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    revision: u64,
    action: Action,
}

#[derive(Default)]
struct Shared {
    running: bool,
    discover: bool,
    nearby: Vec<Suggestion>,
    lan_address: String,
    discovery_warning: &'static str,
    name: String,
    device: String,
    offset: usize,
    rows: Vec<Row>,
    status: String,
    confirmed: bool,
    connected: bool,
    resuming: bool,
    stopped: bool,
    local: Option<State>,
    peer: Option<State>,
    artwork: artwork_transfer::Receiver,
    incoming: Option<Request>,
    outgoing: Option<Request>,
    volume_request: Option<Request>,
    volume_preview: Option<(u64, u8, std::time::Instant)>,
    remote_key: Option<[u8; 32]>,
}

#[derive(Default)]
pub struct Link(Arc<Mutex<Shared>>, trust::Trust);

/// Parse only a literal loopback or private address.
fn private_address(address: &str) -> Result<Ipv4Addr, &'static str> {
    let ip: Ipv4Addr = address
        .parse()
        .map_err(|_| "Enter a private IPv4 address")?;
    if ip.is_private() || ip.is_loopback() {
        Ok(ip)
    } else {
        Err("Use a private LAN address")
    }
}

impl Link {
    /// Use the desktop port for direct test peers.
    #[cfg(test)]
    fn start(&mut self, host: bool, address: &str) -> Result<(), &'static str> {
        self.begin(host, address, 43187, "Test device")
    }

    /// Start one connection or receive on one explicitly selected interface.
    fn begin(
        &mut self,
        host: bool,
        address: &str,
        port: u16,
        name: &str,
    ) -> Result<(), &'static str> {
        if self.1.loading() {
            return Err("Loading devices…");
        }
        let ip = private_address(address)?;
        if self.0.lock().map_err(|_| "Connection unavailable")?.running {
            return Err("Disconnect and wait for the previous session to close");
        }
        self.0 = Arc::new(Mutex::new(Shared {
            running: true,
            name: name.into(),
            status: if host {
                "Waiting".into()
            } else {
                "Connecting".into()
            },
            ..Shared::default()
        }));
        let shared = self.0.clone();
        let trust = self.1.clone();
        thread::Builder::new()
            .name("resolibre-link".into())
            .spawn(move || {
                let result = wire::session(host, ip, port, &shared, &trust);
                if let Ok(mut state) = shared.lock() {
                    *state = Shared {
                        status: result.err().unwrap_or("Disconnected").into(),
                        ..Shared::default()
                    };
                }
            })
            .map_err(|_| {
                if let Ok(mut state) = self.0.lock() {
                    *state = Shared::default();
                }
                "Cannot start connection"
            })?;
        Ok(())
    }

    /// The worker clears this flag on every exit path.
    fn running(&self) -> bool {
        self.0.lock().is_ok_and(|s| s.running)
    }
    /// Only a passive listener can be replaced without an explicit disconnect.
    fn waiting(&self) -> bool {
        self.0.lock().is_ok_and(|s| s.status.starts_with("Waiting"))
    }
    /// Whether this screen has confirmed the exact comparison code.
    fn confirmed(&self) -> bool {
        self.0.lock().is_ok_and(|s| s.confirmed)
    }
    /// Require both completed pairing and a validated state on the current channel.
    pub fn has_authenticated_peer(&self) -> bool {
        self.0
            .lock()
            .is_ok_and(|s| s.connected && !s.stopped && s.peer.is_some())
    }

    /// Display only a bounded peer hint.
    pub fn device(&self) -> String {
        self.0.lock().map(|s| s.device.clone()).unwrap_or_default()
    }
    /// Next page requested from our authoritative queue.
    pub fn offset(&self) -> usize {
        self.0.lock().map(|s| s.offset).unwrap_or_default()
    }
    /// Number of confirmed rows for the current peer catalog.
    pub fn loaded(&self) -> usize {
        self.0.lock().map(|s| s.rows.len()).unwrap_or_default()
    }
    /// Copy a bounded UI batch only if the catalog and session are still current.
    pub fn rows(&self, catalog: u64, from: usize) -> Vec<Row> {
        let Ok(s) = self.0.lock() else { return vec![] };
        if s.peer.as_ref().map(|v| v.catalog) != Some(catalog) || from >= s.rows.len() {
            return vec![];
        }
        s.rows[from..(from + 200).min(s.rows.len())].to_vec()
    }

    /// Revoke immediately, discarding pending changes in either direction.
    pub fn stop(&self) {
        if let Ok(mut state) = self.0.lock() {
            *state = Shared {
                running: state.running,
                stopped: true,
                ..Shared::default()
            };
        }
    }
    /// Require the user to confirm this exact handshake, even if a dialog outlived a retry.
    pub fn confirm(&self, code: &str) {
        if let Ok(mut s) = self.0.lock()
            && s.status.starts_with("Compare ")
            && s.status == code
        {
            s.confirmed = true;
        }
    }
    /// Mask older volume echoes only while awaiting this gesture on the same target.
    pub fn view(&self) -> (String, Option<State>) {
        let s = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let mut peer = s.peer.clone();
        if let Some(view) = &mut peer
            && let Some((revision, value, started)) = s.volume_preview
            && revision == view.revision
            && started.elapsed() < std::time::Duration::from_millis(1500)
        {
            view.volume = value;
        }
        (s.status.clone(), peer)
    }
    /// Only one outstanding user action. A newer snapshot must not retarget a stale click.
    pub fn send(&self, revision: u64, action: Action) -> bool {
        let Ok(mut s) = self.0.lock() else {
            return false;
        };
        if matches!(action,Action::Select(i) if i as usize >= s.rows.len()) {
            return false;
        }
        if !s
            .peer
            .as_ref()
            .is_some_and(|p| p.revision == revision && p.accepts(&action))
        {
            return false;
        }
        // Keep only the newest gain without dropping or displacing a transport command.
        if let Action::Volume(value) = action {
            s.volume_preview = Some((revision, value, std::time::Instant::now()));
            s.volume_request = Some(Request { revision, action });
            return true;
        }
        if s.outgoing
            .as_ref()
            .is_some_and(|r| r.revision != revision || !action.replaces(&r.action))
        {
            return false;
        }
        s.outgoing = Some(Request { revision, action });
        true
    }
    /// Called by the player owner. Revalidate at dispatch, including local track changes.
    pub fn update(&self, state: State) -> Option<Action> {
        let mut s = self.0.lock().ok()?;
        if !state.valid() {
            s.stopped = true;
            return None;
        }
        s.local = Some(state);
        let r = s.incoming.take()?;
        let local = s.local.as_ref()?;
        (s.connected && r.revision == local.revision && local.accepts(&r.action))
            .then_some(r.action)
    }
}
impl Drop for Link {
    /// Closing the owner also cancels any pending request.
    fn drop(&mut self) {
        self.stop();
    }
}
