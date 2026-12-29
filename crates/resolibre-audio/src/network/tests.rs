//! Unit tests and the private server harness entry point. Never run against user servers.
use super::*;

// Each loopback journey runs alone in a disposable process.
pub(super) static MEDIA_BYTES: AtomicU64 = AtomicU64::new(0);
use crate::{
    AudioOutput,
    session::{Command as Action, Session, Snapshot},
};
#[cfg(windows)]
use resolibre_core::session::SessionState;
#[cfg(unix)]
use resolibre_core::{
    PlaybackEvent,
    session::{SessionState, Volume},
};

/// No credentials, schemes, escape sequences or traversal can be smuggled in the address.
#[test]
fn rejects_ambiguous_destinations_before_io() {
    for address in [
        "file:///etc/file.wav",
        "http://host/t.wav",
        "smb://user:pass@host/share/file.wav",
        "smb://host/share",
        "smb://host/share/../file.wav",
        "smb://host/share/./file.wav",
        "smb://host/IPC$/file.wav",
        "smb://host/share/dir\\file.wav",
        "smb://host/share/t.wav:ads.wav",
        "smb://host/share/%2e%2e/test.wav",
        "ftp://host:0/s.wav",
        "ftp://host:65536/s.wav",
        "ftp://host/s.wav\r\nRETR b.wav",
        "ftp://host/a.m3u",
        "ftp://host/a.wav?key=t.wav",
        "smb://host//s.wav",
        "smb://host/dir/a\0.wav",
        "ftp://host/a.wav#b.wav",
    ] {
        assert!(NetworkTrack::new(address, "", "").is_err());
    }
    assert!(NetworkTrack::new("ftp://host/s.wav", "account", "secret").is_err());
    assert!(NetworkTrack::new("ftps://host/s.wav", "account", "token\n").is_err());
    assert!(NetworkTrack::new("smb3://host/music/s.wav", "", "").is_err());
    assert!(NetworkTrack::new("sftp://host/s.wav", "", "").is_err());
    assert!(NetworkTrack::new("sftp://host/s.wav", "demo", "secret").is_ok());
    assert!(Directory::new("sftp://demo@host/", "demo", "secret").is_err());
    assert!(Directory::new("sftp://host/../private", "demo", "secret").is_err());
    let root = Directory::new("sftp://host:2222/", "demo", "secret").unwrap();
    assert!(root.parent().is_none());
    assert_eq!(
        root.child("Mixtape").unwrap().parent().unwrap().address(),
        root.address()
    );
    assert!(
        NetworkTrack::new(
            "smb://host/share/Muzică nouă.flac",
            "group\\member",
            "secret"
        )
        .is_ok()
    );
    assert!(NetworkTrack::new("ftps://host:2121/s.wav", "account", "secret").is_ok());
}

/// Provide a private five-byte recording without a live server.
#[cfg(unix)]
fn test_recording() -> (Source, UnixStream) {
    let (socket, peer) = UnixStream::pair().unwrap();
    let child = Command::new("/usr/bin/true").spawn().unwrap();
    let source = Source {
        socket,
        child,
        opened: true.into(),
        failed: false.into(),
        cancelled: false.into(),
        size: 5.into(),
        offset: 0.into(),
        probe_budget: None,
        has_open_facts: false,
        smb: false,
        jellyfin: false,
        buffer: Default::default(),
        playback_key: Default::default(),
    };
    (source, peer)
}

/// Unaligned seeks use whole blocks, even when the helper returns short reads.
#[test]
#[cfg(unix)]
fn buffered_short_reads_and_seeks() {
    let (source, mut peer) = test_recording();
    let cache = PlaybackBuffer::new(5, None, false).unwrap();
    assert!(source.buffer.set(std::sync::Arc::new(cache)).is_ok());
    peer.write_all(b"\0\0\0\x02ab\0\0\0\x03cde").unwrap();
    source.offset.store(3, Ordering::Release);
    let mut bytes = [0; 5];
    assert_eq!(source.read_at_cursor(&mut bytes).unwrap(), 2);
    assert_eq!(&bytes[..2], b"de");
    assert_eq!(source.read_at_cursor(&mut bytes).unwrap(), 0);

    peer.shutdown(Shutdown::Write).unwrap();
    source.offset.store(0, Ordering::Release);
    assert_eq!(source.read_at_cursor(&mut bytes).unwrap(), 5);
    assert_eq!(&bytes, b"abcde");
    source.offset.store(0, Ordering::Release);
    source.cancel();
    assert!(source.read_at_cursor(&mut bytes).is_err());
}

/// A private socket fixture supplies short, truncated and malformed replies without a server.
#[test]
#[cfg(unix)]
fn bounded_reads_and_eof() {
    let (source, mut peer) = test_recording();
    let mut buffer = [0; 5];
    peer.write_all(b"\0\0\0\x02ab\0\0\0\x03cde").unwrap();
    assert_eq!(source.read_at_cursor(&mut buffer).unwrap(), 2);
    assert_eq!(source.read_at_cursor(&mut buffer[2..]).unwrap(), 3);
    assert_eq!(&buffer, b"abcde");
    assert_eq!(source.read_at_cursor(&mut buffer).unwrap(), 0);
    for header in [0u32, 6, u32::MAX] {
        source.offset.store(0, Ordering::Release);
        peer.write_all(&header.to_be_bytes()).unwrap();
        assert!(source.read_at_cursor(&mut buffer).is_err());
    }
    peer.write_all(b"\0\0\0\x04ab").unwrap();
    peer.shutdown(Shutdown::Write).unwrap();
    assert!(source.read_at_cursor(&mut buffer).is_err());
}

/// Wait for confirmed native state rather than a queued command acknowledgement.
fn wait(session: &Session, stage: &str, accept: impl Fn(&Snapshot) -> bool) -> Snapshot {
    let start = Instant::now();
    loop {
        let view = session.snapshot();
        if accept(&view) {
            return view;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10)
                && (stage == "stop"
                    || view.reconnect.is_some()
                    || view.state != SessionState::Failed),
            "stage {stage} state {:?} mix {:?} position {:?} error {:?}",
            view.state,
            view.mix_status,
            view.position,
            view.error
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Verify forward and backward seeks, pause and stale generation handling.
fn journey(session: &Session, buffered_wave: bool) {
    let view = wait(session, "play", |s| {
        s.network
            && s.state == SessionState::Playing
            && s.seekable
            && s.position.is_some_and(|p| p > 0.1)
    });
    assert_eq!(view.saved.paths.len(), 1);
    assert!(view.current.is_none());
    // The test WAV contains 120 s of stereo PCM16. Wait for actual read-ahead,
    // then require both directions to use the buffered bytes.
    if buffered_wave {
        wait(session, "read ahead", |_| {
            MEDIA_BYTES.load(Ordering::Relaxed) >= 120 * 48000 * 4 + 44
        });
    }
    let before = MEDIA_BYTES.load(Ordering::Relaxed);
    let revision = session.submit(Action::SetMix(true)).unwrap();
    let preview = wait(session, "reject preview transition", |s| {
        s.revision >= revision
    });
    assert!(preview.error.is_some() && !preview.mix_enabled && preview.network);
    let generation = view.generation;
    session.submit(Action::SetPlaying(false)).unwrap();
    wait(session, "pause", |s| s.state == SessionState::Paused);
    session
        .submit(Action::Seek {
            generation,
            seconds: 103.,
        })
        .unwrap();
    wait(session, "paused seek", |s| {
        s.state == SessionState::Paused && s.position.is_some_and(|p| (p - 103.).abs() < 0.3)
    });
    for seconds in [12., 90., 33., 72., 9.] {
        session
            .submit(Action::Seek {
                generation,
                seconds,
            })
            .unwrap();
    }
    session
        .submit(Action::Seek {
            generation: generation - 1,
            seconds: 80.,
        })
        .unwrap();
    session.submit(Action::SetPlaying(true)).unwrap();
    wait(session, "resume", |s| {
        s.state == SessionState::Playing && s.position.is_some_and(|p| (9.1..10.5).contains(&p))
    });
    if buffered_wave {
        let extra = MEDIA_BYTES.load(Ordering::Relaxed) - before;
        eprintln!("stage extra media bytes {extra}");
        assert_eq!(extra, 0);
    }
}

/// Decode to a bounded PCM sink in an owned fixture directory for external signal checks.
#[cfg(unix)]
fn capture(track: NetworkTrack) {
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(
        std::fs::metadata(".").unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert!(std::fs::symlink_metadata("capture.wav").is_err());
    let mut player = LocalPlayer::open_network(
        track,
        AudioOutput::CapturePcm { resample: false },
        Volume::from_percent(100.).unwrap(),
        Default::default(),
    )
    .unwrap();
    let start = Instant::now();
    loop {
        assert!(start.elapsed() < Duration::from_secs(10));
        match player.poll_event().unwrap() {
            Some(PlaybackEvent::Loaded) => player.set_paused(false).unwrap(),
            Some(PlaybackEvent::Ended) => break,
            None => {}
        }
    }
}

/// Exercise real libmpv, session ownership and direct loopback protocols from the Python lab.
#[test]
#[ignore = "run tools/check_network_playback.py"]
fn loopback() {
    let (case, scheme, port, path, user, password): (String, String, u16, String, String, String) =
        serde_json::from_reader(io::stdin().take(8192)).expect("private harness required");
    assert!(port > 1024);
    if case == "cancel_index" {
        cancel_stalled_index(&scheme, port);
        return;
    }
    if case == "cancel_list" {
        cancel_stalled_folder(&scheme, port);
        return;
    }
    if case == "shares" {
        let address = format!("{scheme}://127.0.0.1:{port}");
        let server = Directory::new(&address, &user, &password).unwrap();
        let cancel = AtomicBool::new(false);
        let shares = server.list(&cancel).expect("list disk shares");
        assert!(
            shares
                .entries
                .iter()
                .all(|(name, folder)| *folder && !name.ends_with('$'))
        );
        let (name, _) = shares
            .entries
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("music"))
            .unwrap();
        let music = server.child(name).unwrap();
        assert!(
            music
                .list(&cancel)
                .unwrap()
                .entries
                .contains(&("Album".into(), true))
        );
        assert_eq!(
            music
                .child("Album")
                .unwrap()
                .expand(&cancel)
                .unwrap()
                .paths
                .len(),
            2
        );
        return;
    }
    if case == "library" {
        library(&scheme, port, &user, &password);
        return;
    }
    let address = format!("{scheme}://127.0.0.1:{port}/{path}");
    if matches!(case.as_str(), "large" | "overflow") {
        large_import(
            Directory::new(&address, &user, &password).unwrap(),
            case == "overflow",
        );
        return;
    }
    if case == "mixed" {
        mixed_sources(Directory::new(&address, &user, &password).unwrap());
        return;
    }
    if case == "mix" {
        mix(
            Directory::new(&address, &user, &password).unwrap(),
            scheme.starts_with("smb") || scheme == "sftp",
        );
        return;
    }
    if matches!(case.as_str(), "edges" | "unstamped") {
        network_edges(
            Directory::new(&address, &user, &password).unwrap(),
            case == "edges",
        );
        return;
    }
    if case == "index" {
        index_import(Directory::new(&address, &user, &password).unwrap());
        return;
    }
    let track = if is_jellyfin(&address) {
        let root = Directory::new(&address, &user, &password).unwrap();
        if case == "cancel_login" {
            let cancel = std::sync::Arc::new(AtomicBool::new(false));
            let observed = cancel.clone();
            let worker = std::thread::spawn(move || root.list(&observed));
            std::thread::sleep(Duration::from_millis(400));
            assert!(!worker.is_finished());
            cancel.store(true, Ordering::Release);
            let start = Instant::now();
            assert!(worker.join().unwrap().is_err());
            assert!(start.elapsed() < Duration::from_secs(2));
            return;
        }
        if case == "reject" {
            assert!(root.list(&AtomicBool::new(false)).is_err());
            return;
        }
        let (music, rows) = jellyfin_songs(root);
        if matches!(
            case.as_str(),
            "buffered_edges" | "preview_edges" | "large_edges"
        ) {
            let duration = if case == "large_edges" { 281.0 } else { 12.0 };
            buffered_edges(&music, &rows[0], case == "preview_edges", duration);
            return;
        }
        if case == "service_queue" {
            service_queue(&music, &rows);
            return;
        }
        music.catalog_preview(&rows[0], None).unwrap()
    } else {
        NetworkTrack::new(&address, &user, &password).expect("fixture selection")
    };
    #[cfg(unix)]
    if case == "capture" {
        capture(track);
        return;
    }
    let mut session = Session::start(AudioOutput::Silent).unwrap();
    session
        .submit(Action::Add(vec!["local.wav".into()]))
        .unwrap();
    wait(&session, "local selection", |s| s.tracks.len() == 1);
    session.submit(Action::OpenNetwork(track)).unwrap();
    match case.as_str() {
        "journey" => {
            journey(
                &session,
                is_jellyfin(&address) || path.ends_with("long.wav"),
            );
            if is_jellyfin(&address) {
                let snapshot = session.snapshot();
                assert_eq!(snapshot.catalog_preview.as_ref().unwrap().title, "A/B");
            }
        }
        "failure" => {
            wait(&session, "failure", |s| {
                s.state == SessionState::Failed && !s.network
            });
        }
        "stall" | "shutdown" => {
            wait(&session, "opening", |s| s.network);
            std::thread::sleep(Duration::from_millis(350));
        }
        _ => panic!("invalid test case"),
    }
    let started = Instant::now();
    if case != "shutdown" {
        let revision = session.submit(Action::Stop).unwrap();
        let stopped = wait(&session, "stop", |s| {
            s.revision >= revision && s.state == SessionState::Stopped && !s.network
        });
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(stopped.catalog_preview.is_none());
        assert_eq!(stopped.saved.paths.len(), 1);
        assert_eq!(stopped.saved.paths[0], std::path::Path::new("local.wav"));
        session
            .submit(Action::Queue(resolibre_core::queue::QueueAction::Select(
                stopped.tracks[0].id,
            )))
            .unwrap();
        wait(&session, "local recovery", |s| {
            s.state == SessionState::Playing && !s.network
        });
    }
    session.request_shutdown();
    while !session.finish().unwrap() {
        assert!(started.elapsed() < Duration::from_secs(3));
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Import a real subtree, navigate its occurrences, and require explicit access after restart.
fn library(scheme: &str, port: u16, user: &str, password: &str) {
    use resolibre_core::queue::QueueAction;
    let share = if scheme.starts_with("smb") {
        "music"
    } else {
        ""
    };
    let folder = Directory::new(
        &format!("{scheme}://127.0.0.1:{port}/{share}"),
        user,
        password,
    )
    .unwrap();
    let cancel = AtomicBool::new(false);
    let list = folder.list(&cancel).expect("list root");
    assert!(list.entries.contains(&("Album".into(), true)));
    let album = folder.child("Album").unwrap();
    assert!(album.child("missing").unwrap().list(&cancel).is_err());
    assert!(album.child("Empty").unwrap().expand(&cancel).is_err());
    let batch = album.expand(&cancel).expect("expand");
    assert_eq!(batch.paths.len(), 2);
    let session = Session::start(AudioOutput::Silent).unwrap();
    session
        .submit(Action::ImportNetwork {
            batch,
            replace: false,
        })
        .unwrap();
    let view = wait(&session, "import", |s| s.tracks.len() == 2);
    assert_eq!(view.tracks[0].title, "First.wav");
    assert_eq!(view.tracks[1].title, "Second.flac");
    view.saved.validate().unwrap();
    for path in view.saved.paths.iter() {
        let text = path.to_str().unwrap();
        assert!(password.is_empty() || !text.contains(password));
        assert!(user.is_empty() || !text.contains(user));
    }
    session
        .submit(Action::Queue(QueueAction::Select(view.tracks[0].id)))
        .unwrap();
    wait(&session, "first", |s| {
        s.current == Some(0) && s.network && s.state == SessionState::Playing && s.can_next
    });
    session.submit(Action::SetPlaying(false)).unwrap();
    wait(&session, "pause before next", |s| {
        s.state == SessionState::Paused
    });
    session.submit(Action::Next).unwrap();
    wait(&session, "paused next", |s| {
        s.current == Some(1) && s.network && s.state == SessionState::Paused
    });
    session.submit(Action::SetPlaying(true)).unwrap();
    wait(&session, "second", |s| {
        s.current == Some(1) && s.network && s.state == SessionState::Playing
    });
    session
        .submit(Action::Queue(QueueAction::Remove(view.tracks[1].id)))
        .unwrap();
    wait(&session, "remove", |s| !s.network && s.tracks.len() == 1);
    session.request_shutdown();
    let restored = Session::start(AudioOutput::Silent).unwrap();
    restored.submit(Action::Restore(view.saved)).unwrap();
    let saved = wait(&restored, "restore", |s| s.tracks.len() == 2);
    assert_eq!(saved.analysis_pending, 0);
    assert!(saved.library_analysis.is_empty());
    assert!(
        saved
            .tracks
            .iter()
            .all(|track| track.duration_seconds.is_none())
    );
    restored
        .submit(Action::Queue(QueueAction::Select(saved.tracks[0].id)))
        .unwrap();
    let offline = wait(&restored, "offline", |s| {
        s.reconnect.is_some() && s.state == SessionState::Stopped && !s.network
    });
    assert!(offline.error.is_none());
    let stop = restored.submit(Action::Stop).unwrap();
    wait(&restored, "stop", |s| {
        s.revision >= stop && s.state == SessionState::Stopped
    });
    let revision = restored
        .submit(Action::ResumeNetwork {
            request: offline.reconnect.unwrap(),
            folder: album.clone(),
        })
        .unwrap();
    wait(&restored, "stale reconnect", |s| {
        s.revision >= revision && s.state == SessionState::Stopped && !s.network
    });
    restored.submit(Action::TogglePause).unwrap();
    let retry = wait(&restored, "play offline", |s| s.reconnect.is_some());
    restored.submit(Action::AdjustVolume(-1)).unwrap();
    restored
        .submit(Action::ResumeNetwork {
            request: retry.reconnect.unwrap(),
            folder: album.clone(),
        })
        .unwrap();
    wait(&restored, "resume without duplicates", |s| {
        s.network && s.state == SessionState::Playing && s.tracks.len() == 2
    });
    restored.submit(Action::Stop).unwrap();
    wait(&restored, "stop", |s| s.state == SessionState::Stopped);
    restored.submit(Action::Reconnect(album)).unwrap();
    wait(&restored, "reconnected durations", |s| {
        s.tracks
            .iter()
            .all(|track| track.duration_seconds.is_some_and(|value| value > 103))
    });
    restored.submit(Action::TogglePause).unwrap();
    wait(&restored, "reconnected", |s| {
        s.network && s.state == SessionState::Playing
    });
    let replacement = folder.file("long.wav").unwrap();
    restored
        .submit(Action::ImportNetwork {
            batch: replacement,
            replace: true,
        })
        .unwrap();
    let replaced = wait(&restored, "replace", |s| {
        s.tracks.len() == 1 && !s.network && s.state == SessionState::Stopped
    });
    assert_ne!(saved.tracks[0].id, replaced.tracks[0].id);
    restored.submit(Action::TogglePause).unwrap();
    wait(&restored, "replaced playback", |s| {
        s.network && s.state == SessionState::Playing
    });
    restored.request_shutdown();
}

/// A server accepting connections but never replying must not keep the browser alive.
fn cancel_stalled_folder(scheme: &str, port: u16) {
    let folder = Directory::new(&format!("{scheme}://127.0.0.1:{port}/music"), "", "").unwrap();
    let cancel = std::sync::Arc::new(AtomicBool::new(false));
    let observed = cancel.clone();
    let worker = std::thread::spawn(move || folder.expand(&observed));
    std::thread::sleep(Duration::from_millis(250));
    assert!(!worker.is_finished());
    let started = Instant::now();
    cancel.store(true, Ordering::Release);
    assert!(worker.join().unwrap().is_err());
    assert!(started.elapsed() < Duration::from_secs(2));
}

/// Index a tagged pulse train after a broken file, without playback or an explicit Analyze click.
fn index_import(folder: Directory) {
    use crate::session::{AnalysisStatus, LibraryAnalysisStatus};
    use resolibre_core::queue::QueueAction;

    let mut probe =
        crate::metadata::Job::start_network(folder.play("Pulse.flac").unwrap(), None).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(result) = probe.poll() {
            let details = result.expect("bounded header probe");
            assert_eq!(details.duration_seconds, Some(12));
            assert_eq!(details.title.as_deref(), Some("Loopback – Heartbeat"));
            assert!(details.search_text.contains("test album"));
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    let batch = folder.expand(&AtomicBool::new(false)).unwrap();
    let cache = tempfile::tempdir().unwrap();
    let session =
        Session::start_with_analysis_cache(AudioOutput::Silent, Some(cache.path().join("cache")))
            .unwrap();
    session
        .submit(Action::ImportNetwork {
            batch,
            replace: false,
        })
        .unwrap();
    let initial = wait(&session, "automatic analysis", |s| {
        s.tracks.len() == 2 && !s.library_analysis.is_empty()
    });
    let bad = initial.tracks[0].id;
    let good = initial.tracks[1].id;
    let done = wait(&session, "index", |s| {
        s.library_analysis.get(&good) == Some(&LibraryAnalysisStatus::Complete)
    });
    assert_eq!(
        done.library_analysis.get(&bad),
        Some(&LibraryAnalysisStatus::Failed)
    );
    assert_eq!(done.tracks[1].duration_seconds, Some(12));
    assert!(!done.network && done.state != SessionState::Playing);
    assert_eq!(done.tracks[1].title, "Loopback – Heartbeat");
    assert!(done.tracks[1].search_text.contains("test album"));
    session
        .submit(Action::InspectTrack {
            id: good,
            force: false,
        })
        .unwrap();
    let inspected = wait(&session, "inspect", |s| s.inspection.is_some());
    let AnalysisStatus::Complete(report) = &inspected.inspection.unwrap().status else {
        panic!("missing completed report");
    };
    assert!(report.tempo.bpm.is_some_and(|bpm| (bpm - 120.).abs() < 1.));
    session
        .submit(Action::Queue(QueueAction::Select(good)))
        .unwrap();
    wait(&session, "active analysis", |s| {
        s.network
            && s.state == SessionState::Playing
            && matches!(&s.analysis, AnalysisStatus::Complete(report) if report.tempo.bpm.is_some())
            && s.duration
                .is_some_and(|duration| (duration - 12.).abs() < 0.1)
    });
    session.submit(Action::AnalyzeAll).unwrap();
    wait(&session, "update while playing", |s| {
        s.network && s.analysis_pending > 0
    });
    session.submit(Action::CancelAllAnalysis).unwrap();
    wait(&session, "cancel while playing", |s| {
        s.analysis_pending == 0 && s.state == SessionState::Playing
    });
    drop(session);
    MEDIA_BYTES.store(0, Ordering::Relaxed);
    let restored =
        Session::start_with_analysis_cache(AudioOutput::Silent, Some(cache.path().join("cache")))
            .unwrap();
    restored.submit(Action::Restore(done.saved)).unwrap();
    let offline = wait(&restored, "offline index", |s| {
        s.tracks.len() == 2 && s.tracks[1].title == "Loopback – Heartbeat"
    });
    assert!(offline.tracks[1].search_text.contains("test album"));
    assert_eq!(offline.tracks[1].duration_seconds, Some(12));
    assert!(!offline.network && offline.reconnect.is_none());
    assert_eq!(MEDIA_BYTES.load(Ordering::Relaxed), 0);
    drop(restored);
    reimport_cached(&folder, cache.path().join("cache"));
}

/// The same profile reopens the source but transfers no media payload to the player.
/// Explicit Analyze must still download and remeasure the track.
fn reimport_cached(folder: &Directory, cache: std::path::PathBuf) {
    use crate::session::{AnalysisStatus, LibraryAnalysisStatus};
    let session = Session::start_with_analysis_cache(AudioOutput::Silent, Some(cache)).unwrap();
    MEDIA_BYTES.store(0, Ordering::Relaxed);
    session
        .submit(Action::ImportNetwork {
            batch: folder.file("Pulse.flac").unwrap(),
            replace: false,
        })
        .unwrap();
    let done = wait(&session, "cached reimport", |snapshot| {
        snapshot.tracks.len() == 1
            && snapshot.tracks[0].duration_seconds == Some(12)
            && snapshot.tracks[0].title == "Loopback – Heartbeat"
            && snapshot.library_analysis.get(&snapshot.tracks[0].id)
                == Some(&LibraryAnalysisStatus::Complete)
    });
    let count = MEDIA_BYTES.load(Ordering::Relaxed);
    eprintln!("stage cached media bytes {count}");
    assert_eq!(count, 0);
    let id = done.tracks[0].id;
    session
        .submit(Action::InspectTrack { id, force: false })
        .unwrap();
    wait(&session, "cached tempo", |snapshot| {
        matches!(snapshot.inspection.as_ref().map(|view| &view.status),
            Some(AnalysisStatus::Complete(report)) if report.tempo.bpm.is_some_and(|bpm| (bpm-120.).abs() < 1.))
    });
    assert_eq!(MEDIA_BYTES.load(Ordering::Relaxed), 0);
    session
        .submit(Action::InspectTrack { id, force: true })
        .unwrap();
    wait(&session, "manual recheck", |snapshot| {
        MEDIA_BYTES.load(Ordering::Relaxed) > 0
            && snapshot.library_analysis.get(&id) == Some(&LibraryAnalysisStatus::Complete)
    });
    session.request_shutdown();
}

/// A cancelled scan cannot publish tags or measurements after its occurrence has been removed.
fn cancel_stalled_index(scheme: &str, port: u16) {
    use resolibre_core::queue::QueueAction;
    let folder = Directory::new(&format!("{scheme}://127.0.0.1:{port}/music"), "", "").unwrap();
    let batch = folder.file("clip.wav").unwrap();
    let session = Session::start(AudioOutput::Silent).unwrap();
    session
        .submit(Action::ImportNetwork {
            batch,
            replace: false,
        })
        .unwrap();
    let busy = wait(&session, "indexing", |s| s.analysis_pending == 1);
    std::thread::sleep(Duration::from_millis(250));
    let start = Instant::now();
    session
        .submit(Action::Queue(QueueAction::Remove(busy.tracks[0].id)))
        .unwrap();
    wait(&session, "retire indexing", |s| {
        s.tracks.is_empty() && s.analysis_pending == 0 && s.library_analysis.is_empty()
    });
    drop(session);
    assert!(start.elapsed() < Duration::from_secs(2));
}

/// Count playable candidates only. A cancelled or oversized remote tree cannot yield a partial queue.
fn large_import(folder: Directory, overflow: bool) {
    use std::sync::atomic::AtomicUsize;
    let found = AtomicUsize::new(0);
    let cancel = AtomicBool::new(false);
    if overflow {
        let result = folder.expand_with_progress(&cancel, &found);
        assert!(matches!(result, Err(crate::session::TRACK_LIMIT)));
        return;
    }
    std::thread::scope(|scope| {
        let job = scope.spawn(|| folder.expand_with_progress(&cancel, &found));
        while !job.is_finished() && found.load(Ordering::Acquire) <= 1024 {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(found.load(Ordering::Acquire) > 1024);
        cancel.store(true, Ordering::Release);
        assert!(job.join().unwrap().is_err());
    });

    cancel.store(false, Ordering::Release);
    found.store(0, Ordering::Relaxed);
    let batch = folder
        .expand_with_progress(&cancel, &found)
        .expect("large listing");
    assert_eq!(found.load(Ordering::Acquire), 50_000);
    assert_eq!(batch.paths.len(), 50_000);
    assert!(batch.paths.windows(2).all(|pair| pair[0] < pair[1]));
    let session = Session::start(AudioOutput::Silent).unwrap();
    session
        .submit(Action::ImportNetwork {
            batch,
            replace: false,
        })
        .unwrap();
    let full = wait(&session, "large import", |s| s.tracks.len() == 50_000);
    assert_eq!(full.analysis_pending, 1);
    assert_eq!(full.library_analysis.len(), 1);
    assert!(full.library_analysis.contains_key(&full.tracks[0].id));
    assert!(full.current.is_none());
    session.submit(Action::CancelAllAnalysis).unwrap();
    wait(&session, "cancel analysis", |s| s.analysis_pending == 0);
    let extra = folder.file("one-more.flac").unwrap();
    session
        .submit(Action::ImportNetwork {
            batch: extra,
            replace: false,
        })
        .unwrap();
    let rejected = wait(&session, "full queue", |s| s.error.is_some());
    assert!(rejected.saved.paths == full.saved.paths);
    assert_eq!(rejected.error.as_deref(), Some(crate::session::TRACK_LIMIT));
    full.saved.validate().unwrap();
}

/// Play two independent remote recordings through a single handover, then lose the next file.
fn mix(folder: Directory, expect_tempo: bool) {
    use crate::session::{LibraryAnalysisStatus, MixStatus};
    use resolibre_core::queue::QueueAction;

    let cache = tempfile::tempdir().unwrap();
    let session =
        Session::start_with_analysis_cache(AudioOutput::Silent, Some(cache.path().join("cache")))
            .unwrap();
    let batch = folder
        .files(&[
            "First.flac".into(),
            "Second.flac".into(),
            "Missing.flac".into(),
        ])
        .unwrap();
    session
        .submit(Action::ImportNetwork {
            batch,
            replace: false,
        })
        .unwrap();
    let queued = wait(&session, "measure pair", |s| {
        s.tracks.len() == 3
            && s.tracks[..2].iter().all(|track| {
                s.library_analysis.get(&track.id) == Some(&LibraryAnalysisStatus::Complete)
            })
    });
    session
        .submit(Action::Queue(QueueAction::Select(queued.tracks[0].id)))
        .unwrap();
    wait(&session, "play first", |s| {
        s.network && s.state == SessionState::Playing
    });
    session.submit(Action::SetMix(true)).unwrap();
    let expected = if expect_tempo {
        MixStatus::Ready
    } else {
        MixStatus::ReadyCrossfade
    };
    let ready = wait(&session, "prepare remote transition", |s| {
        s.error.is_some() || s.mix_status == expected
    });
    assert!(
        ready.mix_enabled && ready.error.is_none(),
        "stage enable remote transition"
    );
    session
        .submit(Action::Seek {
            generation: ready.generation,
            seconds: ready.mix_region.unwrap().start - 0.4,
        })
        .unwrap();
    let overlap = wait(&session, "overlap", |s| s.audible_next.is_some());
    assert_eq!(overlap.audible_next.unwrap().index, 1);
    assert_eq!(overlap.next_rhythm.is_some(), expect_tempo);
    session.submit(Action::TogglePause).unwrap();
    wait(&session, "pause both", |s| s.state == SessionState::Paused);
    session.submit(Action::Next).unwrap();
    let focused = wait(&session, "focus incoming", |s| s.display_next);
    assert_eq!(focused.media_track_id(), Some(queued.tracks[1].id));
    let revision = session
        .submit(Action::MediaSeek {
            generation: ready.generation,
            id: 0,
            seconds: 5.0,
            relative: false,
        })
        .unwrap();
    let unchanged = wait(&session, "reject outgoing seek", |s| s.revision >= revision);
    assert!(unchanged.display_next && unchanged.current == Some(0));
    session.submit(Action::TogglePause).unwrap();
    let promoted = wait(&session, "adopt remote", |s| {
        s.current == Some(1) && s.state == SessionState::Playing
    });
    assert!(promoted.network && promoted.audible_next.is_none());
    assert_eq!(promoted.generation, ready.generation + 1);
    assert!(promoted.position.unwrap() > 1.0);
    let fallback = wait(&session, "missing next", |s| {
        s.mix_status == MixStatus::Unavailable
    });
    assert_eq!(fallback.current, Some(1));
    assert_eq!(fallback.state, SessionState::Playing);
    assert!(fallback.error.is_none());
    session.submit(Action::SetMix(false)).unwrap();
    wait(&session, "disable", |s| {
        !s.mix_enabled && s.mix_status == MixStatus::Off
    });
}

/// Cross both source boundaries without a persistent cache. Seeking the incoming
/// timeline must adopt its actual player, controls and source classification.
fn mixed_sources(folder: Directory) {
    use crate::session::{LibraryAnalysisStatus, MixStatus};
    use resolibre_core::queue::QueueAction;

    let session = Session::start(AudioOutput::Silent).unwrap();
    let commands = [
        Action::ImportNetwork {
            batch: folder.file("First.flac").unwrap(),
            replace: false,
        },
        Action::Add(vec!["local.flac".into()]),
        Action::ImportNetwork {
            batch: folder.file("Second.flac").unwrap(),
            replace: false,
        },
    ];
    for command in commands {
        let revision = session.submit(command).unwrap();
        wait(&session, "append source", |s| s.revision >= revision);
    }
    let queue = wait(&session, "mixed queue", |s| {
        s.tracks.len() == 3
            && [0, 2].iter().all(|index| {
                s.library_analysis.get(&s.tracks[*index].id)
                    == Some(&LibraryAnalysisStatus::Complete)
            })
    });
    session.submit(Action::SetMix(true)).unwrap();
    session
        .submit(Action::Queue(QueueAction::Select(queue.tracks[0].id)))
        .unwrap();
    for index in 0..2 {
        let ready = wait(&session, "prepare mixed pair", |s| {
            s.current == Some(index) && s.mix_status == MixStatus::Ready
        });
        assert_eq!(ready.network, index == 0);
        session
            .submit(Action::Seek {
                generation: ready.generation,
                seconds: ready.mix_region.unwrap().start - 0.3,
            })
            .unwrap();
        wait(&session, "mixed overlap", |s| s.audible_next.is_some());
        session.submit(Action::Next).unwrap();
        let focused = wait(&session, "mixed focus", |s| s.display_next);
        assert_eq!(
            focused.next_rhythm.unwrap().queue_id,
            queue.tracks[index + 1].id
        );
        session
            .submit(Action::MediaSeek {
                generation: ready.generation,
                id: queue.tracks[index + 1].id,
                seconds: 2.0,
                relative: false,
            })
            .unwrap();
        let adopted = wait(&session, "mixed seek", |s| {
            s.current == Some(index + 1) && s.position.is_some_and(|p| (1.9..2.6).contains(&p))
        });
        assert_eq!(adopted.network, index == 1);
        assert_eq!(adopted.generation, ready.generation + 1);
    }
}

/// A real remote transport seek must respect measured bounds, including after a live toggle.
fn network_edges(folder: Directory, verified: bool) {
    use crate::session::EdgeStatus;
    use resolibre_core::{playback_edges::EdgeAction, queue::QueueAction};

    let session = Session::start(AudioOutput::Silent).unwrap();
    let batch = folder.expand(&AtomicBool::new(false)).unwrap();
    session
        .submit(Action::ImportNetwork {
            batch,
            replace: false,
        })
        .unwrap();
    let initial = wait(&session, "import", |s| s.tracks.len() == 1);
    session
        .submit(Action::Edges(EdgeAction::ToggleTrim))
        .unwrap();
    session
        .submit(Action::Queue(QueueAction::Select(initial.tracks[0].id)))
        .unwrap();
    let expected_status = if verified {
        EdgeStatus::Ready
    } else {
        EdgeStatus::Unavailable
    };
    let view = wait(&session, "trim", |s| {
        s.network && s.state == SessionState::Playing && s.edge_status == expected_status
    });
    assert!(view.duration.is_some_and(|d| (d - 12.).abs() < 0.1));
    session.submit(Action::SetPlaying(false)).unwrap();
    wait(&session, "pause", |s| s.state == SessionState::Paused);
    let start = if verified { 2. } else { 0. };
    for (seconds, expected, disable) in [(6., 6., false), (0., start, false), (0., 0., true)] {
        if disable {
            session
                .submit(Action::Edges(EdgeAction::ToggleTrim))
                .unwrap();
            wait(&session, "trim off", |s| s.edge_status == EdgeStatus::Off);
        }
        let revision = session
            .submit(Action::MediaSeek {
                generation: view.generation,
                id: view.media_track_id().unwrap(),
                seconds,
                relative: false,
            })
            .unwrap();
        wait(&session, "seek", |s| {
            s.revision >= revision
                && s.state == SessionState::Paused
                && s.position.is_some_and(|p| (p - expected).abs() < 0.2)
        });
    }
}

/// A service reference cannot change transports or inject an endpoint on restore.
#[test]
fn jellyfin_addresses_are_scoped() {
    let name = "Song [0123456789abcdef0123456789abcdef].flac";
    for scheme in ["jellyfin", "jellyfin+http"] {
        let address = format!("{scheme}://nas");
        assert!(Directory::new(&address, "", "").is_err());
        let root = Directory::new(&address, "user", "password").unwrap();
        assert!(root.play("song.flac").is_err());
        assert!(root.play("song [../bad].flac").is_err());
        assert!(root.child("redirect").is_err());
        assert!(root.file(name).is_err());
        let music = root
            .child("Music [11111111111111111111111111111111]")
            .unwrap();
        let batch = music.file(name).unwrap();
        assert!(valid_reference(&batch.paths[0]));
        assert_eq!(crate::session::display_title(&batch.paths[0]), "Song");
        assert_eq!(entry_label("smb://nas/", name), name);
        let other = if scheme == "jellyfin" {
            "jellyfin+http"
        } else {
            "jellyfin"
        };
        let path = format!("{other}://nas/Music [11111111111111111111111111111111]/{name}");
        assert!(music.resolve(std::path::Path::new(&path)).is_err());
    }
}

/// Import two distinct service IDs with the same title and stream one on the same login.
fn jellyfin_songs(root: Directory) -> (Directory, Vec<catalog::Row>) {
    let cancel = AtomicBool::new(false);
    let views = root.music_views(&cancel).unwrap();
    assert_eq!(views.len(), 1);
    let music = &views[0];
    let mut tracks = Vec::new();
    music
        .catalog_page(&catalog::Query::Songs, 0, &cancel, |update| {
            if let catalog::Update::Page { rows, .. } = update {
                tracks = rows;
            }
        })
        .unwrap();
    assert_eq!(tracks.len(), 2);
    let names = tracks
        .iter()
        .map(|row| match &row.item {
            catalog::Item::Song(name) => name.clone(),
            _ => panic!("expected song"),
        })
        .collect::<Vec<_>>();
    let batch = music.files(&names).unwrap();
    assert_ne!(batch.paths[0], batch.paths[1]);
    assert!(batch.paths.iter().all(|path| valid_reference(path)));
    (music.clone(), tracks)
}

/// The API Play gesture must leave both tracks in Library and prepare independent decks.
fn service_queue(music: &Directory, rows: &[catalog::Row]) {
    use crate::session::{LibraryAnalysisStatus, MixStatus, RhythmStatus};
    let cache = tempfile::tempdir().unwrap();
    let profile = cache.path().join("cache");
    let session =
        Session::start_with_analysis_cache(AudioOutput::Silent, Some(profile.clone())).unwrap();
    session
        .submit(Action::Add(vec![
            std::env::current_dir().unwrap().join("local.wav"),
        ]))
        .unwrap();
    wait(&session, "existing local row", |s| s.tracks.len() == 1);
    // Import one song twice, then play the missing and existing songs.
    let catalog::Item::Song(name) = &rows[0].item else {
        panic!("expected song")
    };
    for _ in 0..2 {
        let revision = session
            .submit(Action::ImportNetwork {
                batch: music.files(&[name.clone(), name.clone()]).unwrap(),
                replace: false,
            })
            .unwrap();
        let added = wait(&session, "unique import", |s| s.revision >= revision);
        assert_eq!(added.tracks.len(), 2);
        assert_eq!(added.saved.paths[1], music.file(name).unwrap().paths[0]);
    }
    let play = |selected: usize| {
        let batch = music.play_song(&rows[selected], None).unwrap();
        assert!(batch.starts_playback());
        assert_eq!(batch.song_count(), 1);
        session
            .submit(Action::ImportNetwork {
                batch,
                replace: false,
            })
            .unwrap()
    };
    let revision = play(1);
    wait(&session, "service row selection", |s| {
        s.revision >= revision && s.current == Some(2) && s.network
    });
    let revision = play(0);
    let done = wait(&session, "service analysis", |s| {
        s.revision >= revision
            && s.current == Some(1)
            && s.tracks.len() == 3
            && s.tracks[1..].iter().all(|track| {
                s.library_analysis.get(&track.id) == Some(&LibraryAnalysisStatus::Complete)
            })
            && matches!(&s.rhythm, RhythmStatus::Ready(report) if report.bpm_at(10.0).is_some())
    });
    assert!(done.can_next);
    assert!(!done.tracks[0].network);
    for track in &done.tracks[1..] {
        assert!(track.network && track.lossless);
        assert!(done.library_bpm.contains_key(&track.id));
    }
    session.submit(Action::SetMix(true)).unwrap();
    let ready = wait(&session, "service mix", |s| {
        matches!(s.mix_status, MixStatus::Ready | MixStatus::ReadyCrossfade)
    });
    session
        .submit(Action::Seek {
            generation: ready.generation,
            seconds: ready.mix_region.unwrap().start - 0.4,
        })
        .unwrap();
    let playing = wait(&session, "service overlap", |s| s.audible_next.is_some());
    assert_eq!(playing.audible_next.unwrap().index, 2);
    assert!(playing.next_rhythm.is_some());
    session.submit(Action::Stop).unwrap();

    // Playlist files carry references alone. Reuse this exact session for both occurrences.
    let remote = done.saved.paths[1].clone();
    let local = std::env::current_dir().unwrap().join("local.wav");
    let selection = vec![remote.clone(), local, remote];
    let revision = session
        .submit(Action::Playlists(Some(selection.into())))
        .unwrap();
    let playlist = wait(&session, "temporary playlist", |s| s.revision >= revision);
    assert_ne!(playlist.tracks[0].id, playlist.tracks[2].id);
    session.submit(Action::SetMix(false)).unwrap();
    session.submit(Action::SetPlaying(true)).unwrap();
    wait(&session, "playlist network audio", |s| {
        s.current == Some(0) && s.network && s.state == SessionState::Playing
    });
    session.submit(Action::Next).unwrap();
    wait(&session, "playlist local audio", |s| {
        s.current == Some(1) && !s.network && s.state == SessionState::Playing
    });
    session.submit(Action::Next).unwrap();
    wait(&session, "playlist repeated audio", |s| {
        s.current == Some(2) && s.network && s.state == SessionState::Playing
    });
    let revision = session.submit(Action::Playlists(None)).unwrap();
    let library = wait(&session, "original Library", |s| s.revision >= revision);
    assert_eq!(library.saved.paths, done.saved.paths);

    // Replacement discards the old positions but still deduplicates incoming IDs.
    let batch = music.files(&[name.clone(), name.clone()]).unwrap();
    assert!(!batch.starts_playback());
    let revision = session
        .submit(Action::ImportNetwork {
            batch,
            replace: true,
        })
        .unwrap();
    let replaced = wait(&session, "replace from Jellyfin", |s| {
        s.revision >= revision
    });
    assert_eq!(replaced.saved.paths.as_ref(), &done.saved.paths[1..2]);
    assert_eq!(replaced.state, SessionState::Stopped);
    drop(session);

    // Reopen without credentials: even a playlist made from offline rows must not contact the server.
    let restored = Session::start_with_analysis_cache(AudioOutput::Silent, Some(profile)).unwrap();
    restored.submit(Action::Restore(library.saved)).unwrap();
    let offline = wait(&restored, "offline service labels", |s| {
        s.tracks.len() == 3 && s.tracks[1].duration_seconds.is_some()
    });
    assert!(offline.tracks[1].network && offline.tracks[1].lossless);
    let remote = offline.saved.paths[1].clone();
    restored
        .submit(Action::Playlists(Some(vec![remote.clone(), remote].into())))
        .unwrap();
    let list = wait(&restored, "offline service playlist", |s| {
        s.tracks.len() == 2
            && s.tracks
                .iter()
                .all(|track| track.duration_seconds.is_some())
    });
    assert_eq!(list.analysis_pending, 0);
    assert!(!list.network);
}

/// Check the actual port sent to the helper for explicit and default Jellyfin origins.
#[test]
fn jellyfin_reader_ports() {
    for (address, expected) in [
        ("jellyfin+http://nas:80/", 80),
        ("jellyfin+http://nas/", 80),
        ("jellyfin+http://nas:8096/", 8096),
        ("jellyfin://nas:8443/", 8443),
        ("jellyfin://nas/", 443),
        ("jellyfin://nas:8920/", 8920),
    ] {
        let request = NetworkTrack::request(address, "user", "fixture", "list").unwrap();
        let packet: serde_json::Value = serde_json::from_slice(&request.request).unwrap();
        assert_eq!(packet[2], expected);
    }
}

/// An unstamped Jellyfin response can safely supply edges from its own complete bytes.
fn buffered_edges(music: &Directory, song: &catalog::Row, preview: bool, duration: f64) {
    use crate::session::EdgeStatus;
    use resolibre_core::playback_edges::{EdgeAction, FadeMode, PlaybackEdges};

    let session = Session::start(AudioOutput::Silent).unwrap();
    let settings = PlaybackEdges {
        trim: true,
        fade: FadeMode::Both,
    };
    session
        .submit(Action::Edges(EdgeAction::Set(settings)))
        .unwrap();
    let open = if preview {
        Action::OpenNetwork(music.catalog_preview(song, None).unwrap())
    } else {
        Action::ImportNetwork {
            batch: music.play_song(song, None).unwrap(),
            replace: false,
        }
    };
    session.submit(open).unwrap();
    let view = wait(&session, "buffered edges", |snapshot| {
        snapshot.state == SessionState::Playing && snapshot.edge_status == EdgeStatus::Ready
    });
    assert_eq!(view.edges, settings);
    assert!((view.trim_start - 1.95).abs() < 0.1);
    assert!((view.trim_end.unwrap() - (duration - 1.95)).abs() < 0.1);
    session.submit(Action::SetPlaying(false)).unwrap();
    wait(&session, "pause", |s| s.state == SessionState::Paused);
    for (seconds, expected) in [(7., 7.), (0., 1.95)] {
        let revision = session
            .submit(Action::Seek {
                generation: view.generation,
                seconds,
            })
            .unwrap();
        wait(&session, "buffered seek", |s| {
            s.revision >= revision
                && s.state == SessionState::Paused
                && s.position
                    .is_some_and(|value| (value - expected).abs() < 0.25)
        });
    }
    if preview {
        session
            .submit(Action::Seek {
                generation: view.generation,
                seconds: 9.5,
            })
            .unwrap();
        session.submit(Action::SetPlaying(true)).unwrap();
        let stopped = wait(&session, "preview end", |s| {
            s.state == SessionState::Stopped
        });
        assert_eq!(stopped.edge_status, EdgeStatus::Off);
        assert_eq!(stopped.trim_start, 0.0);
        assert!(stopped.trim_end.is_none());
    }
}
