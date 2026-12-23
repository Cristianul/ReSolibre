//! One local receiver or outgoing connection. Trust is scoped to the installation.
use super::{
    Link, State, Suggestion,
    discovery::{PC, PHONE},
};
use std::time::{Duration, Instant};

pub struct Endpoint {
    pub link: Link,
    pub incoming: bool,
    pub session: u64,
    name: String,
    phone: bool,
    pub discovering: bool,
    restore: bool,
    manual: Vec<String>,
    retry: Instant,
    pub notice: String,
}

impl Endpoint {
    /// Ephemeral endpoints, including test peers, start on loopback only.
    pub fn new(phone: bool, name: &str) -> Self {
        Self::start(phone, name, Link::default())
    }

    /// Keep a private installation key and remembered peers in a platform vault.
    pub fn remembered(phone: bool, name: &str, store: impl crate::PairingStore) -> Self {
        Self::start(
            phone,
            name,
            Link(Default::default(), super::trust::Trust::start(store)),
        )
    }

    /// Begin accepting requests only when the identity store is ready.
    fn start(phone: bool, name: &str, link: Link) -> Self {
        let mut endpoint = Self {
            link,
            incoming: true,
            session: 0,
            phone,
            name: device_name(name),
            discovering: false,
            restore: true,
            manual: Vec::new(),
            retry: Instant::now(),
            notice: String::new(),
        };
        endpoint.poll();
        endpoint
    }

    /// Keep incoming requests available after rejection, expiry or disconnection.
    pub fn poll(&mut self) {
        if self.link.1.loading() || self.link.running() || Instant::now() < self.retry {
            return;
        }
        if self.restore {
            self.restore = false;
            // The desktop must be reachable before the phone can initiate a connection.
            // Phones still require initial LAN permission or a verified LAN route.
            self.discovering = if self.phone {
                self.link
                    .1
                    .route()
                    .is_some_and(|route| route.address.is_private())
            } else {
                self.link.1.desktop_visible()
            };
        }
        let status = self.link.view().0;
        if !status.is_empty() {
            self.notice = status;
        }
        self.session += 1;
        self.incoming = true;
        self.retry = Instant::now() + Duration::from_secs(2);
        let port = if self.phone { PHONE } else { PC };
        if let Err(message) = self.link.begin(true, "127.0.0.1", port, &self.name) {
            self.notice = message.into();
        } else {
            self.set_visibility(self.discovering);
        }
    }

    /// Persist the desktop switch. LAN retries require visibility, while USB stays available.
    pub fn discover(&mut self, enabled: bool) {
        self.restore = false;
        self.set_visibility(enabled);
        if !self.phone {
            self.link.1.set_desktop_visible(enabled);
        } else if !enabled
            && self
                .link
                .1
                .route()
                .is_some_and(|route| route.address.is_private())
        {
            self.link.1.pause();
        }
    }

    /// Apply the chosen visibility to a new listener without changing the saved route.
    fn set_visibility(&mut self, enabled: bool) {
        self.discovering = enabled;
        if let Ok(mut state) = self.link.0.lock() {
            state.discover = enabled;
            if !enabled {
                state.nearby.clear();
                state.lan_address.clear();
                state.discovery_warning = "";
            }
        }
    }

    /// Keep a bounded, session-only list. Adding an address never grants access or starts pairing.
    pub fn add(&mut self, address: &str) -> Result<(), &'static str> {
        let address = super::private_address(address.trim())?.to_string();
        self.manual.retain(|ip| *ip != address);
        self.manual.insert(0, address);
        self.manual.truncate(8);
        self.notice.clear();
        Ok(())
    }

    /// Merge manually added addresses with fresh suggestions without duplicating a device.
    pub fn suggestions(&self) -> Vec<Suggestion> {
        let nearby = self
            .link
            .0
            .lock()
            .map(|state| state.nearby.clone())
            .unwrap_or_default();
        let fallback = if self.phone { "PC" } else { "Phone" };
        let mut rows = Vec::new();
        for address in &self.manual {
            if let Some(row) = nearby.iter().find(|row| row.address == *address) {
                rows.push(row.clone());
            } else {
                rows.push(Suggestion {
                    name: fallback.into(),
                    address: address.clone(),
                });
            }
        }
        rows.extend(
            nearby
                .into_iter()
                .filter(|row| !self.manual.contains(&row.address)),
        );
        rows
    }

    /// Display only this machine's private address and a redacted availability message.
    pub fn network(&self) -> (String, &'static str) {
        self.link
            .0
            .lock()
            .map(|state| (state.lan_address.clone(), state.discovery_warning))
            .unwrap_or_default()
    }

    /// A tap must still refer to a visible suggestion when the playback owner handles it.
    pub fn open(&mut self, address: &str) -> Result<(), &'static str> {
        let address = address.trim();
        super::private_address(address)?;
        if !self.suggestions().iter().any(|row| row.address == address) {
            return Err("Device no longer listed");
        }
        if self.link.running() && !self.link.waiting() {
            return Err("Disconnect before switching connections");
        }
        self.reset();
        self.session += 1;
        self.incoming = false;
        let port = if self.phone { PC } else { PHONE };
        self.link.begin(false, address, port, &self.name)
    }

    /// Discard the old channel, including unsent commands and pending approvals.
    fn reset(&mut self) {
        self.link = Link(Default::default(), self.link.1.clone());
        self.retry = Instant::now() + Duration::from_secs(1);
        self.notice.clear();
    }

    /// An explicit disconnect persists across restarts. Closing the app preserves the route.
    pub fn disconnect(&mut self) {
        let linked = self.link.0.lock().is_ok_and(|s| s.connected || s.resuming);
        self.reset();
        if linked {
            self.link.1.pause();
        }
    }

    /// Restore a selected remote only when this channel authenticated that same installation.
    pub fn external(&self) -> bool {
        let Ok(state) = self.link.0.lock() else {
            return false;
        };
        state.connected
            && self
                .link
                .1
                .route()
                .is_some_and(|route| route.external && Some(route.peer) == state.remote_key)
    }

    /// Ignore stale picker actions after the connection has been replaced.
    pub fn select(&self, session: u64, external: bool) {
        if self.session != session {
            return;
        }
        if let Ok(state) = self.link.0.lock()
            && let Some(key) = state.remote_key.filter(|_| state.connected)
        {
            self.link.1.select(key, external);
        } else if !external && let Some(route) = self.link.1.route() {
            self.link.1.select(route.peer, false);
        }
    }

    /// The UI can display progress and storage failures without receiving key material.
    pub fn pairings(&self) -> (usize, &'static str) {
        self.link.1.status()
    }

    /// Stop the connection before checking for unfinished storage work.
    pub fn closing(&self) -> bool {
        self.link.stop();
        self.link.1.busy()
    }

    /// Disconnect first so an old confirmation cannot restore the removed key.
    pub fn forget(&mut self, all: bool) {
        let key = self
            .link
            .0
            .lock()
            .ok()
            .and_then(|s| s.remote_key.filter(|_| s.connected));
        if !all && key.is_none() {
            return;
        }
        self.reset();
        self.link.1.forget(if all { None } else { key });
    }

    /// Expose a distinct message while waiting for the other screen's consent.
    pub fn view(&self) -> (String, Option<State>) {
        let (mut status, peer) = self.link.view();
        if status.starts_with("Compare ") && self.link.confirmed() {
            status = status.replacen("Compare ", "Verifying ", 1);
        }
        (status, peer)
    }
}

/// Names are untrusted hints, never identity proof or user-provided paths.
pub(super) fn device_name(value: &str) -> String {
    let name = value
        .chars()
        .filter(|c| c.is_alphanumeric() || " ._-".contains(*c))
        .take(32)
        .collect::<String>();
    if name.trim().is_empty() {
        "ReSolibre".into()
    } else {
        name.trim().to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A manual entry never initiates traffic, duplicates a live hint or bypasses address validation.
    #[test]
    fn manual_suggestions_survive_discovery_and_expiry() {
        let mut endpoint = Endpoint {
            link: Link::default(),
            incoming: true,
            session: 0,
            name: "Desktop".into(),
            phone: false,
            discovering: true,
            restore: true,
            manual: Vec::new(),
            retry: Instant::now(),
            notice: String::new(),
        };
        for bad in [
            "",
            "8.8.8.8",
            "name.local",
            "http://host",
            "10.0.0.1:123",
            "0.0.0.0",
        ] {
            assert!(endpoint.add(bad).is_err());
        }
        assert!(endpoint.open("10.0.0.1").is_err());
        endpoint.add(" 127.0.0.1 ").unwrap();
        endpoint.add("10.0.0.1").unwrap();
        endpoint.add("10.0.0.1").unwrap();
        endpoint.link.0.lock().unwrap().nearby.push(Suggestion {
            name: "Pixel".into(),
            address: "10.0.0.1".into(),
        });
        let rows = endpoint.suggestions();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].name, "Pixel");
        endpoint.discover(false);
        assert_eq!(endpoint.suggestions()[0].name, "Phone");
        for host in 2..20 {
            endpoint.add(&format!("10.0.0.{host}")).unwrap();
        }
        assert_eq!(endpoint.suggestions().len(), 8);
        assert!(!endpoint.link.running());
        assert_eq!(endpoint.session, 0);
    }
}
