//! Unit tests and the private server harness entry point. Never run against user servers.
use super::*;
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

/// A private socket fixture supplies short, truncated and malformed replies without a server.
#[test]
#[cfg(unix)]
fn bounded_reads_and_eof() {
    let (socket, mut peer) = UnixStream::pair().unwrap();
    let child = Command::new("/usr/bin/true").spawn().unwrap();
    let source = Source {
        socket,
        child,
        opened: true.into(),
        failed: false.into(),
        cancelled: false.into(),
        size: 5.into(),
        offset: 0.into(),
    };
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
                && (stage == "stop" || view.state != SessionState::Failed),
            "stage {stage} state {:?} position {:?} error {:?}",
            view.state,
            view.position,
            view.error
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Verify forward and backward seeks, pause and stale generation handling.
fn journey(session: &Session) {
    let view = wait(session, "play", |s| {
        s.network
            && s.state == SessionState::Playing
            && s.seekable
            && s.position.is_some_and(|p| p > 0.1)
    });
    assert_eq!(view.saved.paths.len(), 1);
    assert!(view.current.is_none());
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
    if case == "cancel_list" {
        cancel_stalled_folder(&scheme, port);
        return;
    }
    if case == "library" {
        library(&scheme, port, &user, &password);
        return;
    }
    let address = format!("{scheme}://127.0.0.1:{port}/{path}");
    let track = NetworkTrack::new(&address, &user, &password).expect("fixture selection");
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
        "journey" => journey(&session),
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
    restored
        .submit(Action::Queue(QueueAction::Select(saved.tracks[0].id)))
        .unwrap();
    wait(&restored, "offline", |s| {
        s.state == SessionState::Failed && !s.network
    });
    let stop = restored.submit(Action::Stop).unwrap();
    wait(&restored, "stop", |s| {
        s.revision >= stop && s.state == SessionState::Stopped
    });
    restored.submit(Action::Reconnect(album)).unwrap();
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
