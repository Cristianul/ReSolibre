//! Restart journeys through production bindings, the native worker and private storage.

use super::*;
use resolibre_audio::AudioOutput;
use resolibre_core::equalizer::{EqAction, Equalizer};
use slint::Model;
use std::path::PathBuf;

/// Polls the production close/startup path with a deadline instead of assuming I/O completion.
fn wait(
    window: &PlayerWindow,
    controller: &Rc<RefCell<Controller>>,
    ready: impl Fn(&Controller) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        controller.borrow_mut().refresh(window);
        if ready(&controller.borrow()) {
            return;
        }
        assert!(Instant::now() < deadline, "session persistence deadline");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Constructs a fresh controller and real callbacks without touching the user's profile.
fn open(directory: PathBuf) -> (PlayerWindow, Rc<RefCell<Controller>>) {
    let window = PlayerWindow::new().unwrap();
    let session = Session::start(AudioOutput::Silent).unwrap();
    let controller = Rc::new(RefCell::new(Controller::new(session)));
    controller.borrow_mut().start_session_storage(directory);
    connect(&window, &controller);
    (window, controller)
}

/// Closes immediately after a control; accepted intent must settle and persist before exit.
fn close(window: &PlayerWindow, controller: &Rc<RefCell<Controller>>) {
    controller.borrow_mut().close();
    wait(window, controller, |c| {
        c.session.snapshot().finished && !c.storage.as_ref().unwrap().busy()
    });
}

/// Queue edits, duplicates, last-second settings and an empty queue survive real controller restarts.
#[test]
fn controls_and_close_restore_the_latest_session() {
    i_slint_backend_testing::init_no_event_loop();
    let directory =
        std::env::temp_dir().join(format!("resolibre-restore-ui-{}", std::process::id()));
    std::fs::create_dir(&directory).unwrap();
    let (window, controller) = open(directory.clone());
    // Startup cannot allow a later disk result to replace a newly accepted action.
    window.invoke_change_volume(13.0);
    assert_eq!(controller.borrow().expected_revision, 0);
    wait(&window, &controller, |c| {
        !c.restoring() && c.session.snapshot().revision >= c.expected_revision
    });
    let paths: Vec<PathBuf> = [
        "/unavailable/one.mp3",
        "/unavailable/two.flac",
        "/unavailable/one.mp3",
    ]
    .into_iter()
    .map(|path| std::env::temp_dir().join(path.trim_start_matches('/')))
    .collect();
    controller
        .borrow_mut()
        .submit(&window, Command::Add(paths.clone()));
    wait(&window, &controller, |c| {
        c.session.snapshot().tracks.len() == 3
    });
    let id = window.get_tracks().row_data(2).unwrap().id;
    window.invoke_move_track(id, false);
    window.invoke_toggle_shuffle();
    window.invoke_cycle_repeat();
    let eq = Equalizer::new(true, [4.0; 10], -1.0).unwrap();
    controller
        .borrow_mut()
        .submit(&window, Command::Equalizer(EqAction::Load(eq)));
    window.invoke_toggle_trim();
    window.invoke_cycle_fade();
    window.invoke_cycle_fade();
    window.invoke_cycle_fade();
    window.invoke_glide_volume(37.0);
    let themes = crate::themes::connect(&window, Default::default());
    window.set_close_to_tray(false);
    window.set_share_media(false);
    window.invoke_select_theme(true);
    window.invoke_toggle_equalizer();
    let library = crate::playlist_window::connect(&window, Default::default(), Default::default());
    window.invoke_toggle_playlist();
    window.invoke_toggle_playlist();
    assert!(!window.get_playlist_requested());
    library.borrow_mut().close();
    themes.borrow_mut().close();
    close(&window, &controller);
    drop(library);
    drop(themes);
    drop(controller);
    drop(window);
    let (window, controller) = open(directory.clone());
    window.set_initializing(true);
    wait(&window, &controller, |c| {
        !c.restoring() && c.session.snapshot().revision >= c.expected_revision
    });
    let snapshot = controller.borrow().session.snapshot();
    assert_eq!(
        snapshot.saved.paths.as_ref(),
        &[paths[0].clone(), paths[2].clone(), paths[1].clone()]
    );
    assert_eq!(window.get_volume(), 37.0);
    assert!(!window.get_close_to_tray());
    assert!(!window.get_share_media());
    assert!(window.get_spectrum());
    assert!(!window.get_eq_expanded());
    assert_eq!(window.get_eq_reveal(), 0.0);
    assert!(!controller.borrow().startup_pending());
    assert!(!window.get_playlist_requested());
    assert!(window.get_trim_enabled());
    assert_eq!(window.get_fade_mode(), 3);
    assert!(window.get_shuffle());
    assert_eq!(window.get_repeat_mode(), crate::RepeatState::All);
    assert_eq!(snapshot.equalizer, eq);
    assert_eq!(snapshot.generation, 0);
    assert!(!window.get_playing());
    assert!(snapshot.error.is_none());
    for track in snapshot.tracks.iter() {
        window.invoke_remove_track(track.id.to_string().into());
    }
    window.invoke_change_volume(0.0);
    close(&window, &controller);
    drop(controller);
    drop(window);
    let (window, controller) = open(directory.clone());
    wait(&window, &controller, |c| {
        !c.restoring() && c.session.snapshot().revision >= c.expected_revision
    });
    assert_eq!(window.get_tracks().row_count(), 0);
    assert_eq!(window.get_volume(), 0.0);
    assert!(window.get_spectrum());
    assert!(!window.get_eq_expanded());
    assert!(!window.get_playlist_requested());
    assert_eq!(controller.borrow().session.snapshot().equalizer, eq);
    close(&window, &controller);
    drop(controller);
    drop(window);
    // Closing before the first load completes must preserve the existing settings.
    let original = std::fs::read(directory.join("session-v1.bin")).unwrap();
    let (window, controller) = open(directory.clone());
    close(&window, &controller);
    drop(controller);
    drop(window);
    assert_eq!(
        std::fs::read(directory.join("session-v1.bin")).unwrap(),
        original
    );
    std::fs::remove_dir_all(directory).unwrap();
}

/// Cancel is harmless; confirmed reset drains pending writes and a new session starts with defaults.
#[test]
fn confirmed_reset_clears_profile_after_owned_workers_stop() {
    i_slint_backend_testing::init_no_event_loop();
    let directory = std::env::temp_dir().join(format!("resolibre-reset-ui-{}", std::process::id()));
    std::fs::create_dir(&directory).unwrap();
    let (window, controller) = open(directory.clone());
    window.show().unwrap();
    wait(&window, &controller, |c| !c.restoring());
    controller.borrow_mut().submit(
        &window,
        Command::Add(vec![std::env::temp_dir().join("unavailable/music.flac")]),
    );
    wait(&window, &controller, |c| {
        c.session.snapshot().tracks.len() == 1
    });
    crate::ui_tests::click(&window, "Application menu");
    crate::ui_tests::click(&window, "Reset application data");
    assert!(window.get_reset_confirm());
    crate::ui_tests::click(&window, "Cancel reset");
    assert!(!window.get_reset_confirm());
    assert!(controller.borrow().close_started.is_none());
    assert_eq!(controller.borrow().session.snapshot().tracks.len(), 1);
    std::fs::create_dir(directory.join("analysis")).unwrap();
    std::fs::write(directory.join("analysis/analysis.sqlite3"), b"cache").unwrap();
    crate::ui_tests::click(&window, "Application menu");
    crate::ui_tests::click(&window, "Reset application data");
    crate::ui_tests::click(&window, "Reset and close ReSolibre");
    wait(&window, &controller, |c| {
        matches!(c.reset, reset::ResetState::Done)
    });
    assert!(controller.borrow().session.snapshot().finished);
    assert!(!directory.join("session-v1.bin").exists());
    assert!(!directory.join("analysis/analysis.sqlite3").exists());
    // Late UI refresh must never resurrect pre-reset autosaved state.
    controller.borrow_mut().refresh(&window);
    assert!(!directory.join("session-v1.bin").exists());
    drop(controller);
    window.hide().unwrap();
    drop(window);
    let (window, controller) = open(directory.clone());
    wait(&window, &controller, |c| !c.restoring());
    assert!(controller.borrow().session.snapshot().tracks.is_empty());
    assert!(!window.get_spectrum());
    close(&window, &controller);
    drop(controller);
    drop(window);
    std::fs::remove_dir_all(directory).unwrap();
}

/// A reset lease denial must reveal its error while keeping destructive/user controls blocked.
#[test]
fn startup_reports_profile_denial_instead_of_waiting_forever() {
    i_slint_backend_testing::init_no_event_loop();
    let directory =
        std::env::temp_dir().join(format!("resolibre-startup-denied-{}", std::process::id()));
    std::fs::create_dir(&directory).unwrap();
    let lease = crate::profile_storage::share_profile(&directory).unwrap();
    lease.make_exclusive().unwrap();
    let (window, controller) = open(directory.clone());
    wait(&window, &controller, |c| !c.startup_pending());
    assert!(controller.borrow().restoring());
    assert!(window.get_settings_loading());
    assert!(
        window
            .get_error_message()
            .contains("Profile reset in progress")
    );
    close(&window, &controller);
    drop(controller);
    drop(lease);
    std::fs::remove_dir_all(directory).unwrap();
}

/// Cancelling preserves the cache. Confirming drains writes and keeps the queue across restart.
#[test]
fn cache_menu_preserves_imported_music_and_settings() {
    i_slint_backend_testing::init_no_event_loop();
    let profile = tempfile::tempdir().unwrap();
    let directory = profile.path().to_owned();
    let (window, controller) = open(directory.clone());
    window.show().unwrap();
    wait(&window, &controller, |c| !c.restoring());
    window.set_spectrum(true);
    let path = directory.join("unavailable.flac");
    controller
        .borrow_mut()
        .submit(&window, Command::Add(vec![path.clone()]));
    wait(&window, &controller, |c| {
        c.session.snapshot().tracks.len() == 1
    });
    let database = directory.join("analysis/analysis.sqlite3");
    std::fs::create_dir(directory.join("analysis")).unwrap();
    std::fs::write(&database, b"test cache").unwrap();

    crate::ui_tests::click(&window, "Application menu");
    crate::ui_tests::click(&window, "Reset cache");
    assert!(window.get_reset_confirm() && window.get_cache_only());
    crate::ui_tests::click(&window, "Cancel reset");
    assert!(!window.get_reset_confirm());
    assert!(controller.borrow().close_started.is_none());
    assert!(database.exists());

    crate::ui_tests::click(&window, "Application menu");
    crate::ui_tests::click(&window, "Reset cache");
    crate::ui_tests::click(&window, "Clear cache and close ReSolibre");
    wait(&window, &controller, |c| {
        matches!(c.reset, reset::ResetState::Done)
    });
    assert!(!database.exists());
    assert!(directory.join("session-v1.bin").exists());
    drop(controller);
    window.hide().unwrap();
    drop(window);

    let (window, controller) = open(directory);
    wait(&window, &controller, |c| {
        !c.restoring() && !c.session.snapshot().tracks.is_empty()
    });
    assert!(window.get_spectrum());
    assert_eq!(
        &*controller.borrow().session.snapshot().saved.paths,
        &[path]
    );
    close(&window, &controller);
}

/// Drive real playlist actions, preserve repeats across sources and restart into Library.
#[test]
fn mixed_playlists_are_ordered_and_leave_library_intact() {
    use crate::PlaylistAction::*;
    i_slint_backend_testing::init_no_event_loop();
    let profile = tempfile::tempdir().unwrap();
    let directory = profile.path().to_path_buf();
    let (window, controller) = open(directory.clone());
    let settle = || {
        wait(&window, &controller, |c| {
            !c.restoring() && !c.playlists.busy() && c.snapshot().revision >= c.expected_revision
        })
    };
    settle();
    let paths = vec![
        directory.join("mélodie.flac"),
        PathBuf::from("smb://nas/share/song.mp3"),
        // The picker records the effective port. Portless session rows belong to legacy servers.
        PathBuf::from(
            "jellyfin://nas:443/Music [11111111111111111111111111111111]/Track [22222222222222222222222222222222].wav",
        ),
    ];
    controller
        .borrow_mut()
        .submit(&window, Command::Add(paths.clone()));
    settle();
    let tracks = window.get_tracks();
    let request = |action, name: &str, indexes: &[usize]| {
        let ids = indexes
            .iter()
            .map(|&i| tracks.row_data(i).unwrap().id)
            .collect::<Vec<_>>();
        window.invoke_playlist_request(action, name.into(), ModelRc::new(VecModel::from(ids)));
        settle();
    };
    request(Refresh, "", &[]);
    let custom = tempfile::tempdir().unwrap();
    request(Folder, custom.path().to_str().unwrap(), &[]);
    request(Create, "Custom", &[0]);
    assert!(custom.path().join("Custom.m3u8").exists());
    request(Folder, "", &[]);
    assert_eq!(window.get_playlists().row_count(), 0);
    request(Create, "A", &[2, 0]);
    request(Append, "A", &[1]);
    request(Create, "B", &[1]);
    request(Refresh, "", &[0, 1]);
    let lists = window.get_playlists();
    assert_eq!(
        lists.row_data(0).unwrap().membership,
        crate::PlaylistMembership::Complete
    );
    assert_eq!(
        lists.row_data(1).unwrap().membership,
        crate::PlaylistMembership::Partial
    );
    request(Append, "B", &[0, 1]);
    request(Refresh, "", &[0]);
    request(Remove, "B", &[1]);
    assert!(window.get_playlists_status().contains("Selection changed"));
    request(Remove, "B", &[0]);
    request(Refresh, "", &[0]);
    assert_eq!(
        window.get_playlists().row_data(1).unwrap().membership,
        crate::PlaylistMembership::Absent
    );
    request(Refresh, "", &[]);
    assert_eq!(
        window.get_playlists().row_count(),
        2,
        "{}",
        window.get_playlists_status()
    );
    request(Toggle, "B", &[]);
    request(Toggle, "A", &[]);
    request(Apply, "", &[]);
    let active = controller.borrow().snapshot();
    assert_eq!(
        active.saved.paths.as_ref(),
        &[
            paths[1].clone(),
            paths[0].clone(),
            paths[2].clone(),
            paths[1].clone()
        ]
    );
    assert_ne!(active.tracks[0].id, active.tracks[3].id);
    request(Toggle, "A", &[]);
    request(Toggle, "B", &[]);
    request(Apply, "", &[]);
    assert_eq!(controller.borrow().snapshot().saved.paths.as_ref(), paths);
    assert_eq!(controller.borrow().snapshot().saved.current, None);
    request(Toggle, "B", &[]);
    request(Apply, "", &[]);
    assert_eq!(controller.borrow().snapshot().tracks.len(), 1);
    close(&window, &controller);
    drop(controller);
    drop(window);
    let (window, controller) = open(directory.clone());
    wait(&window, &controller, |c| {
        !c.restoring() && c.snapshot().revision >= c.expected_revision
    });
    assert_eq!(controller.borrow().snapshot().saved.paths.as_ref(), paths);
    close(&window, &controller);
    drop(controller);
    drop(window);
}

/// Locking leaves playback available. Deleting each active list restores only surviving sources.
#[test]
fn playlist_management_preserves_music_and_library() {
    use crate::PlaylistAction::*;
    i_slint_backend_testing::init_no_event_loop();
    let profile = tempfile::tempdir().unwrap();
    let directory = profile.path().to_path_buf();
    let first = directory.join("first.mp3");
    let second = directory.join("second.mp3");
    std::fs::write(&first, b"unchanged").unwrap();
    let (window, controller) = open(directory.clone());
    let settle = || {
        wait(&window, &controller, |c| {
            !c.restoring() && !c.playlists.busy() && c.snapshot().revision >= c.expected_revision
        })
    };
    settle();
    let library = vec![first.clone(), second.clone()];
    controller
        .borrow_mut()
        .submit(&window, Command::Add(library.clone()));
    settle();
    let tracks = window.get_tracks();
    let request = |action, name: &str, index: Option<usize>| {
        let ids = index
            .into_iter()
            .map(|i| tracks.row_data(i).unwrap().id)
            .collect::<Vec<_>>();
        window.invoke_playlist_request(action, name.into(), ModelRc::new(VecModel::from(ids)));
        settle();
    };
    request(Refresh, "", None);
    request(Create, "First", Some(0));
    request(Create, "Second", Some(1));
    request(Toggle, "Second", None);
    request(Lock, "First", None);
    assert!(window.get_playlists().row_data(0).unwrap().locked);
    assert_eq!(window.get_playlists().row_data(1).unwrap().position, 1);
    request(Delete, "First", None);
    assert!(window.get_playlists_status().contains("locked"));
    request(Append, "First", Some(1));
    assert!(window.get_playlists_status().contains("locked"));
    request(Toggle, "First", None);
    request(Apply, "", None);
    assert_eq!(
        controller.borrow().snapshot().saved.paths.as_ref(),
        &[second.clone(), first.clone()]
    );
    request(Unlock, "First", None);
    request(Delete, "First", None);
    assert_eq!(
        controller.borrow().snapshot().saved.paths.as_ref(),
        &[second]
    );
    assert_eq!(window.get_playlists_label(), "Second");
    request(Delete, "Second", None);
    assert_eq!(window.get_playlists().row_count(), 0);
    assert!(window.get_playlists_label().is_empty());
    assert_eq!(controller.borrow().snapshot().saved.paths.as_ref(), library);
    assert_eq!(std::fs::read(first).unwrap(), b"unchanged");
    close(&window, &controller);
}

/// A sort click restores both rows and navigation. Search stays independent.
#[test]
fn library_sort_survives_restart_and_can_return_to_queue_order() {
    use crate::LibraryOrder;
    use crate::ui_tests::click;

    i_slint_backend_testing::init_no_event_loop();
    let directory = std::env::temp_dir().join(format!("resolibre-sort-ui-{}", std::process::id()));
    std::fs::create_dir(&directory).unwrap();
    let paths = vec![directory.join("Zulu.flac"), directory.join("Alpha.flac")];

    for pass in 0..3 {
        let (window, controller) = open(directory.clone());
        wait(&window, &controller, |c| !c.restoring());
        if pass == 0 {
            controller
                .borrow_mut()
                .submit(&window, Command::Add(paths.clone()));
        }
        wait(&window, &controller, |c| {
            c.session.snapshot().tracks.len() == 2
        });
        let host = crate::playlist_window::connect(&window, Default::default(), Default::default());
        window.invoke_show_library();
        let library = host.borrow().test_window();
        let expected = if pass == 1 {
            LibraryOrder::TitleAscending
        } else {
            LibraryOrder::Queue
        };
        assert_eq!(library.get_sort_order(), expected);
        let snapshot = controller.borrow().session.snapshot();
        assert_eq!(snapshot.library_order, expected.into());
        assert_eq!(
            snapshot.playback_order,
            snapshot.library_order.indices(&snapshot.tracks)
        );
        assert!(library.get_search_query().is_empty());
        let first = library.get_visible_tracks().row_data(0).unwrap();
        let index = usize::from(pass == 1);
        assert_eq!(first.id, window.get_tracks().row_data(index).unwrap().id);
        assert_eq!(first.number, "1");
        assert_eq!(
            controller.borrow().session.snapshot().saved.paths.as_ref(),
            paths.as_slice()
        );
        assert!(!window.get_playing());

        if pass == 0 {
            library.set_search_query("alpha".into());
            click(&library, "Sort library");
            click(&library, "Title A–Z");
            assert_eq!(window.get_library_order(), LibraryOrder::TitleAscending);
        } else if pass == 1 {
            click(&library, "Sort library");
            click(&library, "Queue order");
            assert_eq!(window.get_library_order(), LibraryOrder::Queue);
        }
        host.borrow_mut().close();
        close(&window, &controller);
    }
    std::fs::remove_dir_all(directory).unwrap();
}
