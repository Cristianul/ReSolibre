//! Compiled shortcut capture and production action wiring, including editor/modal isolation.

use crate::*;
use i_slint_backend_testing::ElementHandle;
use slint::{ModelRc, VecModel};

/// Sends logical key events through the same Slint dispatch used by native adapters.
fn press(window: &slint::Window, text: impl Into<slint::SharedString>) {
    let text = text.into();
    window.dispatch_event(slint::platform::WindowEvent::KeyPressed { text: text.clone() });
    window.dispatch_event(slint::platform::WindowEvent::KeyReleased { text });
}

/// Holds exact modifiers around a logical key without global shortcuts or physical keyboard injection.
fn control(window: &slint::Window, text: impl Into<slint::SharedString>, shift: bool) {
    use slint::platform::{Key, WindowEvent};
    window.dispatch_event(WindowEvent::KeyPressed {
        text: Key::Control.into(),
    });
    if shift {
        window.dispatch_event(WindowEvent::KeyPressed {
            text: Key::Shift.into(),
        });
    }
    press(window, text);
    if shift {
        window.dispatch_event(WindowEvent::KeyReleased {
            text: Key::Shift.into(),
        });
    }
    window.dispatch_event(WindowEvent::KeyReleased {
        text: Key::Control.into(),
    });
}

/// The single mapping covers all requested commands; modifiers and dialogs cannot trigger unrelated actions.
#[test]
fn mapping_captures_application_keys_before_focused_controls() {
    i_slint_backend_testing::init_no_event_loop();
    let main = PlayerWindow::new().unwrap();
    let observed = Rc::new(RefCell::new(Vec::new()));
    let actions = observed.clone();
    main.on_shortcut(move |action| actions.borrow_mut().push(action));
    main.show().unwrap();
    // Give a button focus: Space must still mean Play/Pause, regardless of the button.
    crate::ui_tests::click(&main, "Equalizer");
    use slint::platform::Key;
    let cases: Vec<(slint::SharedString, ShortcutAction)> = vec![
        (Key::Space.into(), ShortcutAction::PlayPause),
        (Key::RightArrow.into(), ShortcutAction::SeekForward),
        (Key::LeftArrow.into(), ShortcutAction::SeekBackward),
        ("+".into(), ShortcutAction::VolumeUp),
        ("-".into(), ShortcutAction::VolumeDown),
        ("0".into(), ShortcutAction::Mute),
        ("s".into(), ShortcutAction::Shuffle),
        ("r".into(), ShortcutAction::Repeat),
        ("t".into(), ShortcutAction::Trim),
        ("f".into(), ShortcutAction::Fade),
        ("m".into(), ShortcutAction::Mix),
        ("a".into(), ShortcutAction::Analyze),
    ];
    for (key, expected) in cases {
        press(main.window(), key);
        assert_eq!(observed.borrow_mut().pop(), Some(expected));
    }
    let modified: Vec<(slint::SharedString, bool, ShortcutAction)> = vec![
        ("f".into(), false, ShortcutAction::Find),
        (Key::RightArrow.into(), false, ShortcutAction::Next),
        (Key::LeftArrow.into(), false, ShortcutAction::Previous),
        ("e".into(), false, ShortcutAction::ShowEq),
        ("E".into(), true, ShortcutAction::EnableEq),
        ("l".into(), false, ShortcutAction::Library),
        ("o".into(), false, ShortcutAction::Open),
    ];
    for (key, shift, expected) in modified {
        control(main.window(), key, shift);
        assert_eq!(observed.borrow_mut().pop(), Some(expected));
    }
    // Autorepeat cannot turn a held toggle into repeated state changes.
    main.window()
        .dispatch_event(slint::platform::WindowEvent::KeyPressRepeated { text: "s".into() });
    assert!(observed.borrow().is_empty());
    main.set_settings_loading(true);
    press(main.window(), "r");
    main.set_settings_loading(false);
    main.window()
        .dispatch_event(slint::platform::WindowEvent::KeyPressed {
            text: Key::Alt.into(),
        });
    press(main.window(), "m");
    main.window()
        .dispatch_event(slint::platform::WindowEvent::KeyReleased {
            text: Key::Alt.into(),
        });
    main.set_eq_dialog_open(true);
    press(main.window(), "m");
    main.set_eq_dialog_open(false);
    main.set_picking(true);
    press(main.window(), "s");
    main.set_picking(false);
    main.set_closing(true);
    press(main.window(), "a");
    assert!(observed.borrow().is_empty());
}

/// Find opens/focuses hidden Library; plain typing and cursor movement never control playback.
#[test]
fn find_preserves_typing_and_analysis_targets_selection_without_playing() {
    i_slint_backend_testing::init_no_event_loop();
    let main = PlayerWindow::new().unwrap();
    let host = playlist_window::connect(&main, Default::default(), Default::default());
    main.set_tracks(ModelRc::new(VecModel::from(vec![TrackRow {
        id: "42".into(),
        title: "Selected".into(),
        ..Default::default()
    }])));
    main.show().unwrap();
    control(main.window(), "f", false);
    assert!(main.get_playlist_visible());
    let library = host.borrow().test_window();
    assert!(library.get_search_open());
    slint::platform::update_timers_and_animations();
    for text in ["s", " ", "f", "m", "0", "+", "-"] {
        press(library.window(), text);
    }
    assert_eq!(library.get_search_query(), "s fm0+-");
    press(library.window(), slint::platform::Key::LeftArrow);
    assert_eq!(library.get_search_query(), "s fm0+-");
    // Ctrl+F in the editor refocuses without clearing the current query.
    control(library.window(), "f", false);
    assert_eq!(library.get_search_query(), "s fm0+-");
    press(library.window(), slint::platform::Key::Escape);
    slint::platform::update_timers_and_animations();
    assert!(!library.get_search_open());
    let selected = Rc::new(RefCell::new(String::new()));
    let target = selected.clone();
    main.on_reanalyze_track(move |id| *target.borrow_mut() = id.to_string());
    let fallback = Rc::new(Cell::new(0));
    let count = fallback.clone();
    main.on_reanalyze_current(move || count.set(count.get() + 1));
    library.set_selected_id("42".into());
    press(library.window(), "a");
    assert_eq!(&*selected.borrow(), "42");
    library.set_selected_id("".into());
    press(library.window(), "a");
    assert_eq!(fallback.get(), 1);
    assert!(!main.get_playing());
    assert!(
        ElementHandle::find_by_accessible_label(&library, "Toggle library search")
            .next()
            .is_some()
    );
    host.borrow_mut().close();
}
