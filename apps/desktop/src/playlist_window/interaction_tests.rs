//! Pointer journeys through the compiled virtualized view, with production identity lookup.
use super::*;
use crate::TrackRow;
use crate::ui_tests::{click, pointer};
use i_slint_backend_testing::{ElementHandle, mock_elapsed_time};
use slint::{Model, ModelRc, VecModel};
use std::time::Duration;

/// Builds duplicate-title rows with identities larger than an exact floating-point integer.
fn window() -> PlaylistWindow {
    let window = new_window().unwrap();
    window.set_tracks(ModelRc::new(VecModel::from(
        (0..3)
            .map(|index| TrackRow {
                duration: "--:--".into(),
                search_text: Default::default(),
                id: (9007199254740993_u64 + index).to_string().into(),
                title: "Same.mp3".into(),
                number: (index + 1).to_string().into(),
            })
            .collect::<Vec<_>>(),
    )));
    window.show().unwrap();
    window
}

/// Locates a visible row through its accessible label, independent of window chrome dimensions.
fn row_point(window: &PlaylistWindow, number: usize) -> slint::LogicalPosition {
    let row = ElementHandle::find_by_accessible_label(window, &format!("{number} Same.mp3"))
        .next()
        .unwrap();
    let position = row.absolute_position();
    slint::LogicalPosition::new(position.x + 60.0, position.y + row.size().height / 2.0)
}

/// Sends an ordinary click through the toolkit's pointer recognizer.
fn pointer_click(window: &PlaylistWindow, point: slint::LogicalPosition) {
    pointer(window, point, "move");
    pointer(window, point, "down");
    pointer(window, point, "up");
}

/// Badge pointer/accessibility actions retain stable IDs without changing selection, playback or drag state.
#[test]
fn library_badge_opens_inspection_without_play_selection_or_drag() {
    i_slint_backend_testing::init_no_event_loop();
    let window = window();
    window.set_selected_id("9007199254740993".into());
    window.set_analysis_states(ModelRc::new(VecModel::from(
        (0..3)
            .map(|index| crate::AnalysisRow {
                id: (9007199254740993_u64 + index).to_string().into(),
                status: 3,
            })
            .collect::<Vec<_>>(),
    )));
    window.on_select_track(|_| panic!("badge must not start playback"));
    window.on_reorder_track(|_, _, _| panic!("badge must not reorder"));
    window.on_analyze_track(|_| panic!("badge opens a result, not forced batch analysis"));
    let inspected = Rc::new(RefCell::new(Vec::new()));
    let observed = inspected.clone();
    window.on_view_track_analysis(move |id| observed.borrow_mut().push(id.to_string()));
    let badge = ElementHandle::find_by_accessible_label(&window, "View analysis for Same.mp3")
        .nth(1)
        .unwrap();
    let position = badge.absolute_position();
    let point = slint::LogicalPosition::new(
        position.x + badge.size().width / 2.0,
        position.y + badge.size().height / 2.0,
    );
    pointer_click(&window, point);
    assert_eq!(*inspected.borrow(), ["9007199254740994"]);
    assert_eq!(window.get_selected_id(), "9007199254740993");
    mock_elapsed_time(Duration::from_millis(80));
    pointer_click(&window, point);
    assert_eq!(
        inspected.borrow().len(),
        2,
        "double clicking a badge never plays"
    );
    badge.invoke_accessible_default_action();
    assert_eq!(inspected.borrow().len(), 3);
    pointer(&window, point, "down");
    pointer(
        &window,
        slint::LogicalPosition::new(point.x, point.y + 40.0),
        "move",
    );
    pointer(&window, point, "up");
    assert_eq!(inspected.borrow().len(), 3, "drag away cancels inspection");
    window.set_closing(true);
    pointer_click(&window, point);
    badge.invoke_accessible_default_action();
    assert_eq!(inspected.borrow().len(), 3);
    window.set_closing(false);
    let mut target = window.get_tracks().row_data(1).unwrap();
    target.title = "Target.mp3".into();
    window.set_tracks(ModelRc::new(VecModel::from(vec![target])));
    window.set_search_query("Target".into());
    click(&window, "View analysis for Target.mp3");
    assert_eq!(inspected.borrow().last().unwrap(), "9007199254740994");
}

/// Single/double clicks, cancellation, stable-ID drop and contextual deletion share one view.
#[test]
fn selection_activation_drag_and_context_delete() {
    i_slint_backend_testing::init_no_event_loop();
    let window = window();
    let actions = Rc::new(RefCell::new(Vec::new()));
    let observed = actions.clone();
    window.on_select_track(move |id| observed.borrow_mut().push(format!("play:{id}")));
    let observed = actions.clone();
    window.on_reorder_track(move |id, target, after| {
        observed
            .borrow_mut()
            .push(format!("move:{id}:{target}:{after}"))
    });
    let observed = actions.clone();
    window.on_remove_track(move |id| observed.borrow_mut().push(format!("delete:{id}")));
    let first = row_point(&window, 1);
    let second = row_point(&window, 2);
    let third = row_point(&window, 3);
    pointer_click(&window, second);
    assert_eq!(window.get_selected_id(), "9007199254740994");
    assert!(actions.borrow().is_empty());
    window
        .window()
        .dispatch_event(slint::platform::WindowEvent::KeyPressed {
            text: slint::platform::Key::Return.into(),
        });
    assert_eq!(*actions.borrow(), ["play:9007199254740994"]);
    actions.borrow_mut().clear();
    mock_elapsed_time(Duration::from_millis(600));
    pointer_click(&window, second);
    mock_elapsed_time(Duration::from_millis(80));
    pointer_click(&window, second);
    assert_eq!(*actions.borrow(), ["play:9007199254740994"]);
    actions.borrow_mut().clear();
    mock_elapsed_time(Duration::from_millis(600));
    pointer(&window, first, "down");
    let below = slint::LogicalPosition::new(third.x, third.y + 12.0);
    pointer(&window, below, "move");
    window
        .window()
        .dispatch_event(slint::platform::WindowEvent::KeyPressed {
            text: slint::platform::Key::Escape.into(),
        });
    pointer(&window, below, "up");
    assert!(
        actions.borrow().is_empty(),
        "Escape must not commit a drag or play"
    );
    pointer(&window, first, "down");
    pointer(&window, below, "move");
    pointer(&window, below, "up");
    assert_eq!(
        *actions.borrow(),
        ["move:9007199254740993:9007199254740995:true"]
    );
    actions.borrow_mut().clear();
    window
        .window()
        .dispatch_event(slint::platform::WindowEvent::PointerPressed {
            position: second,
            button: slint::platform::PointerEventButton::Right,
        });
    window
        .window()
        .dispatch_event(slint::platform::WindowEvent::PointerReleased {
            position: second,
            button: slint::platform::PointerEventButton::Right,
        });
    assert!(actions.borrow().is_empty(), "right click never plays");
    click(&window, "Delete from library");
    assert_eq!(*actions.borrow(), ["delete:9007199254740994"]);
    for prefix in ["Move up", "Move down", "Remove from queue"] {
        assert!(
            ElementHandle::find_by_accessible_label(&window, &format!("{prefix} 1 Same.mp3"))
                .next()
                .is_none()
        );
    }
}

/// A label refresh during the second press must keep the original occurrence playable.
#[test]
fn double_click_during_indexing() {
    i_slint_backend_testing::init_no_event_loop();
    let window = window();
    let played = Rc::new(RefCell::new(Vec::new()));
    let observed = played.clone();
    window.on_select_track(move |id| observed.borrow_mut().push(id.to_string()));
    let point = row_point(&window, 2);

    pointer_click(&window, point);
    mock_elapsed_time(Duration::from_millis(80));
    pointer(&window, point, "down");
    let mut tracks: Vec<_> = window.get_tracks().iter().collect();
    tracks[1].duration = "4:12".into();
    tracks[1].title = "Indexed title".into();
    window.set_tracks(ModelRc::new(VecModel::from(tracks)));
    mock_elapsed_time(Duration::from_millis(25));
    pointer(&window, point, "up");
    assert_eq!(*played.borrow(), ["9007199254740994"]);
}

/// A replacement at the same pointer position cannot inherit either press of a double click.
#[test]
fn double_click_does_not_follow_replaced_rows() {
    i_slint_backend_testing::init_no_event_loop();
    let window = window();
    window.on_select_track(|_| panic!("stale occurrence"));
    let point = row_point(&window, 2);

    for during_press in [false, true] {
        mock_elapsed_time(Duration::from_millis(600));
        pointer_click(&window, point);
        mock_elapsed_time(Duration::from_millis(80));
        if during_press {
            pointer(&window, point, "down");
        }
        let mut tracks: Vec<_> = window.get_tracks().iter().collect();
        tracks.swap(0, 1);
        window.set_tracks(ModelRc::new(VecModel::from(tracks)));
        mock_elapsed_time(Duration::from_millis(25));
        if !during_press {
            pointer(&window, point, "down");
        }
        pointer(&window, point, "up");
    }
}

/// Closing, model replacement and capture cancellation cannot commit a stale gesture.
#[test]
fn stale_and_disabled_gestures_do_not_edit() {
    i_slint_backend_testing::init_no_event_loop();
    let window = window();
    window.on_reorder_track(|_, _, _| panic!("cancelled drag"));
    window.on_select_track(|_| panic!("cancelled click"));
    let first = row_point(&window, 1);
    let third = row_point(&window, 3);
    pointer(&window, first, "down");
    pointer(&window, third, "move");
    window.invoke_cancel_interaction();
    pointer(&window, third, "up");
    pointer(&window, first, "down");
    let outside = slint::LogicalPosition::new(-20.0, third.y);
    pointer(&window, outside, "move");
    pointer(&window, outside, "up");
    pointer(&window, first, "down");
    pointer(&window, third, "move");
    window.set_tracks(ModelRc::new(VecModel::<TrackRow>::default()));
    mock_elapsed_time(Duration::from_millis(20));
    pointer(&window, third, "up");
    assert_eq!(window.get_selected_id(), "");
    window.set_closing(true);
    pointer_click(&window, first);
}

/// Edge dragging scrolls virtualized rows; revealing current selects it without playback.
#[test]
fn long_queue_autoscroll_and_reveal() {
    i_slint_backend_testing::init_no_event_loop();
    let window = new_window().unwrap();
    window.set_tracks(ModelRc::new(VecModel::from(
        (1..=100)
            .map(|number| TrackRow {
                duration: "--:--".into(),
                search_text: Default::default(),
                id: number.to_string().into(),
                title: "Same.mp3".into(),
                number: number.to_string().into(),
            })
            .collect::<Vec<_>>(),
    )));
    window.on_select_track(|_| panic!("selection must not play"));
    window.on_reorder_track(|_, _, _| panic!("cancel must not reorder"));
    window.show().unwrap();
    let first = row_point(&window, 1);
    let edge = slint::LogicalPosition::new(first.x, window.window().size().height as f32 - 65.0);
    pointer(&window, first, "down");
    pointer(&window, edge, "move");
    for _ in 0..10 {
        mock_elapsed_time(Duration::from_millis(40));
    }
    assert!(window.get_playlist_scroll() < 0.0);
    window.invoke_cancel_interaction();
    pointer(&window, edge, "up");
    window.set_current(99);
    window.invoke_reveal_current();
    assert_eq!(window.get_selected_id(), "100");
    let last = row_point(&window, 100);
    assert!(last.y > first.y && last.y < edge.y + 24.0);
    let scroll = window.get_playlist_scroll();
    window.set_current(0);
    assert_eq!(
        window.get_selected_id(),
        "100",
        "automatic track change preserves browsing selection"
    );
    assert_eq!(window.get_playlist_scroll(), scroll);
    window.invoke_reveal_current();
    assert_eq!(window.get_selected_id(), "1");
    assert_eq!(window.get_playlist_scroll(), 0.0);
}

/// Real FemtoVG snapshots verify rotation (Slint's software renderer does not implement rotate).
#[test]
#[ignore = "requires isolated KWin/XWayland; run through check_window_snap.py"]
fn native_note_animation() {
    crate::window_snap::select_x11().unwrap();
    let window = window();
    window.set_current(0);
    window.set_playing(true);
    let weak = window.as_weak();
    let timer = slint::Timer::default();
    let mut step = 0;
    let mut previous = Vec::new();
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(200),
        move || {
            let window = weak.upgrade().unwrap();
            let pixels = window.window().take_snapshot().unwrap();
            match step {
                0 => previous = pixels.as_bytes().to_vec(),
                2 => {
                    assert!(previous != pixels.as_bytes(), "playing marker must animate");
                    window.set_playing(false);
                }
                5 => previous = pixels.as_bytes().to_vec(),
                6 => {
                    assert!(previous == pixels.as_bytes(), "paused marker must rest");
                    window.set_motion_enabled(false);
                    window.set_playing(true);
                }
                7 => previous = pixels.as_bytes().to_vec(),
                8 => {
                    assert!(previous == pixels.as_bytes(), "reduced motion must rest");
                    window.set_spectrum(true);
                }
                9 => {
                    assert!(previous != pixels.as_bytes(), "palette must recolor marker");
                    slint::quit_event_loop().unwrap();
                }
                _ => {}
            }
            step += 1;
        },
    );
    window.run().unwrap();
}

/// Off-track context actions and the whole-library button survive independent badge updates and search.
#[test]
fn context_analysis_badges_and_batch_controls_share_stable_ids() {
    i_slint_backend_testing::init_no_event_loop();
    let window = window();
    window.set_current(0);
    window.on_select_track(|_| panic!("analysis must not start playback"));
    let actions = Rc::new(RefCell::new(Vec::new()));
    let observed = actions.clone();
    window.on_analyze_track(move |id| observed.borrow_mut().push(id.to_string()));
    let observed = actions.clone();
    window.on_analyze_all(move || observed.borrow_mut().push("all".into()));
    let observed = actions.clone();
    window.on_cancel_analysis(move || observed.borrow_mut().push("cancel".into()));
    let point = row_point(&window, 2);
    window
        .window()
        .dispatch_event(slint::platform::WindowEvent::PointerPressed {
            position: point,
            button: slint::platform::PointerEventButton::Right,
        });
    window.set_analysis_states(ModelRc::new(VecModel::from(vec![
        crate::AnalysisRow {
            id: "9007199254740993".into(),
            status: 3,
        },
        crate::AnalysisRow {
            id: "9007199254740994".into(),
            status: 4,
        },
    ])));
    click(&window, "Analyze track");
    assert_eq!(*actions.borrow(), ["9007199254740994"]);
    assert!(
        ElementHandle::find_by_accessible_label(&window, "Analysis complete")
            .next()
            .is_some()
    );
    assert!(
        ElementHandle::find_by_accessible_label(&window, "Analysis failed")
            .next()
            .is_some()
    );
    window.set_search_query("does not match".into());
    assert_eq!(window.get_visible_tracks().row_count(), 0);
    click(&window, "Analyze all library tracks");
    window.set_analysis_pending(1);
    click(&window, "Cancel library analysis");
    assert_eq!(*actions.borrow(), ["9007199254740994", "all", "cancel"]);
}

/// Closed search returns its space to the queue and all footer actions share one line.
#[test]
fn compact_footer_keeps_the_queue_above_a_single_row() {
    i_slint_backend_testing::init_no_event_loop();
    let window = window();
    for width in [320., window.get_initial_width(), 520.] {
        window
            .window()
            .set_size(slint::LogicalSize::new(width, window.get_initial_height()));
        let readout = ElementHandle::find_by_element_id(&window, "PlaylistPanel::readout")
            .next()
            .unwrap();
        let height = readout.size().height;
        let open = ElementHandle::find_by_accessible_label(&window, "Open files")
            .next()
            .unwrap();
        let bottom = window.get_initial_height() - open.absolute_position().y - open.size().height;
        assert!((14.0..=18.0).contains(&bottom), "footer padding: {bottom}");
        let gap = open.absolute_position().y - readout.absolute_position().y - height;
        assert!(
            (0.0..=8.0).contains(&gap),
            "unused space above the footer: {gap}"
        );
        for (pending, label) in [
            (0, "Analyze all library tracks"),
            (1024, "Cancel library analysis"),
            (50_000, "Cancel library analysis"),
        ] {
            window.set_analysis_pending(pending);
            let mut right = 0.;
            for action in ["Open files", "Toggle library search", "Sort library", label] {
                let button = ElementHandle::find_by_accessible_label(&window, action)
                    .next()
                    .unwrap();
                assert_eq!(button.absolute_position().y, open.absolute_position().y);
                assert!(button.absolute_position().x >= right);
                right = button.absolute_position().x + button.size().width;
            }
            assert!(
                width - right >= 120.,
                "reserve space for duration and progress"
            );
        }
        click(&window, "Toggle library search");
        assert!(readout.size().height <= height - 28.);
        click(&window, "Toggle library search");
        assert_eq!(readout.size().height, height);
    }
}

/// Both entry points send the selected occurrence only for an add request.
#[test]
fn named_playlist_menu_routes_right_clicked_occurrence() {
    use crate::{NamedPlaylist, PlaylistAction};
    i_slint_backend_testing::init_no_event_loop();
    let window = window();
    window.set_playlists(ModelRc::new(VecModel::from(vec![
        NamedPlaylist {
            name: "Evening".into(),
            position: 0,
            locked: false,
            membership: crate::PlaylistMembership::Absent,
        },
        NamedPlaylist {
            name: "Morning".into(),
            position: 0,
            locked: false,
            membership: crate::PlaylistMembership::Complete,
        },
        NamedPlaylist {
            name: "Protected".into(),
            locked: true,
            membership: crate::PlaylistMembership::Complete,
            ..Default::default()
        },
    ])));
    let actions = Rc::new(RefCell::new(Vec::new()));
    let recorded = actions.clone();
    window.on_playlist_request(move |action, name, ids| {
        recorded.borrow_mut().push((action, name, ids.row_data(0)));
    });
    let position = row_point(&window, 2);
    window
        .window()
        .dispatch_event(slint::platform::WindowEvent::PointerPressed {
            position,
            button: slint::platform::PointerEventButton::Right,
        });
    window
        .window()
        .dispatch_event(slint::platform::WindowEvent::PointerReleased {
            position,
            button: slint::platform::PointerEventButton::Right,
        });
    click(&window, "Add to playlist");
    assert_eq!(
        actions.borrow().last(),
        Some(&(
            PlaylistAction::Refresh,
            "".into(),
            Some("9007199254740994".into())
        ))
    );
    let locked = ElementHandle::find_by_accessible_label(&window, "✓   Protected (locked)")
        .next()
        .unwrap();
    assert_eq!(locked.accessible_enabled(), Some(false));
    locked.invoke_accessible_default_action();
    assert_eq!(actions.borrow().len(), 1);
    click(&window, "✓   Morning");
    click(&window, "Cancel");
    assert_eq!(actions.borrow().len(), 1);
    click(&window, "✓   Morning");
    click(&window, "Remove");
    assert_eq!(
        actions.borrow().last(),
        Some(&(
            PlaylistAction::Remove,
            "Morning".into(),
            Some("9007199254740994".into())
        ))
    );
    click(&window, "Close");
    let button = ElementHandle::find_by_accessible_label(&window, "Playlists")
        .next()
        .unwrap();
    let top = button.absolute_position();
    let point = slint::LogicalPosition::new(top.x + 36., top.y + button.size().height / 2.);
    pointer_click(&window, point);
    assert!(
        ElementHandle::find_by_accessible_label(&window, "Apply")
            .next()
            .is_some()
    );
    mock_elapsed_time(Duration::from_millis(500));
    pointer_click(&window, point);
    assert!(
        ElementHandle::find_by_accessible_label(&window, "Apply")
            .next()
            .is_none()
    );
    window
        .window()
        .dispatch_event(slint::platform::WindowEvent::PointerPressed {
            position,
            button: slint::platform::PointerEventButton::Right,
        });
    window
        .window()
        .dispatch_event(slint::platform::WindowEvent::PointerReleased {
            position,
            button: slint::platform::PointerEventButton::Right,
        });
    click(&window, "Add to playlist");
    click(&window, "☐   Evening");
    assert_eq!(
        actions.borrow().last(),
        Some(&(
            PlaylistAction::Append,
            "Evening".into(),
            Some("9007199254740994".into())
        ))
    );
    click(&window, "Close");
    click(&window, "Playlists");
    click(&window, "☐   Evening");
    assert_eq!(
        actions.borrow().last(),
        Some(&(PlaylistAction::Toggle, "Evening".into(), None))
    );
}

/// Context actions never check a row and deletion requires a second, explicit click.
#[test]
fn playlist_context_menu_protects_locked_rows() {
    use crate::{NamedPlaylist, PlaylistAction};
    use slint::platform::{PointerEventButton, WindowEvent};

    i_slint_backend_testing::init_no_event_loop();
    let window = window();
    window.set_playlists(ModelRc::new(VecModel::from(vec![
        NamedPlaylist {
            name: "Mix".into(),
            ..Default::default()
        },
        NamedPlaylist {
            name: "Keep".into(),
            locked: true,
            ..Default::default()
        },
    ])));
    let actions = Rc::new(RefCell::new(Vec::new()));
    let recorded = actions.clone();
    window.on_playlist_request(move |action, name, _| {
        recorded.borrow_mut().push((action, name));
    });
    let element = |label: &str| {
        ElementHandle::find_by_accessible_label(&window, label)
            .next()
            .unwrap()
    };
    let context = |label: &str| {
        let row = element(label);
        let origin = row.absolute_position();
        let position =
            slint::LogicalPosition::new(origin.x + 30., origin.y + row.size().height / 2.);
        let button = PointerEventButton::Right;
        window
            .window()
            .dispatch_event(WindowEvent::PointerPressed { position, button });
        window
            .window()
            .dispatch_event(WindowEvent::PointerReleased { position, button });
    };
    click(&window, "Playlists");
    context("☐   Keep (locked)");
    let delete = element("Delete");
    assert_eq!(delete.accessible_enabled(), Some(false));
    delete.invoke_accessible_default_action();
    assert_eq!(actions.borrow().len(), 1);
    click(&window, "Unlock");
    assert_eq!(
        actions.borrow().last(),
        Some(&(PlaylistAction::Unlock, "Keep".into()))
    );

    context("☐   Mix");
    click(&window, "Lock");
    assert_eq!(
        actions.borrow().last(),
        Some(&(PlaylistAction::Lock, "Mix".into()))
    );
    context("☐   Mix");
    click(&window, "Delete");
    click(&window, "Cancel");
    assert_eq!(actions.borrow().len(), 3);
    context("☐   Mix");
    click(&window, "Delete");
    click(&window, "Confirm delete playlist");
    assert_eq!(
        actions.borrow().last(),
        Some(&(PlaylistAction::Delete, "Mix".into()))
    );
    click(&window, "☐   Keep (locked)");
    assert_eq!(
        actions.borrow().last(),
        Some(&(PlaylistAction::Toggle, "Keep".into()))
    );
}
