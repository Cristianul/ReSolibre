use super::*;
use crate::ui_tests::{click, pointer};
use i_slint_backend_testing::ElementHandle;
use slint::ComponentHandle;
use std::cell::RefCell;
use std::rc::Rc;

/// Exercise the normal search path without active measurement filters.
fn search_only(
    rows: ModelRc<TrackRow>,
    query: SharedString,
    order: LibraryOrder,
) -> ModelRc<TrackRow> {
    filter_tracks(
        rows,
        query,
        order,
        LibraryFilter::default(),
        ModelRc::default(),
    )
}

/// Supplies duplicated titles, searchable hidden tags and occurrence IDs beyond floating-point precision.
fn tracks() -> ModelRc<TrackRow> {
    ModelRc::new(VecModel::from(vec![
        TrackRow {
            duration: "--:--".into(),
            id: "9007199254740993".into(),
            number: "1".into(),
            title: "Same".into(),
            search_text: "first.flac\nartist one\nnight album\n2024\n2/3\n音楽".into(),
        },
        TrackRow {
            duration: "--:--".into(),
            id: "9007199254740994".into(),
            number: "2".into(),
            title: "Same".into(),
            search_text: "second.mp3\nartist two\nday album\n1999\n1/2".into(),
        },
        TrackRow {
            duration: "--:--".into(),
            id: "9007199254740995".into(),
            number: "3".into(),
            title: "ÉTÉ [Live]".into(),
            search_text: "third.wav\nnight album\n2024".into(),
        },
    ]))
}

/// Search terms combine across fields, remain literal, preserve order and handle bounded Unicode safely.
#[test]
fn matching_is_literal_bounded_and_preserves_occurrences() {
    let rows = tracks();
    for query in ["ARTIST 2024", "night 2/3", "音楽", "first.flac"] {
        let result = search_only(rows.clone(), query.into(), LibraryOrder::Queue);
        assert_eq!(result.row_count(), 1);
        assert_eq!(result.row_data(0).unwrap().id, "9007199254740993");
    }
    assert_eq!(
        search_only(rows.clone(), "Été [live]".into(), LibraryOrder::Queue).row_count(),
        1
    );
    assert_eq!(
        search_only(rows.clone(), "  \t  ".into(), LibraryOrder::Queue).row_count(),
        3
    );
    for query in [".*", "artist 1970", "http://secret", "absent"] {
        assert_eq!(
            search_only(rows.clone(), query.into(), LibraryOrder::Queue).row_count(),
            0
        );
    }
    assert_eq!(
        search_only(rows.clone(), "night".into(), LibraryOrder::Queue)
            .row_data(1)
            .unwrap()
            .number,
        "3"
    );
    assert_eq!(rows.row_count(), 3);
    assert_eq!(limit_query("音".repeat(10000).into()).chars().count(), 256);
}

/// Exercises the real editor, identity-based playback, late metadata, clear and current-track reveal.
#[test]
fn editor_filters_without_editing_playback_and_reveal_clears_it() {
    i_slint_backend_testing::init_no_event_loop();
    let window = crate::playlist_window::new_window().unwrap();
    window.set_tracks(tracks());
    window.set_current(1);
    window.set_playing(true);
    window.show().unwrap();
    let played = Rc::new(RefCell::new(Vec::new()));
    let observed = played.clone();
    window.on_select_track(move |id| observed.borrow_mut().push(id.to_string()));
    window.on_remove_track(|_| panic!("filtering must not delete"));
    window.on_reorder_track(|_, _, _| panic!("filtering must not reorder"));
    click(&window, "Toggle library search");
    assert!(window.get_search_open());
    for character in "night".chars() {
        window
            .window()
            .dispatch_event(slint::platform::WindowEvent::KeyPressed {
                text: character.to_string().into(),
            });
        window
            .window()
            .dispatch_event(slint::platform::WindowEvent::KeyReleased {
                text: character.to_string().into(),
            });
    }
    assert_eq!(window.get_search_query(), "night");
    assert_eq!(window.get_visible_tracks().row_count(), 2);
    assert_eq!(window.get_visible_current(), -1);
    assert_eq!(window.get_current(), 1);
    assert!(window.get_playing());
    assert!(played.borrow().is_empty());
    let row = ElementHandle::find_by_accessible_label(&window, "3 ÉTÉ [Live]")
        .next()
        .unwrap();
    let position = row.absolute_position();
    let point = slint::LogicalPosition::new(position.x + 60.0, position.y + 15.0);
    pointer(&window, point, "down");
    pointer(&window, point, "up");
    window
        .window()
        .dispatch_event(slint::platform::WindowEvent::KeyPressed {
            text: slint::platform::Key::Return.into(),
        });
    assert_eq!(*played.borrow(), ["9007199254740995"]);
    window.set_search_query("not loaded yet".into());
    assert_eq!(window.get_visible_tracks().row_count(), 0);
    let mut updated: Vec<_> = tracks().iter().collect();
    updated[1].search_text = "not loaded yet".into();
    window.set_tracks(ModelRc::new(VecModel::from(updated)));
    assert_eq!(window.get_visible_tracks().row_count(), 1);
    assert_eq!(window.get_visible_current(), 0);
    window.invoke_reveal_current();
    assert_eq!(window.get_search_query(), "");
    assert_eq!(window.get_selected_id(), "9007199254740994");
    assert_eq!(window.get_visible_current(), 1);
    window.set_search_query("none".into());
    click(&window, "Clear search");
    assert_eq!(window.get_visible_tracks().row_count(), 3);
    click(&window, "Toggle library search");
    assert!(!window.get_search_open());
    assert_eq!(window.get_tracks().row_count(), 3);
}

/// Filtered rows still delete/reorder the correct occurrences; a changed query cancels captured drags.
#[test]
fn filtered_row_gestures_use_full_queue_identities() {
    i_slint_backend_testing::init_no_event_loop();
    let window = crate::playlist_window::new_window().unwrap();
    window.set_tracks(tracks());
    window.set_search_query("night".into());
    window.show().unwrap();
    let actions = Rc::new(RefCell::new(Vec::new()));
    let observed = actions.clone();
    window.on_reorder_track(move |id, target, after| {
        observed.borrow_mut().push(format!("{id}:{target}:{after}"))
    });
    let observed = actions.clone();
    window.on_remove_track(move |id| observed.borrow_mut().push(format!("delete:{id}")));
    let first = ElementHandle::find_by_accessible_label(&window, "1 Same")
        .next()
        .unwrap()
        .absolute_position();
    let last_row = ElementHandle::find_by_accessible_label(&window, "3 ÉTÉ [Live]")
        .next()
        .unwrap();
    let last = last_row.absolute_position();
    let from = slint::LogicalPosition::new(first.x + 60.0, first.y + 15.0);
    let to = slint::LogicalPosition::new(last.x + 60.0, last.y + last_row.size().height * 0.8);
    pointer(&window, from, "down");
    pointer(&window, to, "move");
    pointer(&window, to, "up");
    assert_eq!(
        *actions.borrow(),
        ["9007199254740993:9007199254740995:true"]
    );
    actions.borrow_mut().clear();
    pointer(&window, from, "down");
    pointer(&window, to, "move");
    window.set_search_query("absent".into());
    pointer(&window, to, "up");
    assert!(actions.borrow().is_empty());
    window.set_search_query("night".into());
    window
        .window()
        .dispatch_event(slint::platform::WindowEvent::PointerPressed {
            position: to,
            button: slint::platform::PointerEventButton::Right,
        });
    window
        .window()
        .dispatch_event(slint::platform::WindowEvent::PointerReleased {
            position: to,
            button: slint::platform::PointerEventButton::Right,
        });
    click(&window, "Delete from library");
    assert_eq!(*actions.borrow(), ["delete:9007199254740995"]);
    click(&window, "Toggle library search");
    window
        .window()
        .dispatch_event(slint::platform::WindowEvent::KeyPressed {
            text: slint::platform::Key::Escape.into(),
        });
    assert!(!window.get_search_open());
    assert_eq!(window.get_search_query(), "");
}

/// A full Library still locates and searches its last occurrence without formatting preceding rows.
#[test]
fn full_library_preserves_occurrences_and_badges() {
    use resolibre_audio::session::{LibraryAnalysisStatus, TrackLabel};
    use resolibre_core::queue::MAX_QUEUE_ITEMS;
    use std::sync::Arc;
    let labels: Arc<[_]> = (1..=MAX_QUEUE_ITEMS)
        .map(|number| TrackLabel {
            network: false,
            lossless: false,
            id: number as u64,
            title: format!("Track {number}"),
            search_text: format!("track {number}\n\ntrack {number}\nalbum {number}\n\n\n\n\n"),
            duration_seconds: Some(65),
        })
        .collect();
    let all = rows::Tracks::all(&labels);
    assert_eq!(all.row_count(), 50_000);
    assert!(all.row_data(50_000).is_none());
    let sorted = search_only(all.clone(), "".into(), LibraryOrder::TitleDescending);
    assert_eq!(sorted.row_count(), MAX_QUEUE_ITEMS);
    assert_eq!(sorted.row_data(0).unwrap().id, "9999");
    assert_eq!(sorted.row_data(0).unwrap().number, "1");
    assert_eq!(sorted.row_data(MAX_QUEUE_ITEMS - 1).unwrap().id, "1");
    assert_eq!(
        sorted.row_data(MAX_QUEUE_ITEMS - 1).unwrap().number,
        "50000"
    );
    let last = search_only(all, "album 50000".into(), LibraryOrder::Queue);
    assert_eq!(last.row_count(), 1);
    let row = last.row_data(0).unwrap();
    assert_eq!(row.number, "50000");
    assert_eq!(row.duration, "01:05");
    let marks = rows::Marks::project(
        &[(50_000, LibraryAnalysisStatus::Complete)].into(),
        &Default::default(),
    );
    let indexed = marks.as_any().downcast_ref::<rows::Marks>().unwrap();
    assert_eq!(indexed.status(50_000), 3);
    assert_eq!(indexed.status(49_999), 0);
}

/// Ctrl toggles occurrences, Shift follows filtered order, and hidden rows cannot stay selected.
#[test]
fn multi_select_uses_visible_occurrences_and_stable_anchor() {
    use slint::platform::{Key, WindowEvent};
    i_slint_backend_testing::init_no_event_loop();
    let window = crate::playlist_window::new_window().unwrap();
    window.set_tracks(tracks());
    window.show().unwrap();
    let select = |name: &str, modifier: Option<Key>| {
        let row = ElementHandle::find_by_accessible_label(&window, name)
            .next()
            .unwrap();
        let pos = row.absolute_position();
        let point = slint::LogicalPosition::new(pos.x + 64., pos.y + 12.);
        if let Some(key) = modifier {
            window
                .window()
                .dispatch_event(WindowEvent::KeyPressed { text: key.into() });
        }
        pointer(&window, point, "down");
        pointer(&window, point, "up");
        if let Some(key) = modifier {
            window
                .window()
                .dispatch_event(WindowEvent::KeyReleased { text: key.into() });
        }
    };
    select("1 Same", None);
    select("3 ÉTÉ [Live]", Some(Key::Control));
    assert_eq!(window.get_selected_ids().row_count(), 2);
    select("3 ÉTÉ [Live]", Some(Key::Control));
    assert_eq!(window.get_selected_ids().row_count(), 1);
    select("1 Same", None);
    select("3 ÉTÉ [Live]", Some(Key::Shift));
    assert_eq!(window.get_selected_ids().row_count(), 3);
    window.set_search_query("night".into());
    slint::platform::update_timers_and_animations();
    assert_eq!(window.get_selected_ids().row_count(), 2);
    assert!(!window.invoke_contains_id(window.get_selected_ids(), "9007199254740994".into()));
    select("1 Same", None);
    select("3 ÉTÉ [Live]", Some(Key::Shift));
    assert_eq!(window.get_selected_ids().row_count(), 2);
    let deleted = Rc::new(RefCell::new(Vec::new()));
    let record = deleted.clone();
    window.on_remove_track(move |id| record.borrow_mut().push(id));
    crate::ui_tests::send_key(&window, Key::Delete);
    assert_eq!(deleted.borrow().len(), 1);
    let observed = Rc::new(RefCell::new(Vec::new()));
    let record = observed.clone();
    window.on_analyze_track(move |id| record.borrow_mut().push(id));
    click(&window, "Analyze selected");
    assert_eq!(observed.borrow().len(), 1);
}

/// Supply the same immutable labels and lowercase tag slots as the session.
fn sortable_tracks() -> ModelRc<TrackRow> {
    use resolibre_audio::session::TrackLabel;
    let labels = [
        ("Zulu", "Beta"),
        ("Alfa", "Zulu"),
        ("zulu", "Alpha"),
        ("", "Echo"),
        ("Zulu", "Beta"),
    ]
    .into_iter()
    .enumerate()
    .map(|(index, (artist, song))| {
        let title = if artist.is_empty() {
            song.to_owned()
        } else {
            format!("{artist} – {song}")
        };
        TrackLabel {
            network: false,
            lossless: false,
            id: 9007199254740993 + index as u64,
            title,
            search_text: format!("track{index}.flac\n{artist}\n{song}\n\n\n\n\n\n").to_lowercase(),
            duration_seconds: None,
        }
    })
    .collect();
    rows::Tracks::all(&labels)
}

/// Every sort preserves occurrence identity, stable ties and the original source model.
#[test]
fn sort_matches_uses_tags_and_keeps_unknown_artists_last() {
    let tracks = sortable_tracks();
    for (order, expected) in [
        (LibraryOrder::ArtistAscending, "23154"),
        (LibraryOrder::ArtistDescending, "31524"),
        (LibraryOrder::TitleAscending, "31542"),
        (LibraryOrder::TitleDescending, "24153"),
        (LibraryOrder::Queue, "12345"),
    ] {
        let visible = search_only(tracks.clone(), "".into(), order);
        let numbers: String = visible.iter().map(|row| row.number.to_string()).collect();
        assert_eq!(numbers, "12345");
        for (row, original) in visible.iter().zip(expected.bytes()) {
            let source_index = usize::from(original - b'1');
            assert_eq!(row.id, tracks.row_data(source_index).unwrap().id);
        }
    }
    assert_eq!(tracks.row_data(0).unwrap().title, "Zulu – Beta");
}

/// Exercise the footer at minimum size, including dismissal, row actions and view isolation.
#[test]
fn sort_menu_preserves_search_selection_and_queue() {
    use crate::ui_tests::send_key;
    use slint::platform::Key;

    i_slint_backend_testing::init_no_event_loop();
    let window = crate::playlist_window::new_window().unwrap();
    window.set_tracks(sortable_tracks());
    window.set_current(1);
    window.set_other_current(2);
    window.set_playing(true);
    window.on_reorder_track(|_, _, _| panic!("sorted drag changed the queue"));
    window.show().unwrap();
    window
        .window()
        .set_size(slint::LogicalSize::new(320., 220.));
    click(&window, "Toggle library search");
    window.set_search_query("zulu".into());
    window.invoke_choose_row("9007199254740994".into(), false, false);
    click(&window, "Sort library");
    send_key(&window, Key::Escape);
    assert!(
        ElementHandle::find_by_accessible_label(&window, "Artist A–Z")
            .next()
            .is_none()
    );

    click(&window, "Sort library");
    let choice = ElementHandle::find_by_accessible_label(&window, "Title A–Z")
        .next()
        .unwrap();
    let pos = choice.absolute_position();
    assert!(pos.x >= 0. && pos.y >= 0.);
    let point = slint::LogicalPosition::new(pos.x + 30., pos.y + 12.);
    pointer(&window, point, "down");
    pointer(&window, point, "up");
    assert_eq!(window.get_search_query(), "zulu");
    assert_eq!(window.get_visible_tracks().row_count(), 4);
    assert_eq!(window.get_visible_tracks().row_data(0).unwrap().number, "1");
    assert_eq!(window.get_visible_tracks().row_data(3).unwrap().number, "4");
    assert_eq!(window.get_visible_current(), 3);
    assert_eq!(window.get_visible_other_current(), 0);
    assert_eq!(window.get_selected_id(), "9007199254740994");
    assert_eq!(window.get_current(), 1);
    assert!(window.get_playing());

    let from = slint::LogicalPosition::new(66., window.get_queue_top() + 14.);
    let to = slint::LogicalPosition::new(66., from.y + 40.);
    pointer(&window, from, "down");
    pointer(&window, to, "move");
    pointer(&window, to, "up");
    let played = Rc::new(RefCell::new(Vec::new()));
    let record = played.clone();
    window.on_select_track(move |id| record.borrow_mut().push(id.to_string()));
    send_key(&window, Key::Return);
    assert_eq!(*played.borrow(), ["9007199254740995"]);

    window.invoke_reveal_current();
    assert_eq!(window.get_visible_current(), 4);
    window.set_playlists_label("Favorites".into());
    assert_eq!(window.get_visible_current(), 1);
    window.set_playlists_label("".into());
    window.set_external(true);
    assert_eq!(window.get_visible_current(), 1);
    window.set_external(false);
    assert_eq!(window.get_visible_current(), 4);
    click(&window, "Sort library");
    click(&window, "Artist Z–A");
    assert_eq!(window.get_visible_current(), 3);
    click(&window, "Sort library");
    click(&window, "Queue order");
    assert_eq!(window.get_visible_current(), 1);
}

/// Spelling a title must not match six unrelated letters scattered across tags.
#[test]
fn spelled_titles_match_without_spaces_in_both_models() {
    use resolibre_audio::session::TrackLabel;
    let labels = [
        ("Coldplay – A L I E N S", "01.flac\ncoldplay\na l i e n s"),
        (
            "Coldplay – In My Place",
            "02.flac\ncoldplay\nin my place\na rush of blood",
        ),
        ("Other – Aliens", "03.flac\nother\naliens"),
        ("Demo", "04.flac\na l i\ne n s"),
        ("Demo", "05.flac\ncoldplay\na\u{2009}l i e n s"),
    ]
    .into_iter()
    .enumerate()
    .map(|(index, (title, tags))| TrackLabel {
        network: false,
        lossless: false,
        id: index as u64 + 1,
        title: title.into(),
        search_text: tags.into(),
        duration_seconds: None,
    })
    .collect();
    let local = rows::Tracks::all(&labels);
    let plain = ModelRc::new(VecModel::from(local.iter().collect::<Vec<_>>()));
    for tracks in [local, plain] {
        for query in [
            "aliens",
            "a l i e n s",
            "A  L I E N S",
            "Coldplay - A L I E N S",
            "coldplay aliens",
        ] {
            let result = search_only(tracks.clone(), query.into(), LibraryOrder::Queue);
            let ids: Vec<_> = result.iter().map(|row| row.id.to_string()).collect();
            if query.to_lowercase().starts_with("coldplay") {
                assert_eq!(ids, ["1", "5"], "{query}");
            } else {
                assert_eq!(ids, ["1", "3", "5"], "{query}");
            }
        }
    }
}

/// Supply independent source, codec and timing facts, including an unknown duration.
fn filter_rows() -> ModelRc<TrackRow> {
    use resolibre_audio::session::TrackLabel;
    let labels = [
        ("Gamma", false, Some(180), true),
        ("Alpha", true, Some(210), true),
        ("Beta", true, Some(240), false),
        ("Delta", false, None, false),
    ]
    .into_iter()
    .enumerate()
    .map(
        |(index, (title, network, duration_seconds, lossless))| TrackLabel {
            id: index as u64 + 1,
            title: title.into(),
            search_text: format!("{}.flac", title.to_lowercase()),
            network,
            duration_seconds,
            lossless,
        },
    )
    .collect();
    rows::Tracks::all(&labels)
}

/// Duration is strict, tempo inclusive, and missing values only fail the requested conditions.
#[test]
fn filters_intersect_known_facts_and_reject_bad_ranges() {
    use crate::FilterSource;
    use resolibre_audio::session::LibraryAnalysisStatus::{Complete, Running};
    let marks = rows::Marks::project(
        &[(1, Complete), (2, Complete), (3, Running), (4, Complete)].into(),
        &[(1, 100.), (2, 120.5)].into(),
    );
    let visible = |input: LibraryFilter| {
        filter_tracks(
            filter_rows(),
            "".into(),
            LibraryOrder::TitleAscending,
            input,
            marks.clone(),
        )
        .iter()
        .map(|row| row.id.to_string())
        .collect::<String>()
    };
    let mut input = LibraryFilter::default();
    assert_eq!(visible(input.clone()), "2341");
    input.minutes_over = "3".into();
    assert_eq!(visible(input.clone()), "23");
    input.minutes_under = "4".into();
    assert_eq!(visible(input.clone()), "2");
    input.minutes_over = "".into();
    assert_eq!(visible(input.clone()), "21");
    input = LibraryFilter {
        analyzed: true,
        ..Default::default()
    };
    assert_eq!(visible(input.clone()), "241");
    input.min_bpm = "100".into();
    input.max_bpm = "120,5".into();
    assert_eq!(visible(input.clone()), "21");
    input.source = FilterSource::Network;
    input.lossless = true;
    input.minutes_over = "3,2".into();
    input.minutes_under = "4".into();
    assert_eq!(visible(input.clone()), "2");
    input.source = FilterSource::Local;
    assert_eq!(visible(input.clone()), "");
    input.min_bpm = "121".into();
    assert!(filters::Filters::parse(&input).is_err());
    for invalid in ["NaN", "-1", "inf", "2e4", "1.2.3", "123456789", "∞"] {
        let input = LibraryFilter {
            minutes_under: invalid.into(),
            ..Default::default()
        };
        assert!(filters::Filters::parse(&input).is_err());
        assert_eq!(visible(input), "");
    }
}

/// At minimum size a draft can be dismissed, applied or reset without changing playback.
#[test]
fn compact_filter_menu_uses_live_badges_and_preserves_playback() {
    use crate::ui_tests::send_key;
    use resolibre_audio::session::LibraryAnalysisStatus::Complete;
    use slint::platform::Key;
    i_slint_backend_testing::init_no_event_loop();
    let window = crate::playlist_window::new_window().unwrap();
    window.set_tracks(filter_rows());
    window.set_current(0);
    window.set_playing(true);
    window.on_analyze_all(|| panic!("filtering scheduled analysis"));
    window.on_select_track(|_| panic!("filtering selected audio"));
    window.show().unwrap();
    window
        .window()
        .set_size(slint::LogicalSize::new(320., 220.));
    window.set_sort_order(LibraryOrder::TitleAscending);
    window.set_search_query("a".into());
    click(&window, "Filter library");
    for label in [
        "Longer than in minutes",
        "Maximum BPM",
        "Network",
        "Close filters",
    ] {
        let control = ElementHandle::find_by_accessible_label(&window, label)
            .next()
            .unwrap();
        let pos = control.absolute_position();
        assert!(pos.x >= 0. && pos.y >= 0., "{label}");
        assert!(
            pos.x + control.size().width <= 320. && pos.y + control.size().height <= 220.,
            "{label}"
        );
    }
    click(&window, "Network");
    send_key(&window, Key::Escape);
    assert!(!window.get_filter_open());
    assert_eq!(window.get_visible_tracks().row_count(), 4);
    click(&window, "Filter library");
    click(&window, "Network");
    click(&window, "Lossless");
    click(&window, "Analyzed");
    click(&window, "Apply filters");
    assert_eq!(window.get_visible_tracks().row_count(), 0);
    window.set_analysis_states(rows::Marks::project(
        &[(2, Complete)].into(),
        &[(2, 120.)].into(),
    ));
    assert_eq!(window.get_visible_tracks().row_count(), 1);
    let row = window.get_visible_tracks().row_data(0).unwrap();
    assert_eq!(row.id, "2");
    assert_eq!(row.number, "1");
    assert_eq!(window.get_visible_current(), -1);
    assert!(window.get_playing());
    assert_eq!(window.get_current(), 0);
    window.set_playlists_label("Favorites".into());
    assert_eq!(window.get_visible_tracks().row_count(), 4);
    window.set_playlists_label("".into());
    assert_eq!(window.get_visible_tracks().row_count(), 1);
    click(&window, "Filter library");
    click(&window, "Reset filters");
    assert_eq!(window.get_filters(), LibraryFilter::default());
    assert_eq!(window.get_search_query(), "a");
    assert_eq!(window.get_visible_current(), 3);
    window.set_filters(LibraryFilter {
        source: crate::FilterSource::Network,
        ..Default::default()
    });
    window.invoke_reveal_current();
    assert_eq!(window.get_visible_current(), 3);
    assert_eq!(window.get_filters(), LibraryFilter::default());
}

/// Enter a decimal in the actual editor, commit with Return and check full-width controls.
#[test]
fn filter_editor_accepts_decimal_minutes_at_wide_size() {
    use slint::platform::{Key, WindowEvent};
    i_slint_backend_testing::init_no_event_loop();
    let window = crate::playlist_window::new_window().unwrap();
    window.set_tracks(filter_rows());
    window.show().unwrap();
    window
        .window()
        .set_size(slint::LogicalSize::new(640., 320.));
    for label in ["Sort library", "Filter library"] {
        let control = ElementHandle::find_by_accessible_label(&window, label)
            .next()
            .unwrap();
        assert!(control.size().width > 50.);
    }
    click(&window, "Filter library");
    let field = ElementHandle::find_by_accessible_label(&window, "Longer than in minutes")
        .next()
        .unwrap();
    let position = field.absolute_position();
    let point = slint::LogicalPosition::new(position.x + 8., position.y + 8.);
    pointer(&window, point, "down");
    pointer(&window, point, "up");
    for character in "3,5".chars() {
        let text: SharedString = character.to_string().into();
        window
            .window()
            .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        window
            .window()
            .dispatch_event(WindowEvent::KeyReleased { text });
    }
    crate::ui_tests::send_key(&window, Key::Return);
    assert!(!window.get_filter_open());
    assert_eq!(window.get_filters().minutes_over, "3,5");
    assert_eq!(window.get_visible_tracks().row_count(), 1);
    assert_eq!(window.get_visible_tracks().row_data(0).unwrap().id, "3");
}
