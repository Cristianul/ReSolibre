//! Noise XX over framed TCP. New devices require mutual code comparison.
use super::artwork_transfer::{Piece, Sender};
use super::{
    Request, Shared, State,
    trust::{Route, Trust},
};
use serde::{Deserialize, Serialize};
use std::{
    io::{Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    sync::Mutex,
    thread::sleep,
    time::{Duration, Instant},
};

type Result<T> = std::result::Result<T, &'static str>;
const FAILED: &str = "Connection closed";
const LIMIT: usize = 60000;
const PERIOD: Duration = Duration::from_millis(150);

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Frame {
    name: String,
    offset: usize,
    sequence: u64,
    confirmed: bool,
    known: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    resume: Option<bool>,
    state: Option<State>,
    part: Option<Piece>,
    ready: bool,
    request: Option<Request>,
}

/// Consume one bounded record. A slow or incomplete record terminates the session.
fn read(stream: &mut TcpStream) -> Result<Vec<u8>> {
    let mut size = [0; 2];
    stream.read_exact(&mut size).map_err(|_| FAILED)?;
    let len = u16::from_be_bytes(size) as usize;
    if !(16..=LIMIT).contains(&len) {
        return Err(FAILED);
    }
    let mut bytes = vec![0; len];
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut offset = 0;
    while offset < len {
        if Instant::now() > deadline {
            return Err(FAILED);
        }
        let count = stream.read(&mut bytes[offset..]).map_err(|_| FAILED)?;
        if count == 0 {
            return Err(FAILED);
        }
        offset += count;
    }
    Ok(bytes)
}

/// Send one encrypted record, excluding unused buffer space.
fn write(stream: &mut TcpStream, bytes: &[u8]) -> Result<()> {
    stream
        .write_all(&(bytes.len() as u16).to_be_bytes())
        .map_err(|_| FAILED)?;
    stream.write_all(bytes).map_err(|_| FAILED)
}

/// Keep the passive listener available between bounded attempts by the original caller.
struct Retry {
    next: Instant,
    attempt: usize,
}

impl Retry {
    /// Dial only the saved port of the opposite role, on loopback or the active private LAN.
    fn connect(
        &mut self,
        port: u16,
        lan: Option<&mut super::discovery::Discovery>,
        trust: &Trust,
    ) -> Option<TcpStream> {
        if Instant::now() < self.next {
            return None;
        }
        self.next = Instant::now() + Duration::from_secs(2);
        let route = trust.route().filter(|route| !route.incoming)?;
        let ip = if route.address.is_loopback() {
            route.address
        } else {
            lan?.candidate(&route, self.attempt)?
        };
        self.attempt = self.attempt.saturating_add(1);
        let seconds = (self.attempt as u64 * 2).min(10);
        self.next = Instant::now() + Duration::from_secs(seconds);
        TcpStream::connect_timeout(&(ip, port).into(), Duration::from_millis(850)).ok()
    }
}

/// Accept an incoming request or resume the last outbound session, never both.
fn listen(address: SocketAddr, shared: &Mutex<Shared>, trust: &Trust) -> Result<(TcpStream, bool)> {
    let mut retry = Retry {
        next: Instant::now(),
        attempt: 0,
    };
    let other = if address.port() == super::discovery::PHONE {
        super::discovery::PC
    } else {
        super::discovery::PHONE
    };
    let listener = TcpListener::bind(address).map_err(|_| "Cannot listen on this address")?;
    listener.set_nonblocking(true).map_err(|_| FAILED)?;
    let mut discovery = None;
    let name = {
        let mut state = shared.lock().map_err(|_| FAILED)?;
        state.status = format!("Waiting at {}", address.ip());
        state.name.clone()
    };
    loop {
        let enabled = {
            let state = shared.lock().map_err(|_| FAILED)?;
            if state.stopped {
                return Err(FAILED);
            }
            state.discover
        };
        if enabled {
            let lan = discovery
                .get_or_insert_with(|| super::discovery::Discovery::new(address.port(), &name));
            if let Some(stream) = lan.poll(shared) {
                return Ok((stream, false));
            }
        } else {
            discovery = None;
        }
        match listener.accept() {
            Ok((socket, SocketAddr::V4(peer)))
                if peer.ip().is_private() || peer.ip().is_loopback() =>
            {
                return Ok((socket, false));
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            _ => return Err(FAILED),
        }
        if let Some(stream) = retry.connect(other, discovery.as_mut(), trust) {
            return Ok((stream, true));
        }
        sleep(PERIOD);
    }
}

/// Use the same Noise suite when generating an installation key and opening each fresh channel.
pub(super) fn builder() -> Result<snow::Builder<'static>> {
    Ok(snow::Builder::new(
        "Noise_XX_25519_ChaChaPoly_SHA256"
            .parse()
            .map_err(|_| FAILED)?,
    ))
}

/// Authenticate both static identities on a fresh encrypted session before accepting commands.
pub(super) fn session(
    host: bool,
    ip: Ipv4Addr,
    port: u16,
    shared: &Mutex<Shared>,
    trust: &super::trust::Trust,
) -> Result<()> {
    let address = SocketAddr::from((ip, port));
    let (mut stream, automatic) = if host {
        listen(address, shared, trust)?
    } else {
        let socket = TcpStream::connect_timeout(&address, Duration::from_secs(5))
            .map_err(|_| "Device unavailable. Check address and reception.")?;
        (socket, false)
    };
    let host = host && !automatic;
    let SocketAddr::V4(peer_address) = stream.peer_addr().map_err(|_| FAILED)? else {
        return Err(FAILED);
    };
    stream.set_nonblocking(false).map_err(|_| FAILED)?;
    {
        let mut state = shared.lock().map_err(|_| FAILED)?;
        if state.stopped {
            return Err(FAILED);
        }
        state.resuming = automatic;
        state.status = "Connecting".into();
    }
    stream.set_nodelay(true).map_err(|_| FAILED)?;
    let timeout = Some(Duration::from_secs(3));
    stream.set_read_timeout(timeout).map_err(|_| FAILED)?;
    stream.set_write_timeout(timeout).map_err(|_| FAILED)?;
    let builder = builder()?;
    let private = match trust.private() {
        Some(key) => key.to_vec(),
        None => builder.generate_keypair().map_err(|_| FAILED)?.private,
    };
    let builder = builder
        .local_private_key(&private)
        .map_err(|_| FAILED)?
        .prologue(b"ReSolibre LAN v4")
        .map_err(|_| FAILED)?;
    let mut handshake = if host {
        builder.build_responder()
    } else {
        builder.build_initiator()
    }
    .map_err(|_| FAILED)?;
    let mut buffer = [0; LIMIT];
    while !handshake.is_handshake_finished() {
        if handshake.is_my_turn() {
            let n = handshake
                .write_message(&[], &mut buffer)
                .map_err(|_| FAILED)?;
            write(&mut stream, &buffer[..n])?;
        } else if handshake
            .read_message(&read(&mut stream)?, &mut buffer)
            .map_err(|_| FAILED)?
            != 0
        {
            return Err(FAILED);
        }
    }
    let remote: [u8; 32] = handshake
        .get_remote_static()
        .ok_or(FAILED)?
        .try_into()
        .map_err(|_| FAILED)?;
    let known = trust.knows(&remote);
    // A changed address can lead to another installation, even a different trusted one.
    if automatic
        && !trust
            .route()
            .is_some_and(|route| !route.incoming && route.peer == remote)
    {
        return Err(FAILED);
    }
    let mut resume = automatic.then_some(true);
    let mut remembered = false;
    let h = handshake.get_handshake_hash();
    let code = format!(
        "Compare {:02X}{:02X} {:02X}{:02X} {:02X}{:02X}",
        h[0], h[1], h[2], h[3], h[4], h[5]
    );

    let mut transport = handshake.into_transport_mode().map_err(|_| FAILED)?;
    let started = Instant::now();
    let mut artwork = Sender::default();
    let mut can_send = false;
    let mut interactive_until = started;
    for sequence in 0..u64::MAX {
        let frame = {
            let mut s = shared.lock().map_err(|_| FAILED)?;
            if s.stopped {
                return Err("Disconnected");
            }
            if !s.connected && started.elapsed() > Duration::from_secs(60) {
                return Err("Confirmation expired");
            }
            let state = if s.connected { s.local.clone() } else { None };
            let part = state.as_ref().and_then(|view| artwork.next(view));
            Frame {
                name: s.name.clone(),
                offset: s.rows.len(),
                sequence,
                confirmed: s.confirmed,
                known,
                resume: resume.take(),
                state,
                part,
                ready: s.incoming.is_none(),
                request: if can_send {
                    s.outgoing.take().or_else(|| s.volume_request.take())
                } else {
                    None
                },
            }
        };
        let plain = serde_json::to_vec(&frame).map_err(|_| FAILED)?;
        let size = transport
            .write_message(&plain, &mut buffer)
            .map_err(|_| FAILED)?;
        write(&mut stream, &buffer[..size])?;
        if frame.resume == Some(false) {
            return Ok(());
        }
        let n = transport
            .read_message(&read(&mut stream)?, &mut buffer)
            .map_err(|_| FAILED)?;
        let peer: Frame = serde_json::from_slice(&buffer[..n]).map_err(|_| FAILED)?;
        // Frames cross in flight. Wait for a fresh ready signal after each command.
        can_send = frame.request.is_none() && peer.ready;
        let transferring = frame.part.is_some() || peer.part.is_some();
        let mutual = known && peer.known;
        // A background retry must never open a comparison prompt or restore revoked consent.
        if host && sequence == 0 && peer.resume == Some(true) {
            let allowed = mutual
                && trust.route().is_some_and(|route| {
                    route.incoming
                        && route.peer == remote
                        && route.address.is_loopback() == peer_address.ip().is_loopback()
                });
            resume = Some(allowed);
            if !allowed {
                continue;
            }
        } else if automatic && sequence == 1 {
            if peer.resume != Some(true) || !peer.confirmed {
                if !shared.lock().map_err(|_| FAILED)?.stopped {
                    trust.pause();
                }
                return Ok(());
            }
        } else if peer.resume.is_some() {
            return Err(FAILED);
        }
        if automatic && sequence == 0 && !mutual {
            if !shared.lock().map_err(|_| FAILED)?.stopped {
                trust.pause();
            }
            return Ok(());
        }
        let active = transferring
            || peer.request.is_some()
            || frame.request.is_some()
            || !peer.ready
            || !frame.ready;
        if active {
            interactive_until = Instant::now() + Duration::from_millis(450);
        }
        receive(shared, sequence, peer)?;
        if !remembered {
            let mut state = shared.lock().map_err(|_| FAILED)?;
            if state.stopped {
                return Err(FAILED);
            }
            if sequence == 0 {
                state.remote_key = Some(remote);
                if mutual {
                    state.confirmed = true;
                } else {
                    state.status = code.clone();
                }
            }
            if state.connected {
                trust.remember(Route {
                    peer: remote,
                    address: *peer_address.ip(),
                    incoming: host,
                    name: state.device.clone(),
                    external: false,
                });
                remembered = true;
            }
        }
        sleep(if transferring {
            Duration::from_millis(15)
        } else if Instant::now() < interactive_until {
            Duration::from_millis(35)
        } else {
            PERIOD
        });
    }
    Ok(())
}

/// Require mutual consent and an ordered per-session sequence before delivery.
fn receive(shared: &Mutex<Shared>, sequence: u64, peer: Frame) -> Result<()> {
    let mut s = shared.lock().map_err(|_| FAILED)?;
    if peer.sequence != sequence || s.stopped || (s.connected && !peer.confirmed) {
        return Err(FAILED);
    }
    if peer.offset > 50000
        || peer.name != super::endpoint::device_name(&peer.name)
        || (sequence != 0 && s.device != peer.name)
    {
        return Err(FAILED);
    }
    s.device = peer.name;
    if s.confirmed && peer.confirmed {
        s.connected = true;
        s.status = "Connected".into();
        s.offset = peer.offset;
        if peer.part.is_some() && peer.state.is_none() {
            return Err(FAILED);
        }
        if let Some(mut state) = peer.state {
            if !state.valid() {
                return Err(FAILED);
            }
            state.cover = s.artwork.accept(state.revision, peer.part).ok_or(FAILED)?;
            if s.peer
                .as_ref()
                .is_none_or(|old| old.catalog != state.catalog || old.total != state.total)
            {
                s.rows.clear();
            }
            if state.first as usize == s.rows.len() {
                s.rows.append(&mut state.queue);
            }
            state.queue.clear();
            if let Some((revision, value, started)) = s.volume_preview
                && (revision != state.revision
                    || (peer.ready
                        && s.volume_request.is_none()
                        && value == state.volume
                        && started.elapsed() > PERIOD))
            {
                s.volume_preview = None;
            }
            s.peer = Some(state);
        }
        if let Some(request) = peer.request {
            if s.peer.is_none()
                || s.incoming.as_ref().is_some_and(|old| {
                    old.revision != request.revision || !request.action.replaces(&old.action)
                })
            {
                return Err(FAILED);
            }
            s.incoming = Some(request);
        }
    } else if peer.request.is_some() || peer.state.is_some() || peer.part.is_some() {
        return Err(FAILED);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Action, Link};

    /// Wait for a bounded poll, fail instead of hanging on a lost session.
    fn until(mut condition: impl FnMut() -> bool) {
        let start = Instant::now();
        while !condition() {
            assert!(start.elapsed() < Duration::from_secs(5));
            sleep(Duration::from_millis(20));
        }
    }

    /// Avoid taking the port of a developer's running player during tests.
    fn test_port() -> u16 {
        TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    }

    #[derive(Default, Clone)]
    struct TestStore(std::sync::Arc<Mutex<Option<String>>>);

    impl crate::PairingStore for TestStore {
        /// Reopen only this test installation's private memory.
        fn read(&self) -> Result<Option<String>> {
            Ok(self.0.lock().unwrap().clone())
        }

        /// Simulate a durable commit across player restarts.
        fn write(&self, value: &str) -> Result<()> {
            *self.0.lock().unwrap() = Some(value.to_owned());
            Ok(())
        }
    }

    /// Same address and name for every test installation. Only verified keys can bypass consent.
    fn open_pair(a: TestStore, b: TestStore) -> (Link, Link) {
        let mut pc = Link(Default::default(), crate::trust::Trust::start(a));
        let mut phone = Link(Default::default(), crate::trust::Trust::start(b));
        until(|| !pc.1.loading() && !phone.1.loading());
        let port = test_port();
        pc.begin(true, "127.0.0.1", port, "Studio PC").unwrap();
        until(|| pc.view().0.starts_with("Waiting at"));
        phone.begin(false, "127.0.0.1", port, "Phone").unwrap();
        phone.update(State::default());
        pc.update(State::default());
        (pc, phone)
    }

    /// Trust survives fresh sessions, but a different installation or one-sided revocation cannot reuse it.
    #[test]
    fn remember_only_mutually_confirmed_installations() {
        let a = TestStore::default();
        let b = TestStore::default();
        let (pc, phone) = open_pair(a.clone(), b.clone());
        until(|| pc.view().0.starts_with("Compare") && phone.view().0.starts_with("Compare"));
        let code = pc.view().0;
        pc.confirm(&code);
        sleep(PERIOD * 2);
        assert!(!pc.has_authenticated_peer());
        assert!(a.0.lock().unwrap().is_none() && b.0.lock().unwrap().is_none());
        assert!(phone.view().1.is_none());
        phone.confirm(&code);
        until(|| pc.1.status() == (1, "") && phone.1.status() == (1, ""));
        drop((pc, phone));

        let (pc, phone) = open_pair(a.clone(), TestStore::default());
        until(|| pc.view().0.starts_with("Compare") && phone.view().0.starts_with("Compare"));
        assert!(pc.view().1.is_none() && phone.view().1.is_none());
        drop((pc, phone));

        let (pc, phone) = open_pair(a.clone(), b.clone());
        until(|| pc.view().1.is_some() && phone.view().1.is_some());
        assert!(pc.has_authenticated_peer());
        let remote = pc.0.lock().unwrap().remote_key.unwrap();
        pc.stop();
        assert!(!pc.has_authenticated_peer());
        pc.1.forget(Some(remote));
        until(|| pc.1.status() == (0, ""));
        drop((pc, phone));

        let (pc, phone) = open_pair(a, b);
        until(|| pc.view().0.starts_with("Compare") && phone.view().0.starts_with("Compare"));
        assert_ne!(code, pc.view().0);
        phone.confirm(&code);
        assert!(!phone.confirmed());
        assert!(pc.view().1.is_none() && phone.view().1.is_none());
    }

    /// Coalesce rapid reversals without losing transport commands or painting older volume echoes.
    #[test]
    fn last_drag_wins_then_peer_edits_resume() {
        let (pc, phone) = open_pair(TestStore::default(), TestStore::default());
        until(|| pc.view().0.starts_with("Compare") && phone.view().0.starts_with("Compare"));
        let code = pc.view().0;
        pc.confirm(&code);
        phone.confirm(&code);
        until(|| pc.view().1.is_some() && phone.view().1.is_some());
        assert!(phone.send(0, Action::Play(true)));
        for value in [80, 41, 95, 2, 63] {
            assert!(phone.send(0, Action::Volume(value)));
            assert_eq!(phone.view().1.unwrap().volume, value);
        }
        assert!(!phone.send(0, Action::Volume(101)));
        until(|| matches!(pc.update(State::default()), Some(Action::Play(true))));
        until(|| matches!(pc.update(State::default()), Some(Action::Volume(63))));
        pc.update(State {
            volume: 63,
            ..Default::default()
        });
        until(|| phone.0.lock().unwrap().volume_preview.is_none());
        pc.update(State {
            volume: 17,
            ..Default::default()
        });
        until(|| phone.view().1.unwrap().volume == 17);
    }

    /// The phone can decline a PC request, then approve a fresh channel with a new code.
    #[test]
    fn phone_receives_then_pages_and_revokes() {
        let mut phone = Link::default();
        let mut pc = Link::default();
        let mut previous = String::new();
        for decline in [true, false] {
            let port = test_port();
            phone.begin(true, "127.0.0.1", port, "Phone").unwrap();
            until(|| phone.view().0.starts_with("Waiting at"));
            pc.begin(false, "127.0.0.1", port, "PC").unwrap();
            until(|| pc.view().0.starts_with("Compare") && phone.view().0.starts_with("Compare"));
            let code = phone.view().0;
            assert_eq!(pc.view().0, code);
            pc.confirm(&code);
            if decline {
                phone.stop();
                until(|| !phone.running() && !pc.running());
                assert!(pc.view().1.is_none());
                previous = code;
                continue;
            }
            assert_ne!(code, previous);
            phone.confirm(&previous);
            assert!(!phone.confirmed());
            phone.confirm(&code);
        }
        let cover: std::sync::Arc<str> = crate::artwork(&vec![44; crate::RGB]).unwrap().into();
        let mut state = State {
            service: Some(crate::ServicePage {
                page: 19,
                heading: "Albums".into(),
                libraries: vec!["Music".into()],
                library: 0,
                section: 1,
                offset: 0,
                total: 1,
                busy: false,
                failed: false,
                back: false,
                rows: vec![crate::ServiceRow {
                    title: "Album".into(),
                    detail: "Artist".into(),
                    seconds: 0,
                    playable: false,
                    collection: true,
                }],
            }),
            title: "Cântec".into(),
            revision: 7,
            duration: 200,
            catalog: 2,
            total: 103,
            cover: Some(cover.clone()),
            ..Default::default()
        };
        pc.update(State::default());
        until(|| {
            let first = phone.offset();
            state.first = first as u32;
            state.queue = (first..(first + crate::PAGE).min(103))
                .map(|n| crate::Row {
                    title: format!("Song {n}"),
                    duration: 90,
                })
                .collect();
            phone.update(state.clone());
            pc.loaded() == 103
        });
        assert_eq!(pc.view().1.unwrap().service.unwrap().rows[0].title, "Album");
        assert!(!pc.send(
            7,
            Action::Service {
                page: 18,
                intent: crate::Browse::Activate(0)
            }
        ));
        assert!(pc.send(
            7,
            Action::Service {
                page: 19,
                intent: crate::Browse::Activate(0)
            }
        ));
        until(|| {
            matches!(
                phone.update(state.clone()),
                Some(Action::Service {
                    page: 19,
                    intent: crate::Browse::Activate(0)
                })
            )
        });
        assert!(pc.send(7, Action::Seek(42)));
        until(|| matches!(phone.update(state.clone()), Some(Action::Seek(42))));
        until(|| pc.view().1.is_some_and(|s| s.cover.is_some()));
        assert_eq!(pc.rows(2, 102)[0].title, "Song 102");
        assert!(pc.rows(1, 0).is_empty());
        assert_eq!(pc.view().1.unwrap().cover, Some(cover));
        assert!(pc.send(7, Action::Select(102)));
        until(|| matches!(phone.update(state.clone()), Some(Action::Select(102))));
        state.catalog = 3;
        state.revision = 8;
        state.total = 0;
        state.first = 0;
        state.queue.clear();
        state.cover = Some("".into());
        phone.update(state);
        until(|| pc.loaded() == 0);
        assert!(pc.rows(2, 0).is_empty());
        assert!(!pc.send(7, Action::Select(102)));
        assert_eq!(pc.view().1.unwrap().cover.as_deref(), Some(""));
        pc.stop();
        until(|| phone.view().1.is_none());
    }

    /// Stale actions, invalid dimensions, large pages and pretend image URLs are rejected.
    #[test]
    fn reject_invalid_catalog_and_artwork() {
        let mut s = State {
            total: 50000,
            first: 49999,
            queue: vec![crate::Row::default()],
            ..Default::default()
        };
        assert!(s.valid());
        s.queue.push(crate::Row::default());
        assert!(!s.valid());
        s.first = 0;
        s.queue = vec![crate::Row::default(); crate::PAGE + 1];
        assert!(!s.valid());
        s.queue.clear();
        s.cover = Some("https://example.invalid/cover".into());
        assert!(!s.valid());
        s.cover = None;
        s.bpm = Some(f64::INFINITY);
        assert!(!s.valid());
        assert!(crate::pixels(&"!".repeat(crate::RGB * 4 / 3)).is_none());
        assert!(Action::Volume(9).replaces(&Action::Volume(7)));
        assert!(!Action::Volume(9).replaces(&Action::Next));
    }

    /// Exercise actual encrypted loopback, mutual confirmation, revisions and revocation.
    #[test]
    fn two_players_share_controls_only_while_confirmed() {
        let mut pc = Link::default();
        let mut phone = Link::default();
        let port = test_port();
        pc.begin(true, "127.0.0.1", port, "Studio PC").unwrap();
        until(|| pc.view().0.starts_with("Waiting at"));
        assert!(pc.start(true, "127.0.0.1").is_err());
        phone.begin(false, "127.0.0.1", port, "Pixel").unwrap();
        until(|| pc.view().0.starts_with("Compare") && phone.view().0.starts_with("Compare"));
        let code = pc.view().0;
        assert_eq!(code, phone.view().0);
        assert_eq!(pc.device(), "Pixel");
        assert_eq!(phone.device(), "Studio PC");
        let mut local = State {
            title: "Local".into(),
            revision: 1,
            ..Default::default()
        };
        pc.update(local.clone());
        phone.update(State {
            title: "Phone".into(),
            revision: 2,
            ..Default::default()
        });
        phone.confirm(&code);
        pc.confirm("Compare WRONG");
        sleep(PERIOD * 3);
        assert!(phone.view().1.is_none() && pc.view().1.is_none());
        assert!(!phone.send(1, Action::Play(true)));
        pc.confirm(&code);
        until(|| phone.view().1.is_some() && pc.view().1.is_some());
        assert_eq!(pc.view().1.unwrap().title, "Phone");
        assert_eq!(phone.view().1.unwrap().title, "Local");
        assert!(phone.send(1, Action::Volume(33)));
        until(|| matches!(pc.update(local.clone()), Some(Action::Volume(33))));
        assert!(pc.send(2, Action::Enabled(true)));
        until(|| {
            matches!(
                phone.update(State {
                    revision: 2,
                    ..Default::default()
                }),
                Some(Action::Enabled(true))
            )
        });
        assert!(!phone.send(0, Action::Next));
        assert!(phone.send(1, Action::Next));
        local.revision += 1;
        until(|| pc.0.lock().unwrap().incoming.is_some());
        assert!(pc.update(local).is_none());
        pc.stop();
        assert!(!pc.send(2, Action::Next));
        until(|| phone.view().1.is_none());
        assert!(!phone.send(1, Action::Next));
    }

    /// Reject command injection, repeated frames, oversized labels and off-LAN targets.
    #[test]
    fn reject_invalid_or_unauthorized_requests() {
        let shared = Mutex::new(Shared::default());
        let frame = || Frame {
            name: "Test".into(),
            offset: 0,
            sequence: 0,
            confirmed: true,
            known: false,
            resume: None,
            state: None,
            part: None,
            ready: true,
            request: Some(Request {
                revision: 0,
                action: Action::Next,
            }),
        };
        assert!(receive(&shared, 0, frame()).is_err());
        shared.lock().unwrap().confirmed = true;
        assert!(receive(&shared, 1, frame()).is_err());
        assert!(shared.lock().unwrap().incoming.is_none());
        assert!(serde_json::from_str::<Action>(r#"{"open":"/example"}"#).is_err());
        let invalid = State {
            title: "x".repeat(401),
            ..Default::default()
        };
        assert!(!invalid.valid());
        assert!(!invalid.accepts(&Action::Volume(101)));
        assert!(!invalid.accepts(&Action::Select(0)));
        assert!(!invalid.accepts(&Action::Band { index: 10, db: 0.0 }));
        assert!(!invalid.accepts(&Action::Band {
            index: 0,
            db: f64::NAN
        }));
        assert!(!invalid.accepts(&Action::Seek(1)));
        for ip in [
            "0.0.0.0",
            "example.test",
            "192.0.2.1",
            "255.255.255.255",
            "::",
        ] {
            assert!(Link::default().start(true, ip).is_err());
        }
    }
}
