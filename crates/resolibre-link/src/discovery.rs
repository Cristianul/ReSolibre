//! ReSolibre presence on one private LAN. Only the last verified route can schedule a reconnect.
use super::{Shared, endpoint::device_name};
use serde::Serialize;
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub(crate) const PC: u16 = 43187;
pub(crate) const PHONE: u16 = 43188;
const TTL: Duration = Duration::from_secs(10);
const MAX_PEERS: usize = 16;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Suggestion {
    pub name: String,
    pub address: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Network {
    ip: Ipv4Addr,
    mask: Ipv4Addr,
}

impl Network {
    /// Prefer Wi-Fi over wired adapters. Ignore tunnels, cellular links and container bridges.
    fn local() -> Option<Self> {
        let interfaces = if_addrs::get_if_addrs().ok()?;
        let mut wired = None;
        for interface in interfaces {
            if interface.is_p2p || interface.oper_status != if_addrs::IfOperStatus::Up {
                continue;
            }
            let if_addrs::IfAddr::V4(v4) = interface.addr else {
                continue;
            };
            if !v4.ip.is_private() || !(8..=30).contains(&v4.prefixlen) {
                continue;
            }
            let network = Self {
                ip: v4.ip,
                mask: v4.netmask,
            };
            let name = interface.name.to_ascii_lowercase();
            if name.starts_with("wl") || name.starts_with("wi-fi") {
                return Some(network);
            }
            if name.starts_with("en") || name.starts_with("eth") || cfg!(windows) {
                wired.get_or_insert(network);
            }
        }
        wired
    }

    /// Reject data from other networks, our own interface and non-host addresses.
    fn accepts(self, ip: Ipv4Addr) -> bool {
        ip.is_private()
            && ip != self.ip
            && ip & self.mask == self.ip & self.mask
            && ip != self.broadcast()
            && ip != self.ip & self.mask
    }

    /// Direct announcements only to the selected subnet.
    fn broadcast(self) -> Ipv4Addr {
        self.ip | !self.mask
    }
}

#[derive(Default)]
struct Nearby(Vec<(Suggestion, Instant)>);

impl Nearby {
    /// The source socket supplies the address. Untrusted packets can only suggest the opposite role.
    fn observe(
        &mut self,
        network: Network,
        phone: bool,
        from: SocketAddr,
        data: &[u8],
        now: Instant,
    ) {
        let SocketAddr::V4(source) = from else { return };
        let (port, prefix) = if phone {
            (PC, "ReSolibre/4 PC ")
        } else {
            (PHONE, "ReSolibre/4 Phone ")
        };
        if source.port() != port || !network.accepts(*source.ip()) || data.len() > 150 {
            return;
        }
        let Ok(text) = std::str::from_utf8(data) else {
            return;
        };
        let Some(name) = text.strip_prefix(prefix) else {
            return;
        };
        if name.is_empty() || device_name(name) != name {
            return;
        }
        let address = source.ip().to_string();
        if let Some((_, seen)) = self.0.iter_mut().find(|(row, _)| row.address == address) {
            *seen = now;
        } else if self.0.len() < MAX_PEERS {
            self.0.push((
                Suggestion {
                    name: name.into(),
                    address,
                },
                now,
            ));
        }
    }

    /// Preserve list order while peers remain available.
    fn visible(&mut self, now: Instant) -> Vec<Suggestion> {
        self.0.retain(|(_, seen)| now.duration_since(*seen) < TTL);
        self.0.iter().map(|(row, _)| row.clone()).collect()
    }
}

pub(super) struct Discovery {
    network: Option<Network>,
    listener: Option<TcpListener>,
    socket: Option<UdpSocket>,
    peers: Nearby,
    refresh: Instant,
    announce: Instant,
    port: u16,
    message: String,
}

impl Discovery {
    /// Allocate no network resources until the endpoint enables LAN visibility.
    pub fn new(port: u16, name: &str) -> Self {
        let role = if port == PC { "PC" } else { "Phone" };
        Self {
            network: None,
            listener: None,
            socket: None,
            peers: Nearby::default(),
            refresh: Instant::now(),
            announce: Instant::now(),
            port,
            message: format!("ReSolibre/4 {role} {name}"),
        }
    }

    /// Rebind on Wi-Fi changes and retry failed sockets without disturbing USB reception.
    fn refresh_network(&mut self, now: Instant) {
        if now < self.refresh {
            return;
        }
        self.refresh = now + Duration::from_secs(3);
        let network = Network::local();
        if self.network != network {
            self.listener = None;
            self.socket = None;
            self.peers.0.clear();
            self.network = network;
            self.announce = now;
        }
        let Some(local) = network else { return };
        if self.listener.is_none() {
            self.listener = TcpListener::bind((local.ip, self.port))
                .ok()
                .filter(|s| s.set_nonblocking(true).is_ok());
        }
        if self.socket.is_none() {
            self.socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, self.port))
                .ok()
                .filter(|s| s.set_nonblocking(true).is_ok() && s.set_broadcast(true).is_ok());
        }
    }

    /// Bound work per tick even if a hostile sender floods the discovery socket.
    fn exchange(&mut self, now: Instant) -> &'static str {
        let Some(network) = self.network else {
            return "No private Wi-Fi or Ethernet connection";
        };
        let Some(socket) = &self.socket else {
            return "Discovery unavailable. Add an IP instead.";
        };
        let phone = self.port == PHONE;
        if now >= self.announce && self.listener.is_some() {
            self.announce = now + Duration::from_secs(2);
            let port = if phone { PC } else { PHONE };
            if socket
                .send_to(self.message.as_bytes(), (network.broadcast(), port))
                .is_err()
            {
                self.socket = None;
                return "Cannot announce device. Check network access.";
            }
        }
        let mut bytes = [0; 151];
        for _ in 0..16 {
            match socket.recv_from(&mut bytes) {
                Ok((size, from)) => self
                    .peers
                    .observe(network, phone, from, &bytes[..size], now),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(_) => return "Cannot read device announcements",
            }
        }
        if self.listener.is_none() {
            return "Cannot receive connections on this network";
        }
        ""
    }

    /// Reuse a reachable address or follow a matching LAN hint after a DHCP change.
    /// The encrypted session must still authenticate the exact saved installation.
    pub fn candidate(&mut self, route: &super::trust::Route, attempt: usize) -> Option<Ipv4Addr> {
        let network = self.network?;
        let mut choices = Vec::new();
        if network.accepts(route.address) {
            choices.push(route.address);
        }
        for row in self.peers.visible(Instant::now()) {
            if row.name == route.name
                && let Ok(ip) = row.address.parse()
                && network.accepts(ip)
                && !choices.contains(&ip)
            {
                choices.push(ip);
            }
        }
        if choices.is_empty() {
            return None;
        }
        Some(choices[attempt % choices.len()])
    }

    /// Publish bounded hints to the UI. TCP still requires the ordinary mutual code check.
    pub fn poll(&mut self, shared: &Mutex<Shared>) -> Option<TcpStream> {
        let now = Instant::now();
        self.refresh_network(now);
        let warning = self.exchange(now);
        let mut state = shared.lock().ok()?;
        if state.stopped || !state.discover {
            return None;
        }
        state.lan_address = self
            .network
            .map(|net| net.ip.to_string())
            .unwrap_or_default();
        state.nearby = self.peers.visible(now);
        state.discovery_warning = warning;
        let (stream, SocketAddr::V4(from)) = self.listener.as_ref()?.accept().ok()? else {
            return None;
        };
        self.network?.accepts(*from.ip()).then_some(stream)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// No claimed address, malformed name or unrelated network can populate the picker.
    #[test]
    fn only_valid_local_announcements_are_visible_and_expire() {
        let local = Network {
            ip: Ipv4Addr::new(192, 168, 4, 10),
            mask: Ipv4Addr::new(255, 255, 255, 0),
        };
        let mut peers = Nearby::default();
        let now = Instant::now();
        let packet = b"ReSolibre/4 PC Studio";
        let peer = SocketAddr::from(([192, 168, 4, 3], PC));
        for from in [
            SocketAddr::from(([192, 168, 4, 10], PC)),
            SocketAddr::from(([192, 168, 4, 0], PC)),
            SocketAddr::from(([192, 168, 4, 255], PC)),
            SocketAddr::from(([192, 168, 5, 3], PC)),
            SocketAddr::from(([203, 0, 113, 1], PC)),
            SocketAddr::from(([192, 168, 4, 3], PHONE)),
        ] {
            peers.observe(local, true, from, packet, now);
        }
        for bad in [
            b"ReSolibre/4 Phone Wrong".as_slice(),
            b"ReSolibre/4 PC \nspoof",
            b"ReSolibre/4 PC http://host",
            b"ReSolibre/4 PC \xff",
            &[b'a'; 151],
        ] {
            peers.observe(local, true, peer, bad, now);
        }
        assert!(peers.visible(now).is_empty());
        peers.observe(local, true, peer, packet, now);
        peers.observe(local, true, peer, packet, now + Duration::from_secs(2));
        let rows = peers.visible(now + TTL);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].address, "192.168.4.3");
        assert_eq!(rows[0].name, "Studio");
        assert!(peers.visible(now + TTL + Duration::from_secs(2)).is_empty());
    }

    /// A changed IP must come from a fresh matching hint on the active local subnet.
    #[test]
    fn reconnect_candidates_stay_local_and_expire() {
        let mut discovery = Discovery::new(PHONE, "Test");
        let network = Network {
            ip: Ipv4Addr::new(192, 168, 42, 1),
            mask: Ipv4Addr::new(255, 255, 255, 0),
        };
        discovery.network = Some(network);
        let route = super::super::trust::Route {
            address: Ipv4Addr::new(10, 0, 0, 1),
            name: "Music".into(),
            peer: [4; 32],
            incoming: false,
            external: false,
        };
        let ip = Ipv4Addr::new(192, 168, 42, 3);
        assert!(discovery.candidate(&route, 0).is_none());
        let now = Instant::now();
        discovery
            .peers
            .observe(network, true, (ip, PC).into(), b"ReSolibre/4 PC Music", now);
        assert_eq!(discovery.candidate(&route, 0), Some(ip));
        discovery.peers.visible(now + TTL + Duration::from_secs(1));
        assert!(discovery.candidate(&route, 0).is_none());
    }

    /// The receive loop and the list remain bounded even on a noisy network.
    #[test]
    fn announcements_have_a_fixed_capacity() {
        let local = Network {
            ip: Ipv4Addr::new(10, 1, 1, 1),
            mask: Ipv4Addr::new(255, 255, 255, 0),
        };
        let mut peers = Nearby::default();
        let now = Instant::now();
        for host in 2..200 {
            peers.observe(
                local,
                false,
                SocketAddr::from(([10, 1, 1, host], PHONE)),
                b"ReSolibre/4 Phone Pixel",
                now,
            );
        }
        assert_eq!(peers.visible(now).len(), MAX_PEERS);
    }
}
