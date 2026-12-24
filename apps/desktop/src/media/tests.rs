//! Exercise compiled UI, real bus boundaries and the shared playback projection.
use super::*;
use resolibre_audio::session::{AudibleNext, TrackLabel};
use slint::ComponentHandle;

/// Duplicate occurrences must not be identified by display name or source path.
pub(super) fn sample() -> Snapshot {
    let tracks = [1, 2].map(|id| TrackLabel {
        network: false,
        lossless: false,
        id,
        title: "duplicate".into(),
        search_text: "private".into(),
        duration_seconds: Some(60),
    });
    Snapshot {
        generation: 7,
        current: Some(0),
        tracks: tracks.into(),
        duration: Some(60.0),
        position: Some(5.0),
        seekable: true,
        state: SessionState::Playing,
        can_next: true,
        tags: Arc::new(MediaTags {
            title: "音楽".into(),
            artist: "Artist".into(),
            album: "Album".into(),
        }),
        cover: Some(Arc::new(Cover {
            rgba: vec![255; COVER_SIDE as usize * COVER_SIDE as usize * 4].into(),
        })),
        ..Default::default()
    }
}

/// MIX changes title, identity, timeline and cover together. Privacy excludes all descriptive fields.
#[test]
fn displayed_mix_identity_and_privacy() {
    let mut snapshot = sample();
    assert_eq!(tray_logo().unwrap().len(), 32 * 32 * 4);
    let old = Frame::capture(&snapshot, true);
    assert_eq!(old.title(), "音楽");
    let hidden = Frame::capture(&snapshot, false);
    assert!(hidden.tags.is_none() && hidden.cover.is_none());
    assert_eq!(old.track, hidden.track);
    snapshot.display_next = true;
    snapshot.audible_next = Some(AudibleNext {
        index: 1,
        position: 1.25,
        duration: 20.0,
        gain: 0.6,
        mix_region: None,
        seekable: false,
        stream_info: None,
    });
    snapshot.next_tags = Arc::new(MediaTags {
        title: "Next".into(),
        ..Default::default()
    });
    let next = Frame::capture(&snapshot, true);
    assert_eq!(next.title(), "Next");
    assert_eq!(
        next.track,
        Some(Track {
            generation: 7,
            id: 2
        })
    );
    assert_eq!((next.position, next.duration), (1_250_000, 20_000_000));
    assert!(!next.seekable && next.cover.is_none());
    assert!(!next.same_item(&old));

    // Switching focus must also change the seek identity for two remote tracks.
    snapshot.saved.paths = vec!["local.wav".into(), "smb://nas/share/song.flac".into()].into();
    snapshot.next_cover = snapshot.cover.clone();
    let remote = Frame::capture(&snapshot, true);
    assert!(remote.tags.is_none() && remote.cover.is_none());
    snapshot.network = true;
    let focused = Frame::capture(&snapshot, true);
    assert_eq!(focused.track.unwrap().id, 2);
    assert!(focused.tags.is_none() && focused.cover.is_none());
    snapshot.display_next = false;
    assert_eq!(Frame::capture(&snapshot, true).track.unwrap().id, 0);
    assert_eq!(micros(Some(f64::INFINITY)), 0);
    assert_eq!(micros(Some(-1.0)), 0);
    assert!(
        artwork(&Cover {
            rgba: Arc::from([1, 2])
        })
        .is_none()
    );
}

/// Exercise the actual close handler, explicit Exit, missing tray and restored library preference.
#[test]
fn tray_close_and_exit_policy() {
    use crate::{analysis_window, playlist_window, presentation, themes, ui_tests::click};
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
    };
    i_slint_backend_testing::init_no_event_loop();
    let main = PlayerWindow::new().unwrap();
    let session =
        resolibre_audio::session::Session::start(resolibre_audio::AudioOutput::Silent).unwrap();
    let controller = Rc::new(RefCell::new(presentation::Controller::new(session)));
    let windows = crate::window_group::SharedGroup::default();
    let library =
        playlist_window::connect(&main, controller.borrow().import_inbox(), windows.clone());
    let themes = themes::connect(&main, windows.clone());
    let analysis = analysis_window::connect(&main, &controller, windows);
    connect_visibility(&main, library.clone(), themes, analysis);
    let exits = Rc::new(Cell::new(0));
    let count = exits.clone();
    main.on_exit_player(move || count.set(count.get() + 1));
    main.show().unwrap();
    let close = || {
        main.window()
            .dispatch_event(slint::platform::WindowEvent::CloseRequested)
    };
    close();
    assert_eq!(exits.get(), 1);
    main.set_tray_ready(true);
    library.borrow_mut().show(&main, &library).unwrap();
    close();
    assert!(main.get_in_tray() && main.get_playlist_requested() && !main.get_playlist_visible());
    assert_eq!(exits.get(), 1);
    main.invoke_set_hidden(false);
    assert!(main.get_playlist_visible() && !main.get_in_tray());
    click(&main, "Application menu");
    click(&main, "Share track details and cover with the system");
    assert!(!main.get_share_media());
    click(&main, "Close to tray when available");
    close();
    assert_eq!(exits.get(), 2);
    main.set_close_to_tray(true);
    click(&main, "Exit ReSolibre");
    assert_eq!(exits.get(), 3);
    library.borrow_mut().close();
}

#[cfg(target_os = "linux")]
mod bus;

/// A network generation can be controlled but never exposes the prior local title or artwork.
#[test]
fn network_controls_hide_previous_metadata() {
    let mut snapshot = sample();
    snapshot.saved.paths = vec![std::path::PathBuf::from("smb://nas/music/track.flac")].into();
    snapshot.state = SessionState::Stopped;
    let stopped = Frame::capture(&snapshot, true);
    assert!(stopped.tags.is_none() && stopped.cover.is_none());
    snapshot.state = SessionState::Playing;
    snapshot.network = true;
    snapshot.current = None;
    snapshot.tracks = Arc::default();
    let frame = Frame::capture(&snapshot, true);
    assert!(frame.playable && frame.playing && frame.seekable);
    assert_eq!(frame.track.unwrap().id, 0);
    assert!(frame.cover.is_none() && frame.tags.is_none());
}
