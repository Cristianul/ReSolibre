//! Start a private bus for each journey. Never attach a test watcher to the user's desktop.
use super::*;
use std::{collections::HashMap, thread};
use zbus::{
    blocking::{Connection, Proxy},
    zvariant::{ObjectPath, OwnedValue},
};
type Metadata = HashMap<String, OwnedValue>;

/// Starts the same test binary with isolated D-Bus names and a finite process deadline.
#[test]
fn isolated_desktop_bus() {
    for case in ["mpris", "tray", "collision", "unavailable"] {
        let mut command = std::process::Command::new("timeout");
        command.arg("25");
        if case == "unavailable" {
            command.env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/dev/null");
        } else {
            command.args(["dbus-run-session", "--"]);
        }
        let status = command
            .arg(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "media::tests::bus::private_client",
                "--nocapture",
            ])
            .env("RESOLIBRE_MEDIA_TEST", case)
            .status()
            .unwrap();
        assert!(status.success(), "{case} failed");
    }
}

/// Waits for confirmed asynchronous calls without assuming an executor schedule.
#[track_caller]
fn until(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ready() {
        assert!(Instant::now() < deadline, "media confirmation timed out");
        thread::sleep(Duration::from_millis(10));
    }
}

/// A real StatusNotifierWatcher peer for registration, activation and loss tests.
struct Watcher(Sender<String>);
#[zbus::interface(name = "org.kde.StatusNotifierWatcher")]
impl Watcher {
    /// Record the exported item for host-side activation.
    fn register_status_notifier_item(&self, service: &str) {
        self.0.try_send(service.into()).unwrap();
    }
    /// Simulate a host capable of showing the tray.
    #[zbus(property)]
    fn is_status_notifier_host_registered(&self) -> bool {
        true
    }
}

/// Verifies tray actions and automatic restoration when the watcher disappears.
fn tray() {
    let (send, names) = async_channel::bounded(1);
    let host = zbus::blocking::connection::Builder::session()
        .unwrap()
        .name("org.kde.StatusNotifierWatcher")
        .unwrap()
        .serve_at("/StatusNotifierWatcher", Watcher(send))
        .unwrap()
        .build()
        .unwrap();
    let (actions, events) = async_channel::bounded(4);
    let (frames, updates) = async_channel::bounded(1);
    let ready = Arc::new(AtomicBool::new(false));
    let flag = ready.clone();
    let task = thread::spawn(move || {
        async_io::block_on(linux::run(actions, updates, flag, "resolibre".into()))
    });
    until(|| ready.load(Ordering::Acquire));
    let name = names.try_recv().unwrap();
    let client = Connection::session().unwrap();
    let proxy = Proxy::new(
        &client,
        name.as_str(),
        "/StatusNotifierItem",
        "org.kde.StatusNotifierItem",
    )
    .unwrap();
    proxy.call::<_, _, ()>("Activate", &(0i32, 0i32)).unwrap();
    assert_eq!(events.recv_blocking().unwrap(), Action::ToggleWindow);
    host.release_name("org.kde.StatusNotifierWatcher").unwrap();
    until(|| !ready.load(Ordering::Acquire));
    frames.close();
    task.join().unwrap();
}

/// Exercises actual serialized arguments, capability properties, backpressure and art revocation.
fn mpris() {
    let (actions, events) = async_channel::bounded(2);
    let (frames, updates) = async_channel::bounded(1);
    let ready = Arc::new(AtomicBool::new(false));
    let flag = ready.clone();
    let task = thread::spawn(move || {
        async_io::block_on(linux::run(actions, updates, flag, "resolibre".into()))
    });
    let client = Connection::session().unwrap();
    let name = format!(
        "org.mpris.MediaPlayer2.ReSolibre.instance{}",
        std::process::id()
    );
    // A cached proxy created before the service owns its name can retain ServiceUnknown.
    // Probe the daemon first, then exercise a normal caching client including privacy updates.
    let daemon = zbus::blocking::fdo::DBusProxy::new(&client).unwrap();
    until(|| {
        daemon
            .name_has_owner(name.as_str().try_into().unwrap())
            .unwrap()
    });
    let player = Proxy::new(
        &client,
        name.as_str(),
        "/org/mpris/MediaPlayer2",
        "org.mpris.MediaPlayer2.Player",
    )
    .unwrap();
    let snapshot = sample();
    let frame = Frame::capture(&snapshot, true);
    let track = frame.track.unwrap();
    frames.send_blocking(frame).unwrap();
    until(|| player.get_property::<bool>("CanSeek").unwrap_or(false));
    assert!(!ready.load(Ordering::Acquire));
    let root = Proxy::new(
        &client,
        name.as_str(),
        "/org/mpris/MediaPlayer2",
        "org.mpris.MediaPlayer2",
    )
    .unwrap();
    assert_eq!(
        root.get_property::<String>("DesktopEntry").unwrap(),
        "resolibre"
    );
    assert!(root.call::<_, _, ()>("Quit", &()).is_err());
    root.call::<_, _, ()>("Raise", &()).unwrap();
    assert_eq!(events.try_recv().unwrap(), Action::Show);
    let fields = player.get_property::<Metadata>("Metadata").unwrap();
    assert_eq!(<&str>::try_from(&fields["xesam:title"]).unwrap(), "音楽");
    assert_eq!(<&str>::try_from(&fields["xesam:album"]).unwrap(), "Album");
    assert!(!fields.contains_key("xesam:url"));
    let uri = <&str>::try_from(&fields["mpris:artUrl"]).unwrap();
    let path = url::Url::parse(uri).unwrap().to_file_path().unwrap();
    assert!(std::fs::read(&path).unwrap().starts_with(b"\x89PNG"));
    for (name, expected) in [
        ("Pause", Action::Pause),
        ("Play", Action::Play),
        ("PlayPause", Action::Toggle),
        ("Previous", Action::Previous),
        ("Next", Action::Next),
        ("Stop", Action::Stop),
    ] {
        player.call::<_, _, ()>(name, &()).unwrap();
        assert_eq!(events.try_recv().unwrap(), expected);
    }
    let id = ObjectPath::try_from(fields["mpris:trackid"].try_clone().unwrap()).unwrap();
    for (key, value) in [
        (ObjectPath::try_from("/stale").unwrap(), 0),
        (id.clone(), -1),
        (id.clone(), i64::MAX),
    ] {
        player
            .call::<_, _, ()>("SetPosition", &(key, value))
            .unwrap();
        assert!(events.is_empty());
    }
    player
        .call::<_, _, ()>("SetPosition", &(id, 6_000_000i64))
        .unwrap();
    assert_eq!(
        events.try_recv().unwrap(),
        Action::Seek(track, 6_000_000, false)
    );
    player.call::<_, _, ()>("Seek", &(-12i64,)).unwrap();
    assert_eq!(events.try_recv().unwrap(), Action::Seek(track, -12, true));
    assert!(
        player
            .call::<_, _, ()>("OpenUri", &("file:///private",))
            .is_err()
    );
    assert!(player.set_property("Volume", f64::NAN).is_err());
    assert!(player.set_property("LoopStatus", "invalid").is_err());
    assert!(player.set_property("Rate", 0.5).is_err());
    assert!(events.is_empty());
    player.set_property("Volume", 2.0f64).unwrap();
    player.set_property("LoopStatus", "Track").unwrap();
    assert!(player.call::<_, _, ()>("Next", &()).is_err());
    assert_eq!(events.try_recv().unwrap(), Action::Volume(1.0));
    assert_eq!(events.try_recv().unwrap(), Action::Repeat(RepeatMode::One));
    player.set_property("Shuffle", true).unwrap();
    assert_eq!(events.try_recv().unwrap(), Action::Shuffle(true));
    frames
        .send_blocking(Frame::capture(&snapshot, false))
        .unwrap();
    until(|| {
        player
            .get_property::<Metadata>("Metadata")
            .is_ok_and(|fields| fields.len() == 2)
    });
    assert!(!path.exists());
    frames.close();
    task.join().unwrap();
    assert!(player.call::<_, _, ()>("Play", &()).is_err());
}

/// Executed by the isolated launcher only, with the regular desktop and profile untouched.
#[test]
#[ignore = "launched by isolated_desktop_bus"]
fn private_client() {
    match std::env::var("RESOLIBRE_MEDIA_TEST").as_deref() {
        Ok("mpris") => mpris(),
        Ok("tray") => tray(),
        Ok("unavailable") => {
            let (send, _events) = async_channel::bounded(1);
            let (frames, updates) = async_channel::bounded(1);
            let ready = Arc::new(AtomicBool::new(false));
            frames.try_send(Frame::capture(&sample(), true)).unwrap();
            frames.close();
            async_io::block_on(linux::run(send, updates, ready.clone(), "resolibre".into()));
            assert!(!ready.load(Ordering::Acquire));
        }
        Ok("collision") => {
            // A second server cannot replace a live instance.
            let (send, _events) = async_channel::bounded(1);
            let owner = async_io::block_on(linux::mpris::connect(send.clone(), "resolibre".into()))
                .unwrap();
            assert!(async_io::block_on(linux::mpris::connect(send, "resolibre".into())).is_err());
            drop(owner);
        }
        _ => panic!("Use isolated_desktop_bus"),
    }
}

/// Runs under the isolated KWin harness with real windows, silent libmpv and a private tray host.
#[test]
#[ignore = "requires isolated KWin and private session bus via check_window_snap.py"]
fn native_media_journey() {
    use crate::{analysis_window, playlist_window, presentation, themes};
    use std::{cell::RefCell, rc::Rc};
    assert_eq!(std::env::var("RESOUL_SNAP_CHILD").as_deref(), Ok("1"));
    let instance = crate::instance::claim().unwrap().unwrap();
    if std::env::var_os("RESOUL_PREVIEW_WAYLAND").is_none() {
        crate::window_snap::select_x11().unwrap();
    }
    let (send, names) = async_channel::bounded(2);
    let host = zbus::blocking::connection::Builder::session()
        .unwrap()
        .name("org.kde.StatusNotifierWatcher")
        .unwrap()
        .serve_at("/StatusNotifierWatcher", Watcher(send))
        .unwrap()
        .build()
        .unwrap();
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("private-source.flac");
    let status = std::process::Command::new("ffmpeg")
        .args([
            "-nostdin",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=30",
            "-metadata",
            "title=Journey",
            "-metadata",
            "artist=Artist",
        ])
        .arg(&path)
        .status()
        .unwrap();
    assert!(status.success());
    let original = std::fs::read(&path).unwrap();
    let session =
        resolibre_audio::session::Session::start(resolibre_audio::AudioOutput::Silent).unwrap();
    let controller = Rc::new(RefCell::new(presentation::Controller::new(session)));
    let main = PlayerWindow::new().unwrap();
    presentation::connect(&main, &controller);
    let windows = crate::window_group::SharedGroup::default();
    let library =
        playlist_window::connect(&main, controller.borrow().import_inbox(), windows.clone());
    let themes = themes::connect(&main, windows.clone());
    let analysis = analysis_window::connect(&main, &controller, windows);
    connect_visibility(&main, library.clone(), themes, analysis);
    main.show().unwrap();
    library.borrow_mut().show(&main, &library).unwrap();
    let mut bridge = Bridge::start(&main);
    controller
        .borrow_mut()
        .submit(&main, Command::Open(vec![path.clone()]));
    let client = Connection::session().unwrap();
    let name = format!(
        "org.mpris.MediaPlayer2.ReSolibre.instance{}",
        std::process::id()
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    let timer = slint::Timer::default();
    let weak = main.as_weak();
    let mut step = 0;
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(50),
        move || {
            assert!(Instant::now() < deadline, "native media stage {step}");
            let main = weak.upgrade().unwrap();
            controller.borrow_mut().refresh(&main);
            instance.restore_if_requested(&main);
            bridge.refresh(&main, &controller);
            let state = controller.borrow().snapshot();
            let close = || {
                main.window()
                    .dispatch_event(slint::platform::WindowEvent::CloseRequested)
            };
            match step {
                0 if main.get_tray_ready()
                    && state.tags.title == "Journey"
                    && state.state == SessionState::Playing =>
                {
                    close()
                }
                1 if !main.window().is_visible() => {
                    assert!(!main.get_playlist_visible() && state.state == SessionState::Playing);
                    let player = Proxy::new(
                        &client,
                        name.as_str(),
                        "/org/mpris/MediaPlayer2",
                        "org.mpris.MediaPlayer2.Player",
                    )
                    .unwrap();
                    let fields = player.get_property::<Metadata>("Metadata").unwrap();
                    if !fields
                        .get("xesam:title")
                        .is_some_and(|v| <&str>::try_from(v) == Ok("Journey"))
                    {
                        return;
                    }
                    player.call::<_, _, ()>("Pause", &()).unwrap();
                }
                2 if state.state == SessionState::Paused => {
                    let item = names.try_recv().unwrap();
                    let tray = Proxy::new(
                        &client,
                        item.as_str(),
                        "/StatusNotifierItem",
                        "org.kde.StatusNotifierItem",
                    )
                    .unwrap();
                    tray.call::<_, _, ()>("Activate", &(0i32, 0i32)).unwrap();
                }
                3 if main.window().is_visible() && main.get_playlist_visible() => close(),
                4 if main.get_in_tray() => {
                    assert!(crate::instance::claim().unwrap().is_none());
                }
                5 if main.window().is_visible() && main.get_playlist_visible() => {
                    assert!(!main.get_in_tray() && names.is_empty());
                    assert_eq!(state.state, SessionState::Paused);
                    close();
                }
                6 if main.get_in_tray() => {
                    host.release_name("org.kde.StatusNotifierWatcher").unwrap();
                }
                7 if !main.get_tray_ready() && main.window().is_visible() => {
                    assert!(main.get_playlist_visible());
                    assert_eq!(state.state, SessionState::Paused);
                    library.borrow_mut().close();
                    controller.borrow_mut().close();
                }
                _ => return,
            }
            step += 1;
        },
    );
    slint::run_event_loop_until_quit().unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), original);
}
