//! Two isolated Linux network namespaces, connected by the fixture in tools/check_device_discovery.sh.
#![cfg(target_os = "linux")]

use resolibre_link::{Endpoint, PairingStore, State};
use std::os::unix::net::UnixDatagram;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Default)]
struct Store(Arc<Mutex<Option<String>>>);

impl PairingStore for Store {
    /// Restore only the synthetic installation owned by this namespace.
    fn read(&self) -> Result<Option<String>, &'static str> {
        Ok(self.0.lock().unwrap().clone())
    }

    /// Keep the test identity in memory across endpoint restarts.
    fn write(&self, value: &str) -> Result<(), &'static str> {
        *self.0.lock().unwrap() = Some(value.to_owned());
        Ok(())
    }
}

/// Compare codes outside the test LAN over the fixture's private local socket.
fn agree(channel: &UnixDatagram, other: &str, value: &str) {
    let path = std::path::PathBuf::from(std::env::var_os("RESOLIBRE_TEST_DIR").unwrap());
    channel.send_to(value.as_bytes(), path.join(other)).unwrap();
    let mut buffer = [0; 64];
    let length = channel.recv(&mut buffer).unwrap();
    assert!(buffer[..length] == *value.as_bytes());
}

/// Wait for both snapshots without opening Devices, accepting a prompt or sending playback.
fn connected(endpoint: &mut Endpoint) {
    let deadline = Instant::now() + Duration::from_secs(17);
    loop {
        assert!(Instant::now() < deadline, "automatic connection timed out");
        endpoint.poll();
        endpoint.link.update(State::default());
        let (status, peer) = endpoint.view();
        assert!(!status.starts_with("Compare"));
        if peer.is_some() && endpoint.pairings() == (1, "") {
            return;
        }
        std::thread::sleep(Duration::from_millis(40));
    }
}

/// A replacement at the same address must receive neither a prompt nor private playback state.
fn reject_replacement(phone: bool, caller: bool, name: &str, store: Store) {
    let identity = if caller { store } else { Store::default() };
    let mut device = Endpoint::remembered(phone, name, identity);
    if phone && !caller {
        device.discover(true);
    }
    let deadline = Instant::now() + Duration::from_secs(12);
    while device.notice != "Connection closed" {
        assert!(
            Instant::now() < deadline,
            "missing attempt to verify replacement"
        );
        device.poll();
        device.link.update(State::default());
        let (status, peer) = device.view();
        assert!(!status.starts_with("Compare") && status != "Connected" && peer.is_none());
        std::thread::sleep(Duration::from_millis(40));
    }
    assert_eq!(device.pairings().0, usize::from(caller));
}

/// Persist Off while the last route still exists, then cold-start the actual listener.
fn restart_hidden(mut desktop: Endpoint, store: Store) -> Endpoint {
    let deadline = Instant::now() + Duration::from_secs(5);
    desktop.discover(false);
    while desktop.closing() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(desktop);

    let mut restarted = Endpoint::remembered(false, "ReSolibre PC", store);
    while !restarted.view().0.starts_with("Waiting at") {
        assert!(Instant::now() < deadline);
        restarted.poll();
        std::thread::sleep(Duration::from_millis(40));
    }
    assert_eq!(restarted.pairings(), (1, ""));
    assert!(!restarted.discovering);
    assert!(restarted.network().0.is_empty());
    assert!(std::net::TcpListener::bind("192.168.42.1:43187").is_ok());
    restarted
}

/// Discover and pair two disposable installations, then restart without a manual join.
#[test]
#[ignore = "requires two isolated network namespaces"]
fn discover_and_request() {
    let phone = match std::env::var("RESOLIBRE_TEST_ROLE").unwrap().as_str() {
        "phone" => true,
        "pc" => false,
        _ => panic!("missing test role"),
    };
    let (own, other) = if phone {
        ("Lab phone", "ReSolibre PC")
    } else {
        ("ReSolibre PC", "Lab phone")
    };
    let folder = std::path::PathBuf::from(std::env::var_os("RESOLIBRE_TEST_DIR").unwrap());
    let channel = UnixDatagram::bind(folder.join(own)).unwrap();
    channel
        .set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    for caller in [phone, !phone] {
        verify_session(&channel, own, other, phone, caller);
        agree(&channel, other, "finished");
    }
    std::fs::remove_file(folder.join(own)).unwrap();
}

/// Exercise the same cold starts and rejection paths in each direction.
fn verify_session(channel: &UnixDatagram, own: &str, other: &str, phone: bool, caller: bool) {
    let expected = if phone {
        "192.168.42.1"
    } else {
        "192.168.42.2"
    };
    let store = Store::default();
    let mut endpoint = Endpoint::remembered(phone, own, store.clone());
    // Only the phone explicitly enables discovery. The desktop has no saved route.
    if phone {
        endpoint.discover(true);
    }
    let deadline = Instant::now() + Duration::from_secs(18);
    let mut found = false;
    let mut requested = false;
    loop {
        assert!(Instant::now() < deadline, "discovery or pairing timed out");
        endpoint.poll();
        if !phone && endpoint.session > 0 {
            assert!(endpoint.discovering, "desktop not visible at startup");
        }
        let (status, peer) = endpoint.view();
        assert!(peer.is_none(), "shared playback before confirmation");
        if status.starts_with("Compare ") {
            assert!(found, "request arrived before discovery");
            assert_eq!(endpoint.link.device(), other);
            assert_eq!(endpoint.incoming, !caller);
            agree(channel, other, &status);
            endpoint.link.confirm(&status);
            break;
        }
        let rows = endpoint.suggestions();
        if let Some(row) = rows.iter().find(|row| row.address == expected) {
            assert_eq!(row.name, other);
            if !found {
                found = true;
                // Wait for the next announcement so the other side has seen us too.
                std::thread::sleep(Duration::from_millis(2400));
            }
            if caller && !requested {
                endpoint.open(expected).unwrap();
                requested = true;
            }
        }
        std::thread::sleep(Duration::from_millis(40));
    }

    connected(&mut endpoint);
    endpoint.select(endpoint.session, phone);
    while !endpoint.pairings().1.is_empty() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    agree(channel, other, "paired");
    drop(endpoint);
    agree(channel, other, "replacement");
    reject_replacement(phone, caller, own, store.clone());
    agree(channel, other, "restart");
    let mut endpoint = Endpoint::remembered(phone, own, store.clone());
    connected(&mut endpoint);
    assert!(endpoint.discovering);
    assert_eq!(endpoint.external(), phone);
    endpoint.select(endpoint.session + 1, !phone);
    assert_eq!(endpoint.external(), phone);
    agree(channel, other, "resumed");
    if !phone {
        endpoint = restart_hidden(endpoint, store);
    }
    agree(channel, other, "hidden");
    // Allow a retry window while the PC is hidden.
    for _ in 0..75 {
        endpoint.poll();
        std::thread::sleep(Duration::from_millis(40));
    }
    assert!(endpoint.view().1.is_none());
    if !phone {
        endpoint.discover(true);
    }
    connected(&mut endpoint);
    agree(channel, other, "visible");
    if !caller {
        endpoint.disconnect();
    }
    for _ in 0..125 {
        endpoint.poll();
        endpoint.link.update(State::default());
        assert!(!endpoint.view().0.starts_with("Compare"));
        std::thread::sleep(Duration::from_millis(40));
    }
    assert!(endpoint.view().1.is_none());
    assert_eq!(endpoint.pairings(), (1, ""));
}
