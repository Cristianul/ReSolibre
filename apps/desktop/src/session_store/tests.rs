//! Real-file tests use isolated profiles; never the user's saved session or music.

use super::*;
use resolibre_core::equalizer::Equalizer;
use resolibre_core::queue::RepeatMode;
use resolibre_core::session::Volume;
use std::fs;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::PermissionsExt;

const HEADER_BYTES: usize = b"ReSolibre-Session-5\n".len();

/// Creates unique private test storage without depending on wall-clock timing.
fn directory() -> PathBuf {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("resolibre-session-{}-{id}", std::process::id()));
    fs::create_dir(&path).unwrap();
    path
}

/// Includes duplicate occurrences, unavailable Unicode/non-UTF8 references and manual EQ.
fn sample() -> StoredSession {
    let path = PathBuf::from("/missing/音楽.flac");
    StoredSession {
        audio: SavedSession {
            label_keys: Default::default(),
            paths: vec![
                path.clone(),
                PathBuf::from(std::ffi::OsString::from_vec(b"/missing/\xff.mp3".to_vec())),
                path,
            ]
            .into(),
            current: Some(2),
            volume: Volume::from_percent(23.0).unwrap(),
            equalizer: Equalizer::new(true, [3.0; 10], -1.0).unwrap(),
            edges: Default::default(),
            mix_enabled: false,
            shuffle: true,
            repeat: RepeatMode::One,
        },
        interface: InterfaceState::default(),
    }
}

/// Waits for one owned bounded file operation, without silently accepting a stuck job.
fn loaded(store: &mut SessionStore) -> Result<StoredSession, &'static str> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(saved) = store.poll(false)? {
            return Ok(saved);
        }
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(2));
    }
}

/// Flushes pending updates, including any change arriving during an older transaction.
fn flushed(store: &mut SessionStore) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while store.busy() {
        store.poll(true).unwrap();
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(2));
    }
}

/// V1/V2/V3 migrate without enabling MIX; V5 validates every persisted processing/interface flag.
#[test]
fn processing_intent_migrates_and_rejects_unknown_modes() {
    use resolibre_core::playback_edges::{FadeMode, PlaybackEdges};
    let mut saved = sample();
    for fade in [FadeMode::Off, FadeMode::In, FadeMode::Out, FadeMode::Both] {
        saved.audio.edges = PlaybackEdges { trim: true, fade };
        let bytes = format::encode(&saved).unwrap();
        assert_eq!(format::decode(&bytes).unwrap(), saved);
        let mut v4 = bytes[..bytes.len() - 2].to_vec();
        v4[HEADER_BYTES - 2] = b'4';
        assert_eq!(format::decode(&v4).unwrap(), saved);
        let mut v3 = bytes[..bytes.len() - 3].to_vec();
        v3[HEADER_BYTES - 2] = b'3';
        assert_eq!(format::decode(&v3).unwrap(), saved);
        let mut v2 = bytes[..bytes.len() - 6].to_vec();
        v2[HEADER_BYTES - 2] = b'2';
        assert_eq!(format::decode(&v2).unwrap(), saved);
        for offset in 1..=6 {
            let mut invalid = bytes.clone();
            let length = invalid.len();
            invalid[length - offset] = 2;
            assert!(format::decode(&invalid).is_err());
        }
        for (offset, value) in [(7, 4), (8, 2)] {
            let mut invalid = bytes.clone();
            let length = invalid.len();
            invalid[length - offset] = value;
            assert!(format::decode(&invalid).is_err());
        }
        let mut legacy = bytes[..bytes.len() - 8].to_vec();
        legacy[HEADER_BYTES - 2] = b'1';
        let restored = format::decode(&legacy).unwrap();
        let mut expected = saved.clone();
        expected.audio.edges = PlaybackEdges::default();
        assert_eq!(restored, expected);
    }
}

/// MIX survives restart while every older session version defaults to disabled.
#[test]
fn mix_intent_roundtrips_and_old_profiles_stay_disabled() {
    let mut saved = sample();
    saved.audio.mix_enabled = true;
    let bytes = format::encode(&saved).unwrap();
    assert_eq!(format::decode(&bytes).unwrap(), saved);
    let mut old = bytes[..bytes.len() - 3].to_vec();
    old[HEADER_BYTES - 2] = b'3';
    saved.audio.mix_enabled = false;
    assert_eq!(format::decode(&old).unwrap(), saved);
}

/// Strict decoding rejects all truncated records and invalid domain/path values atomically.
#[test]
fn format_roundtrip_and_rejection() {
    let saved = sample();
    let bytes = format::encode(&saved).unwrap();
    assert_eq!(format::decode(&bytes).unwrap(), saved);
    for (legacy, expected) in [(-24.0_f64, -2.0), (12.0, 2.0)] {
        let mut legacy_bytes = bytes[..bytes.len() - 8].to_vec();
        legacy_bytes[HEADER_BYTES - 2] = b'1';
        legacy_bytes[HEADER_BYTES + 9..HEADER_BYTES + 17].copy_from_slice(&legacy.to_le_bytes());
        let mut expected_session = saved.clone();
        expected_session.audio.equalizer = Equalizer::new(true, [3.0; 10], expected).unwrap();
        assert_eq!(format::decode(&legacy_bytes).unwrap(), expected_session);
    }
    assert_eq!(
        format::decode(&format::encode(&StoredSession::default()).unwrap()).unwrap(),
        StoredSession::default()
    );
    for length in 0..bytes.len() {
        assert!(format::decode(&bytes[..length]).is_err());
    }
    let mut extra = bytes.clone();
    extra.push(0);
    assert!(format::decode(&extra).is_err());
    let mut version = bytes.clone();
    version[HEADER_BYTES - 2] = b'9';
    assert!(format::decode(&version).is_err());
    let mut invalid = bytes.clone();
    invalid[HEADER_BYTES..HEADER_BYTES + 8].copy_from_slice(&f64::NAN.to_le_bytes());
    // No NaN in the body may reach Volume or EQ.
    assert!(format::decode(&invalid).is_err());
    assert!(format::decode(&vec![0; format::MAX_BYTES as usize + 1]).is_err());
    for (offset, replacement) in [
        (HEADER_BYTES + 8, vec![2]), // EQ enable flag.
        (HEADER_BYTES + 9, f64::INFINITY.to_le_bytes().to_vec()),
        (HEADER_BYTES + 17, 13.0_f64.to_le_bytes().to_vec()), // Out-of-range band gain.
        (HEADER_BYTES + 97, vec![2]),                         // Shuffle flag.
        (HEADER_BYTES + 98, vec![3]),                         // Unknown repeat mode.
        (HEADER_BYTES + 99, 3_u32.to_le_bytes().to_vec()),    // Invalid selected occurrence.
        (HEADER_BYTES + 103, u32::MAX.to_le_bytes().to_vec()), // Huge occurrence count.
        (HEADER_BYTES + 107, u32::MAX.to_le_bytes().to_vec()), // Huge path length.
        (HEADER_BYTES + 111, vec![b'r']),                     // Relative path.
        (HEADER_BYTES + 112, vec![0]),                        // NUL inside a path.
    ] {
        let mut invalid = bytes.clone();
        invalid[offset..offset + replacement.len()].copy_from_slice(&replacement);
        assert!(format::decode(&invalid).is_err());
    }
    let maximum = StoredSession {
        audio: SavedSession {
            paths: vec![
                PathBuf::from("/music/album/song.flac");
                resolibre_core::queue::MAX_QUEUE_ITEMS
            ]
            .into(),
            current: Some(resolibre_core::queue::MAX_QUEUE_ITEMS - 1),
            ..SavedSession::default()
        },
        interface: InterfaceState::default(),
    };
    assert_eq!(
        format::decode(&format::encode(&maximum).unwrap()).unwrap(),
        maximum
    );
    for paths in [
        vec![PathBuf::from("relative.mp3")],
        vec![PathBuf::from("https://host/audio")],
        vec![PathBuf::from("/bad\0name")],
        vec![PathBuf::from("/a"); resolibre_core::queue::MAX_QUEUE_ITEMS + 1],
    ] {
        let invalid = StoredSession {
            audio: SavedSession {
                paths: paths.into(),
                ..saved.audio.clone()
            },
            ..saved.clone()
        };
        assert!(format::encode(&invalid).is_err());
    }
    let invalid = StoredSession {
        audio: SavedSession {
            current: Some(3),
            ..saved.audio.clone()
        },
        ..saved
    };
    assert!(format::encode(&invalid).is_err());
}

/// Autosave survives a new store, coalesces pending changes, preserves duplicates and locks writers.
#[test]
fn restart_latest_settings_and_profile_isolation() {
    let directory = directory();
    let mut store = SessionStore::start(directory.clone()).unwrap();
    assert_eq!(loaded(&mut store).unwrap(), StoredSession::default());
    let mut competing = SessionStore::start(directory.clone()).unwrap();
    assert!(loaded(&mut competing).is_err());
    assert!(!competing.busy());
    store.observe(sample());
    store.poll(false).unwrap();
    assert!(!directory.join(FILE_NAME).exists());
    let deadline = Instant::now() + Duration::from_secs(5);
    while store.busy() {
        store.poll(false).unwrap();
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(
        format::decode(&fs::read(directory.join(FILE_NAME)).unwrap()).unwrap(),
        sample()
    );
    store.observe(StoredSession {
        audio: SavedSession {
            volume: Volume::from_percent(15.0).unwrap(),
            ..sample().audio
        },
        ..sample()
    });
    store.poll(true).unwrap();
    let latest = StoredSession {
        audio: SavedSession {
            volume: Volume::from_percent(0.0).unwrap(),
            ..sample().audio
        },
        interface: InterfaceState {
            library_order: crate::LibraryOrder::TitleDescending,
            spectrum: true,
            equalizer_visible: false,
            library_visible: false,
            close_to_tray: false,
            share_media: false,
        },
    };
    store.observe(latest.clone());
    flushed(&mut store);
    assert_eq!(
        fs::metadata(directory.join(FILE_NAME))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    drop(store);
    let mut restored = SessionStore::start(directory.clone()).unwrap();
    assert_eq!(loaded(&mut restored).unwrap(), latest);
    let other = self::directory();
    let mut isolated = SessionStore::start(other.clone()).unwrap();
    assert_eq!(loaded(&mut isolated).unwrap(), StoredSession::default());
    restored.observe(StoredSession::default());
    flushed(&mut restored);
    drop(restored);
    let mut empty = SessionStore::start(directory.clone()).unwrap();
    assert_eq!(loaded(&mut empty).unwrap(), StoredSession::default());
    drop(empty);
    drop(isolated);
    drop(competing);
    fs::remove_dir_all(directory).unwrap();
    fs::remove_dir_all(other).unwrap();
}

/// Corruption is never replaced with empty defaults; failing writes retain the last good file.
#[test]
fn corrupt_and_failed_writes_preserve_previous_session() {
    let directory = directory();
    fs::write(directory.join(FILE_NAME), b"unknown version").unwrap();
    let mut store = SessionStore::start(directory.clone()).unwrap();
    assert!(loaded(&mut store).is_err());
    store.observe(sample());
    store.poll(true).unwrap();
    assert_eq!(
        fs::read(directory.join(FILE_NAME)).unwrap(),
        b"unknown version"
    );
    drop(store);
    let original = format::encode(&sample()).unwrap();
    fs::write(directory.join(FILE_NAME), &original).unwrap();
    let mut store = SessionStore::start(directory.clone()).unwrap();
    loaded(&mut store).unwrap();
    fs::write(
        directory.join(format!(".{FILE_NAME}-{}.tmp", std::process::id())),
        b"occupied",
    )
    .unwrap();
    store.observe(StoredSession::default());
    let deadline = Instant::now() + Duration::from_secs(5);
    while store.poll(true).is_ok() {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(fs::read(directory.join(FILE_NAME)).unwrap(), original);
    drop(store);
    fs::remove_dir_all(directory).unwrap();
}

/// Shared storage rejects links/FIFOs for both settings and locks without reading private targets.
#[test]
fn special_files_and_directories_are_rejected() {
    let directory = directory();
    for name in [FILE_NAME, "session.lock"] {
        // A prior rejected settings read still creates the independent regular lock file.
        let _ = fs::remove_file(directory.join(name));
        std::os::unix::fs::symlink("missing", directory.join(name)).unwrap();
        let mut store = SessionStore::start(directory.clone()).unwrap();
        assert!(loaded(&mut store).is_err());
        drop(store);
        fs::remove_file(directory.join(name)).unwrap();
        assert!(
            std::process::Command::new("mkfifo")
                .arg(directory.join(name))
                .status()
                .unwrap()
                .success()
        );
        let mut store = SessionStore::start(directory.clone()).unwrap();
        assert!(loaded(&mut store).is_err());
        drop(store);
        fs::remove_file(directory.join(name)).unwrap();
    }
    fs::remove_file(directory.join("session.lock")).ok();
    fs::remove_file(directory.join("profile.lock")).ok();
    fs::remove_dir(&directory).unwrap();
    std::os::unix::fs::symlink("missing", &directory).unwrap();
    let mut store = SessionStore::start(directory.clone()).unwrap();
    assert!(loaded(&mut store).is_err());
    drop(store);
    fs::remove_file(directory).unwrap();
}

/// Read-only and corrupt-session windows retain profile access, preventing reset beneath live readers.
#[test]
fn failed_session_load_retains_reset_protection() {
    let path = directory();
    let mut owner = SessionStore::start(path.clone()).unwrap();
    loaded(&mut owner).unwrap();
    let mut reader = SessionStore::start(path.clone()).unwrap();
    assert!(loaded(&mut reader).is_err());
    assert!(reader.profile_available());
    let (_, activity) = owner.reset_target().unwrap();
    assert!(activity.make_exclusive().is_err());
    drop(reader);
    activity.make_exclusive().unwrap();
    drop(activity);
    drop(owner);
    fs::write(path.join(FILE_NAME), b"corrupt").unwrap();
    let mut corrupt = SessionStore::start(path.clone()).unwrap();
    assert!(loaded(&mut corrupt).is_err());
    let (_, activity) = corrupt.reset_target().unwrap();
    activity.make_exclusive().unwrap();
    drop(activity);
    drop(corrupt);
    fs::remove_dir_all(path).unwrap();
}

/// Remote imports round-trip as validated references while embedded logins cannot be written.
#[test]
fn network_library_is_data_only() {
    let mut saved = sample();
    saved.audio.paths = vec![
        "smb://nas/music/Ä.flac".into(),
        "ftps://host/music/a.wav".into(),
        "/local/next.mp3".into(),
    ]
    .into();
    let bytes = format::encode(&saved).unwrap();
    assert_eq!(format::decode(&bytes).unwrap(), saved);
    for address in [
        "ftp://host/../song.mp3",
        "smb://user:pass@nas/music/song.mp3",
        "http://host/t.mp3",
    ] {
        Arc::make_mut(&mut saved.audio.paths)[0] = address.into();
        assert!(format::encode(&saved).is_err());
    }
}

/// Old queue entries keep their original destination without making a network request.
#[test]
fn jellyfin_restore_preserves_legacy_ports() {
    let mut stored = sample();
    let path =
        "Music [11111111111111111111111111111111]/Track [22222222222222222222222222222222].wav";
    Arc::make_mut(&mut stored.audio.paths)[0] = format!("jellyfin://nas/{path}").into();
    let restored = format::decode(&format::encode(&stored).unwrap()).unwrap();
    assert_eq!(
        restored.audio.paths[0],
        PathBuf::from(format!("jellyfin://nas:8920/{path}"))
    );
    assert_eq!(
        format::decode(&format::encode(&restored).unwrap()).unwrap(),
        restored
    );
}

/// Scope hints survive restart only for network occurrences, never authorize local lookups.
#[test]
fn offline_metadata_keys_are_bounded_and_aligned() {
    let mut saved = sample();
    Arc::make_mut(&mut saved.audio.paths)[1] = "smb://nas/share/song.flac".into();
    saved.audio.label_keys = vec![[0; 32], [8; 32], [0; 32]].into();
    let mut bytes = format::encode(&saved).unwrap();
    assert_eq!(format::decode(&bytes).unwrap(), saved);
    *bytes.last_mut().unwrap() = 1;
    assert!(format::decode(&bytes).is_err());
    bytes.pop();
    assert!(format::decode(&bytes).is_err());
    saved.audio.label_keys = vec![[0; 32]].into();
    assert!(format::encode(&saved).is_err());
}

/// Only sorted views use V7. Older files keep queue order and every version preserves source identity.
#[test]
fn library_order_roundtrips_with_and_without_network_keys() {
    use crate::LibraryOrder;

    let mut stored = sample();
    for scoped in [false, true] {
        if scoped {
            Arc::make_mut(&mut stored.audio.paths)[1] = "smb://nas/share/song.flac".into();
            stored.audio.label_keys = vec![[0; 32], [8; 32], [0; 32]].into();
        }
        for order in [
            LibraryOrder::Queue,
            LibraryOrder::ArtistAscending,
            LibraryOrder::ArtistDescending,
            LibraryOrder::TitleAscending,
            LibraryOrder::TitleDescending,
        ] {
            stored.interface.library_order = order;
            let bytes = format::encode(&stored).unwrap();
            let version = if order != LibraryOrder::Queue {
                b'7'
            } else if scoped {
                b'6'
            } else {
                b'5'
            };
            assert_eq!(bytes[HEADER_BYTES - 2], version);
            assert_eq!(format::decode(&bytes).unwrap(), stored);
        }
    }
}

/// A missing or malformed sort setting must never shift label keys or trigger a partial restore.
#[test]
fn sorted_session_rejects_bad_codes_flags_and_lengths() {
    let mut saved = sample();
    saved.interface.library_order = crate::LibraryOrder::ArtistAscending;
    let bytes = format::encode(&saved).unwrap();
    let end = bytes.len();
    for (offset, value) in [(2, 0), (2, 5), (2, 255), (1, 1), (1, 2)] {
        let mut invalid = bytes.clone();
        invalid[end - offset] = value;
        assert!(format::decode(&invalid).is_err());
    }
    for length in 0..end {
        assert!(format::decode(&bytes[..length]).is_err());
    }
    let mut extra = bytes;
    extra.push(0);
    assert!(format::decode(&extra).is_err());
}
