//! Installation keys and verified Noise peer keys never enter discovery, UI or queue state.
use base64::{Engine as _, engine::general_purpose::STANDARD};
use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex, mpsc};

const LIMIT: usize = 8;
const UNAVAILABLE: &str = "Device storage unavailable. Pairing is temporary.";
const NOT_SAVED: &str = "Device changes not saved. Retry before closing.";

/// Only an OS-protected, profile-scoped adapter may implement persistence.
pub trait PairingStore: Send + 'static {
    /// Distinguish an empty store from a locked, corrupt or inaccessible one.
    fn read(&self) -> Result<Option<String>, &'static str>;
    /// Replace the small complete record or report failure without exposing it.
    fn write(&self, value: &str) -> Result<(), &'static str>;
}

type Key = [u8; 32];

/// Only the last verified connection may resume. An address or label is never proof.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct Route {
    pub peer: Key,
    pub address: Ipv4Addr,
    pub incoming: bool,
    pub name: String,
    pub external: bool,
}

struct Identity {
    private: Key,
    peers: Vec<Key>,
    route: Option<Route>,
    discovery_off: bool,
}

impl Identity {
    /// A missing record creates an independent installation identity using the transport library.
    fn load(record: Option<String>) -> Option<Self> {
        let Some(record) = record else {
            let pair = crate::wire::builder().ok()?.generate_keypair().ok()?;
            return Some(Self {
                private: pair.private.try_into().ok()?,
                peers: Vec::new(),
                route: None,
                discovery_off: false,
            });
        };
        if record.len() > 512 {
            return None;
        }
        // Visibility is independent of the last connection and survives Disconnect or Forget.
        let hidden = record.strip_prefix("OFF:");
        let record = hidden.unwrap_or(&record);
        // Old vaults contain just the keys. One manual connection supplies the missing route.
        let versioned = record.strip_prefix("R1:");
        let bytes = STANDARD.decode(versioned.unwrap_or(record)).ok()?;
        let (header, data) = if versioned.is_some() {
            let length = usize::from(*bytes.get(2)?);
            if length > 80 {
                return None;
            }
            bytes.split_at_checked(7 + length)?
        } else {
            bytes.split_at(0)
        };
        let (keys, tail) = data.as_chunks::<32>();
        if !tail.is_empty() || !(1..=LIMIT + 1).contains(&keys.len()) {
            return None;
        }
        let private = keys[0];
        let mut peers = Vec::new();
        for key in keys {
            if *key == [0; 32] || peers.contains(key) {
                return None;
            }
            peers.push(*key);
        }
        peers.remove(0);
        let route = if header.is_empty() {
            None
        } else {
            let flags = header[1];
            let address = Ipv4Addr::new(header[3], header[4], header[5], header[6]);
            let name = std::str::from_utf8(&header[7..]).ok()?;
            if flags > 3
                || !(address.is_private() || address.is_loopback())
                || (!name.is_empty() && super::endpoint::device_name(name) != name)
            {
                return None;
            }
            Some(Route {
                peer: *peers.get(usize::from(header[0]))?,
                address,
                incoming: flags & 1 != 0,
                external: flags & 2 != 0,
                name: name.into(),
            })
        };
        Some(Self {
            private,
            peers,
            route,
            discovery_off: hidden.is_some(),
        })
    }

    /// Keep eight pins and one optional route within the existing 512-byte vault limit.
    fn encode(&self) -> String {
        let mut bytes = Vec::new();
        if let Some(route) = &self.route
            && let Some(index) = self.peers.iter().position(|key| *key == route.peer)
        {
            let flags = u8::from(route.incoming) | (u8::from(route.external) << 1);
            let name = if route.name.len() <= 80 {
                &route.name
            } else {
                ""
            };
            bytes.extend_from_slice(&[index as u8, flags, name.len() as u8]);
            bytes.extend_from_slice(&route.address.octets());
            bytes.extend_from_slice(name.as_bytes());
        }
        let prefix = if bytes.is_empty() { "" } else { "R1:" };
        bytes.extend_from_slice(&self.private);
        bytes.extend_from_slice(self.peers.as_flattened());
        let visibility = if self.discovery_off { "OFF:" } else { "" };
        format!("{visibility}{prefix}{}", STANDARD.encode(bytes))
    }
}

#[derive(Default)]
struct Memory {
    loading: bool,
    identity: Option<Identity>,
    warning: &'static str,
    revision: u64,
    completed: u64,
}

#[derive(Clone, Default)]
pub(super) struct Trust {
    memory: Arc<Mutex<Memory>>,
    wake: Option<mpsc::SyncSender<()>>,
}

impl Trust {
    /// Serialize vault operations outside the UI and transport locks. Coalesce pending writes.
    pub fn start(store: impl PairingStore) -> Self {
        let memory = Arc::new(Mutex::new(Memory {
            loading: true,
            ..Default::default()
        }));
        let state = memory.clone();
        let (wake, requests) = mpsc::sync_channel(1);
        let worker = std::thread::Builder::new()
            .name("resolibre-pairings".into())
            .spawn(move || {
                let identity = store.read().ok().and_then(Identity::load);
                {
                    let mut m = state.lock().unwrap_or_else(|e| e.into_inner());
                    m.loading = false;
                    m.identity = identity;
                    if m.identity.is_none() {
                        m.warning = UNAVAILABLE;
                        eprintln!("warn: cannot load device identities");
                    }
                }
                while requests.recv().is_ok() {
                    let (revision, bytes) = {
                        let m = state.lock().unwrap_or_else(|e| e.into_inner());
                        if m.completed == m.revision {
                            continue;
                        }
                        let Some(identity) = &m.identity else {
                            return;
                        };
                        (m.revision, identity.encode())
                    };
                    let result = store.write(&bytes);
                    let mut m = state.lock().unwrap_or_else(|e| e.into_inner());
                    m.completed = revision;
                    if result.is_ok() {
                        m.warning = "";
                    } else {
                        m.warning = NOT_SAVED;
                        eprintln!("warn: device identity storage failed");
                    }
                }
            });
        if worker.is_err() {
            let mut m = memory.lock().unwrap_or_else(|e| e.into_inner());
            m.loading = false;
            m.warning = UNAVAILABLE;
        }
        Self {
            memory,
            wake: Some(wake),
        }
    }

    /// Avoid accepting a connection with a temporary identity while loading the real one.
    pub fn loading(&self) -> bool {
        self.memory.lock().is_ok_and(|m| m.loading)
    }

    /// A desktop close or profile reset waits for accepted vault operations.
    pub fn busy(&self) -> bool {
        self.memory
            .lock()
            .is_ok_and(|m| m.loading || m.completed != m.revision)
    }

    /// Return the local Noise static key only to the handshake owner.
    pub fn private(&self) -> Option<Key> {
        Some(self.memory.lock().ok()?.identity.as_ref()?.private)
    }

    /// Only the key proven during this handshake can identify a remembered device.
    pub fn knows(&self, key: &Key) -> bool {
        self.memory
            .lock()
            .is_ok_and(|m| m.identity.as_ref().is_some_and(|id| id.peers.contains(key)))
    }

    /// A bounded count and a storage message are the only public vault metadata.
    pub fn status(&self) -> (usize, &'static str) {
        let m = self.memory.lock().unwrap_or_else(|e| e.into_inner());
        let count = m.identity.as_ref().map_or(0, |id| id.peers.len());
        let warning = if m.loading {
            "Loading devices…"
        } else if m.warning.is_empty() && m.completed != m.revision {
            "Saving devices…"
        } else {
            m.warning
        };
        (count, warning)
    }

    /// Discover a desktop even before its first pairing. A locked profile stays private.
    pub fn desktop_visible(&self) -> bool {
        self.memory
            .lock()
            .is_ok_and(|memory| memory.identity.as_ref().is_some_and(|id| !id.discovery_off))
    }

    /// Keep a desktop opt-out independent of the peer list and the last saved LAN route.
    pub fn set_desktop_visible(&self, enabled: bool) {
        let Ok(mut memory) = self.memory.lock() else {
            return;
        };
        let Some(id) = &mut memory.identity else {
            return;
        };
        let disabled = !enabled;
        if id.discovery_off != disabled {
            id.discovery_off = disabled;
            self.save(&mut memory);
        }
    }

    /// Return a snapshot without holding the vault lock during network I/O.
    pub fn route(&self) -> Option<Route> {
        self.memory.lock().ok()?.identity.as_ref()?.route.clone()
    }

    /// Save a pin only after both installations accepted this fresh channel.
    pub fn remember(&self, mut route: Route) {
        let Ok(mut m) = self.memory.lock() else {
            return;
        };
        let saved = m.warning.is_empty();
        let Some(id) = &mut m.identity else { return };
        if !id.peers.contains(&route.peer) {
            if id.peers.len() == LIMIT {
                m.warning = "Device limit reached. Forget a device to save another.";
                return;
            }
            id.peers.push(route.peer);
        }
        if let Some(old) = &id.route
            && old.peer == route.peer
        {
            route.external = old.external;
            if old == &route && saved {
                return;
            }
        }
        id.route = Some(route);
        self.save(&mut m);
    }

    /// Explicit Disconnect cancels future attempts without revoking a trusted identity.
    pub fn pause(&self) {
        let Ok(mut m) = self.memory.lock() else {
            return;
        };
        if let Some(id) = &mut m.identity
            && id.route.take().is_some()
        {
            self.save(&mut m);
        }
    }

    /// Keep the local playback destination choice scoped to the verified peer.
    pub fn select(&self, peer: Key, external: bool) {
        let Ok(mut m) = self.memory.lock() else {
            return;
        };
        if let Some(route) = m.identity.as_mut().and_then(|id| id.route.as_mut())
            && route.peer == peer
            && route.external != external
        {
            route.external = external;
            self.save(&mut m);
        }
    }

    /// Forget one peer or revoke all local consent, including reconnect preferences.
    pub fn forget(&self, key: Option<Key>) {
        let Ok(mut m) = self.memory.lock() else {
            return;
        };
        // Only an explicit Forget all may replace an unreadable vault record.
        if m.identity.is_none() && key.is_none() && !m.loading && self.wake.is_some() {
            m.identity = Identity::load(None);
        }
        let Some(id) = &mut m.identity else { return };
        id.peers.retain(|peer| key.is_some() && Some(*peer) != key);
        id.route = None;
        self.save(&mut m);
    }

    /// Schedule the latest complete record without blocking the caller.
    fn save(&self, m: &mut Memory) {
        m.warning = "";
        m.revision += 1;
        if let Some(wake) = &self.wake
            && let Err(mpsc::TrySendError::Disconnected(())) = wake.try_send(())
        {
            m.completed = m.revision;
            m.warning = NOT_SAVED;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct LockedStore;

    impl PairingStore for LockedStore {
        /// Simulate a locked native keystore rather than an empty profile.
        fn read(&self) -> Result<Option<String>, &'static str> {
            Err(UNAVAILABLE)
        }

        /// A failed revocation must remain visible to the user.
        fn write(&self, _: &str) -> Result<(), &'static str> {
            Err(UNAVAILABLE)
        }
    }

    /// Keep a tight bound on the test-only in-memory operations.
    fn finish(store: &Trust) {
        let start = std::time::Instant::now();
        while store.busy() {
            assert!(start.elapsed() < std::time::Duration::from_secs(3));
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    /// An inaccessible vault cannot silently authorize a name or claim a durable deletion.
    #[test]
    fn unavailable_storage_is_explicit() {
        let trust = Trust::start(LockedStore);
        finish(&trust);
        assert!(trust.private().is_none());
        assert!(!trust.desktop_visible());
        trust.remember(Route {
            peer: [1; 32],
            name: "Phone".into(),
            address: Ipv4Addr::LOCALHOST,
            incoming: true,
            external: false,
        });
        assert!(!trust.knows(&[1; 32]));
        assert_eq!(trust.status(), (0, UNAVAILABLE));
        trust.forget(None);
        finish(&trust);
        assert_eq!(trust.status(), (0, NOT_SAVED));
    }

    /// Legacy vaults retain their pins. The largest saved route still fits both OS adapters.
    #[test]
    fn migrate_pins_and_preserve_the_exact_selected_installation() {
        let mut identity = Identity {
            private: [19; 32],
            peers: (1..=8).map(|key| [key; 32]).collect(),
            route: None,
            discovery_off: false,
        };
        let old = Identity::load(Some(identity.encode())).unwrap();
        assert_eq!(old.peers, identity.peers);
        assert!(old.route.is_none());
        assert!(!old.discovery_off);

        identity.route = Some(Route {
            peer: [4; 32],
            address: Ipv4Addr::new(192, 168, 2, 10),
            incoming: false,
            external: true,
            name: "歌".repeat(26),
        });
        let record = identity.encode();
        assert!(record.len() <= 512);
        let restored = Identity::load(Some(record.clone())).unwrap();
        assert!(restored.route == identity.route);
        assert_eq!(restored.peers, identity.peers);
        identity.discovery_off = true;
        let hidden = identity.encode();
        assert!(hidden.len() <= 512);
        let restored = Identity::load(Some(hidden)).unwrap();
        assert!(restored.discovery_off);
        assert!(restored.route == identity.route);
        let bytes = STANDARD
            .decode(record.strip_prefix("R1:").unwrap())
            .unwrap();
        for (index, bad) in [(0, 8), (1, 4), (2, 81), (3, 8), (7, 0)] {
            let mut corrupted = bytes.clone();
            corrupted[index] = bad;
            assert!(Identity::load(Some(format!("R1:{}", STANDARD.encode(corrupted)))).is_none());
        }
    }

    /// No malformed or oversized credential can be silently converted into a trusted peer.
    #[test]
    fn invalid_records_fail_closed() {
        for bytes in [vec![0; 32], vec![2; 31], vec![1; 64], vec![3; 321]] {
            assert!(Identity::load(Some(STANDARD.encode(bytes))).is_none());
        }
        assert!(Identity::load(Some("bad record".into())).is_none());
    }
}
