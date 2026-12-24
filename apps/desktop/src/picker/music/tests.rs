//! Exercise the compiled picker and real directory jobs using isolated files only.

use super::*;
use crate::ui_tests::click;
use std::path::Path;
use std::time::{Duration, Instant};

/// Finish the production worker without relying on a desktop timer.
fn settle(window: &MusicPicker, dialog: &RefCell<Dialog>) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while window.get_busy() {
        assert!(Instant::now() < deadline);
        dialog.borrow_mut().poll(window);
        std::thread::sleep(Duration::from_millis(2));
    }
    slint::platform::update_timers_and_animations();
}

/// Create a dialog connected to the same callbacks as the explorer.
fn picker(directory: &Path) -> (MusicPicker, Rc<RefCell<Dialog>>) {
    i_slint_backend_testing::init_no_event_loop();
    let window = MusicPicker::new().unwrap();
    let dialog = Rc::new(RefCell::new(Dialog::default()));
    connect(&window, &dialog);
    window.show().unwrap();
    window.invoke_browse(directory.to_str().unwrap().into());
    settle(&window, &dialog);
    assert!(window.get_error().is_empty());
    (window, dialog)
}

/// Entering a folder clears the old selection. Open appends nested tracks without autoplay.
#[test]
fn open_without_selection_expands_the_visible_folder() {
    let root = tempfile::tempdir().unwrap();
    let album = root.path().join("SFTP Mix — 音楽");
    let disc = album.join("CD 2");
    std::fs::create_dir_all(&disc).unwrap();
    let first = album.join("01.FLAC");
    let second = disc.join("02.wav");
    for path in [
        &first,
        &second,
        &album.join("cover.png"),
        &root.path().join("outside.mp3"),
    ] {
        std::fs::write(path, b"unchanged").unwrap();
    }
    std::os::unix::fs::symlink(root.path(), album.join("loop")).unwrap();
    let (window, dialog) = picker(root.path());
    window.invoke_select(0, false, false);
    click(&window, "Open");
    settle(&window, &dialog);
    assert_eq!(window.get_location(), album.to_str().unwrap());
    assert_eq!(window.get_rows().row_count(), 2);
    assert_eq!(window.get_count(), 0);
    assert_eq!(window.get_current(), -1);
    click(&window, "Open");
    settle(&window, &dialog);
    let Some(Choice::Folder(paths)) = dialog.borrow_mut().choice.take() else {
        panic!("folder selection expected");
    };
    assert_eq!(paths, [first, second]);
    assert!(
        paths
            .iter()
            .all(|path| std::fs::read(path).unwrap() == b"unchanged")
    );
}

/// Ctrl, Shift and clear maintain explicit file intent, even for one remaining track.
#[test]
fn explicit_selection_keeps_file_open_semantics() {
    let root = tempfile::tempdir().unwrap();
    for name in ["a.mp3", "b.mp3", "c.mp3"] {
        std::fs::write(root.path().join(name), b"audio").unwrap();
    }
    let (window, dialog) = picker(root.path());
    window.invoke_select(0, false, false);
    window.invoke_select(2, false, true);
    assert_eq!(window.get_count(), 3);
    click(&window, "Clear selection");
    assert_eq!(window.get_count(), 0);
    window.invoke_select(0, false, false);
    window.invoke_select(2, true, false);
    window.invoke_select(0, true, false);
    assert_eq!(window.get_count(), 1);
    click(&window, "Open");
    settle(&window, &dialog);
    let Some(Choice::Files(paths)) = dialog.borrow_mut().choice.take() else {
        panic!("explicit file selection expected");
    };
    assert_eq!(paths, [root.path().join("c.mp3")]);
}

/// Missing mounts, empty directories, invalid edits and Cancel never fall back to previous tracks.
#[test]
fn unavailable_or_cancelled_selection_does_not_import() {
    let root = tempfile::tempdir().unwrap();
    let empty = root.path().join("empty");
    std::fs::create_dir(&empty).unwrap();
    std::fs::write(root.path().join("private.mp3"), b"audio").unwrap();
    let (window, dialog) = picker(root.path());
    window.invoke_select(1, false, false);
    let missing = root.path().join("unmounted");
    for address in [
        "relative",
        "sftp://invalid",
        empty.to_str().unwrap(),
        missing.to_str().unwrap(),
    ] {
        window.set_path(address.into());
        click(&window, "Open");
        settle(&window, &dialog);
        assert!(!window.get_error().is_empty());
        assert!(!window.get_error().contains(address));
        assert!(dialog.borrow().choice.is_none());
    }
    click(&window, "Cancel");
    assert!(dialog.borrow().choice.is_none());
}

/// At minimum size a selected song leaves space for clear, cancel and open beside the status.
#[test]
fn compact_picker_keeps_actions_in_bounds() {
    use i_slint_backend_testing::ElementHandle;
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("音楽 — concert.flac"), b"audio").unwrap();
    let (window, _dialog) = picker(root.path());
    window.invoke_select(0, false, false);
    for (width, height) in [(508., 268.), (600., 364.)] {
        window
            .window()
            .set_size(slint::LogicalSize::new(width, height));
        let mut right = 0.;
        for label in ["Clear selection", "Cancel", "Open"] {
            let button = ElementHandle::find_by_accessible_label(&window, label)
                .next()
                .unwrap();
            let position = button.absolute_position();
            assert!(position.x >= right);
            assert!(position.y >= height - 40.);
            assert!(position.y + button.size().height <= height);
            right = position.x + button.size().width;
        }
        assert!(right <= width);
    }
}

/// Swapping protocols and editing the host discard credentials, stale rows and local selections.
#[test]
fn network_navigation_is_scoped_to_the_current_destination() {
    use i_slint_backend_testing::ElementHandle;
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("song.mp3"), b"audio").unwrap();
    let (window, dialog) = picker(root.path());
    window.invoke_select(0, false, false);
    for legacy in ["System folder…", "System files…"] {
        assert!(
            ElementHandle::find_by_accessible_label(&window, legacy)
                .next()
                .is_none()
        );
    }
    click(&window, "Network");
    assert_eq!(window.get_count(), 0);
    assert!(dialog.borrow().listing.is_none());
    assert_eq!(window.get_rows().row_count(), 0);
    for scheme in ["SMB", "SMB3", "FTP", "FTPS", "SFTP"] {
        window.set_account("listener".into());
        window.set_password("fixture".into());
        click(&window, scheme);
        assert!(window.get_password().is_empty() && window.get_account().is_empty());
        assert_eq!(window.get_path(), format!("{}://", scheme.to_lowercase()));
    }
    window.set_account("listener".into());
    window.set_password("fixture".into());
    ElementHandle::find_by_accessible_label(&window, "Folder path")
        .next()
        .unwrap()
        .set_accessible_value("sftp://other/");
    assert!(window.get_password().is_empty() && window.get_account().is_empty());
    click(&window, "Connect");
    assert!(!window.get_busy());
    assert!(!window.get_error().is_empty());
    window.invoke_browse(root.path().to_str().unwrap().into());
    settle(&window, &dialog);
    assert_eq!(window.get_rows().row_count(), 1);
}

/// Remote file selection stays within one login. Add offers the menu, Play is a one-off preview.
#[test]
fn remote_selection_is_not_a_local_open_or_a_whole_folder_import() {
    let root = tempfile::tempdir().unwrap();
    let (window, dialog) = picker(root.path());
    let folder = Folder::parse("sftp://example.invalid/Music/", "user", "fixture").unwrap();
    show_listing(
        &window,
        &folder,
        &[("a.flac".into(), false), ("b.wav".into(), false)],
    );
    dialog.borrow_mut().listing = Some(folder);
    window.invoke_select(0, false, false);
    window.invoke_select(1, true, false);
    assert_eq!(window.get_count(), 2);
    assert!(
        matches!(dialog.borrow().open(&window, false, false), Ok(Request::Files(Folder::Remote(_), names)) if names.len() == 2)
    );
    window.invoke_preview();
    assert!(dialog.borrow().choice.is_none());
    click(&window, "Add");
    settle(&window, &dialog);
    assert!(dialog.borrow().offer);
    assert!(matches!(
        dialog.borrow_mut().choice.take(),
        Some(Choice::Network(_))
    ));
}

/// A cancelled dialog cannot retain a login or deliver an already running expansion.
#[test]
fn cancel_drops_private_drafts_and_late_results() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("song.mp3"), b"audio").unwrap();
    let (window, dialog) = picker(root.path());
    click(&window, "Open");
    window.set_account("listener".into());
    window.set_password("fixture".into());
    click(&window, "Cancel");
    settle(&window, &dialog);
    assert!(window.get_account().is_empty() && window.get_password().is_empty());
    assert!(dialog.borrow().choice.is_none());
    assert!(dialog.borrow().listing.is_none());
}

/// Resolve a plain host using only the explicitly selected protocol and browse before import.
#[test]
fn connect_accepts_hosts_and_share_paths_and_never_imports_a_server() {
    let root = tempfile::tempdir().unwrap();
    let (window, dialog) = picker(root.path());
    i_slint_backend_testing::ElementHandle::find_by_accessible_label(&window, "Folder path")
        .next()
        .unwrap()
        .set_accessible_value("192.0.2.122");
    assert_eq!(window.get_prefix(), "smb://");
    click(&window, "Network");
    for path in ["192.0.2.122", "192.0.2.122/Whatever", "nas:1445/Music/Disc"] {
        window.set_path(path.into());
        let Ok(Request::Connect(mut login)) = dialog.borrow().open(&window, false, false) else {
            panic!("expected a connect request");
        };
        let folder = login.connect(None).unwrap();
        assert_eq!(folder.address(), format!("smb://{path}/"));
    }
    for path in [
        "user@nas",
        "nas/../unsafe",
        "nas/IPC$",
        "nas:0",
        "http://host/",
        "nas//",
    ] {
        assert!(dialog.borrow().browse(&window, path).is_err());
    }
    click(&window, "SFTP");
    window.set_account("listener".into());
    window.set_password("fixture".into());
    let Ok(Request::Connect(login)) = dialog.borrow().browse(&window, "nas:2222") else {
        panic!("expected an SFTP login");
    };
    assert_eq!(login.address, "sftp://nas:2222");
}

/// Filter is local to the current folder. Hidden selections never become a whole-share import.
#[test]
fn open_imports_the_selected_network_folder_but_enter_browses_it() {
    let root = tempfile::tempdir().unwrap();
    let (window, dialog) = picker(root.path());
    let server = Folder::parse("smb://nas", "", "").unwrap();
    let entries = vec![("Album".into(), true), ("Muzică".into(), true)];
    show_listing(&window, &server, &entries);
    dialog.borrow_mut().listing = Some(server);
    dialog.borrow_mut().entries = entries;
    assert!(window.get_server());
    window.invoke_select(0, false, false);
    window.set_filter("ZICĂ".into());
    window.invoke_filter_rows(window.get_filter());
    assert_eq!(window.get_rows().row_count(), 1);
    assert_eq!(window.get_count(), 0);
    assert!(dialog.borrow().open(&window, false, false).is_err());
    window.invoke_select(0, false, false);
    let state = dialog.borrow();
    assert!(
        matches!(state.open(&window, false, false), Ok(Request::Expand(folder)) if folder.address()=="smb://nas/Muzică/")
    );
    assert!(
        matches!(state.open(&window, false, true), Ok(Request::Browse(folder)) if folder.address()=="smb://nas/Muzică/")
    );
}

/// Send real keyboard events after focusing the username with a pointer click.
#[test]
fn account_tab_moves_directly_to_the_password() {
    use slint::platform::{Key, WindowEvent};
    let root = tempfile::tempdir().unwrap();
    let (window, _) = picker(root.path());
    click(&window, "Network");
    let field = i_slint_backend_testing::ElementHandle::find_by_accessible_label(
        &window,
        "Network account",
    )
    .next()
    .unwrap();
    let position = field.absolute_position();
    let pointer = slint::LogicalPosition::new(position.x + 6., position.y + 8.);
    for event in ["move", "down", "up"] {
        crate::ui_tests::pointer(&window, pointer, event);
    }
    let keys: [slint::SharedString; 3] = ["u".into(), Key::Tab.into(), "p".into()];
    for text in keys {
        window
            .window()
            .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        window
            .window()
            .dispatch_event(WindowEvent::KeyReleased { text });
    }
    assert_eq!(window.get_account(), "u");
    assert_eq!(window.get_password(), "p");
}

/// Restore address and username without a connection or password, then explicitly forget both.
#[test]
fn network_form_remembers_only_confirmed_locations() {
    let root = tempfile::tempdir().unwrap();
    let profile = root.path().join("settings");
    let (window, dialog) = picker(root.path());
    dialog.borrow_mut().profile = Some(profile.clone());
    let login = Login {
        address: "smb://nas/music/".into(),
        account: "listener".into(),
        password: "private-fixture".into(),
        saved: false,
        remember: false,
    };
    login.commit(&profile, "smb://nas/music/").unwrap();
    Recent::navigate(&profile, "smb://nas/music/Disc/").unwrap();
    Recent::navigate(&profile, "smb://other/share/").unwrap();
    click(&window, "Network");
    settle(&window, &dialog);
    assert_eq!(window.get_path(), "smb://nas/music/Disc/");
    assert_eq!(window.get_account(), "listener");
    assert!(window.get_password().is_empty() && !window.get_saved());
    assert!(
        !std::fs::read_to_string(profile.join(history::FILE))
            .unwrap()
            .contains("private-fixture")
    );
    assert!(dialog.borrow().listing.is_none());
    click(&window, "Forget location");
    settle(&window, &dialog);
    assert!(Recent::load(&profile).unwrap().is_none());
    assert!(window.get_account().is_empty() && !window.get_saved());
    std::fs::write(
        profile.join(history::FILE),
        br#"["smb://bad@host/","user",true]"#,
    )
    .unwrap();
    assert!(Recent::load(&profile).is_err());
}

/// Stop after dispatch, including a race with a completed worker. The original listing stays usable.
#[test]
fn stop_scan_keeps_the_folder_open_for_a_large_retry() {
    let root = tempfile::tempdir().unwrap();
    let album = root.path().join("Album");
    std::fs::create_dir(&album).unwrap();
    for index in 0..1100 {
        std::fs::write(album.join(format!("{index:04}.flac")), b"fixture").unwrap();
    }
    let (window, dialog) = picker(root.path());
    click(&window, "Open");
    assert!(window.get_scanning());
    click(&window, "Stop scan");
    settle(&window, &dialog);
    assert!(window.window().is_visible());
    assert!(!window.get_scanning());
    assert!(dialog.borrow().choice.is_none());
    assert_eq!(window.get_rows().row_count(), 1);
    click(&window, "Open");
    settle(&window, &dialog);
    assert_eq!(window.get_found(), 1100);
    assert!(
        matches!(dialog.borrow().choice.as_ref(), Some(Choice::Folder(paths)) if paths.len() == 1100)
    );
}

/// Only a matching saved directory can supply playback credentials. Never match sibling prefixes.
#[test]
fn restored_playback_login_is_scoped() {
    let recent = Recent {
        address: "smb://nas/music/".into(),
        account: "listener".into(),
        saved: true,
    };
    assert!(recent.covers(Path::new("smb://nas/music/album/song.flac")));
    for other in [
        "smb://nas/music2/song.flac",
        "smb://other/music/song.flac",
        "smb3://nas/music/song.flac",
        "smb://nas:1445/music/song.flac",
    ] {
        assert!(!recent.covers(Path::new(other)));
    }
    let fallback =
        Recent::for_track(Some(recent), Path::new("smb://other/music/song.flac")).unwrap();
    assert_eq!(fallback.address, "smb://other/music/");
    assert!(!fallback.saved && fallback.account.is_empty());
}

/// Network stays above Jellyfin at minimum size and each shortcut uses its own login.
#[test]
fn jellyfin_and_network_shortcuts_are_independent() {
    use i_slint_backend_testing::{AccessibleRole, ElementHandle};
    let root = tempfile::tempdir().unwrap();
    let (window, dialog) = picker(root.path());
    let profile = root.path().join("settings");
    dialog.borrow_mut().profile = Some(profile.clone());
    window
        .window()
        .set_size(slint::LogicalSize::new(508., 268.));
    let network = ElementHandle::find_by_accessible_label(&window, "Network")
        .next()
        .unwrap();
    let service = ElementHandle::find_by_accessible_label(&window, "Jellyfin")
        .next()
        .unwrap();
    assert_eq!(network.absolute_position().x, service.absolute_position().x);
    assert_eq!(network.size(), service.size());
    assert!(network.size().height > 0.);
    assert!(network.absolute_position().y + network.size().height < service.absolute_position().y);
    assert!(service.absolute_position().y + service.size().height <= 268.);

    for (address, shortcut, other, fallback) in [
        ("smb://nas/music/", "Network", "Jellyfin", "jellyfin://"),
        ("jellyfin+http://nas:80/", "Jellyfin", "Network", "smb://"),
    ] {
        let login = Login {
            address: address.into(),
            account: "listener".into(),
            password: "fixture".into(),
            saved: false,
            remember: false,
        };
        login.commit(&profile, address).unwrap();
        click(&window, shortcut);
        settle(&window, &dialog);
        assert_eq!(window.get_path(), address);
        assert_eq!(window.get_account(), "listener");
        assert!(window.get_recent());
        window.set_password("draft".into());
        click(&window, other);
        settle(&window, &dialog);
        assert_eq!(window.get_path(), fallback);
        assert!(window.get_account().is_empty() && window.get_password().is_empty());
        assert!(!window.get_recent() && !window.get_saved());
        assert_eq!(window.get_jellyfin(), other == "Jellyfin");
        // The text child of each button has the same accessible label as its parent.
        let buttons = |label| {
            ElementHandle::find_by_accessible_label(&window, label)
                .filter(|item| item.accessible_role() == Some(AccessibleRole::Button))
                .count()
        };
        for protocol in ["SMB", "SFTP", "SMB3", "FTP", "FTPS"] {
            assert_eq!(buttons(protocol), usize::from(other == "Network"));
        }
        assert_eq!(buttons("Jellyfin"), 1);
    }
    click(&window, "Jellyfin");
    settle(&window, &dialog);
    click(&window, "Forget location");
    settle(&window, &dialog);
    assert_eq!(window.get_path(), "jellyfin://");
    assert!(Recent::load(&profile).unwrap().is_none());
}

/// HTTP requires an explicit switch and duplicate labels keep distinct playable references.
#[test]
fn jellyfin_transport_and_selection() {
    let root = tempfile::tempdir().unwrap();
    let (window, dialog) = picker(root.path());
    click(&window, "Jellyfin");
    assert_eq!(window.get_prefix(), "jellyfin://");
    window.set_account("listener".into());
    window.set_password("fixture".into());
    click(&window, "HTTP");
    assert_eq!(window.get_prefix(), "jellyfin+http://");
    assert!(window.get_account().is_empty() && window.get_password().is_empty());
    window.set_account("listener".into());
    window.set_password("fixture".into());
    let Ok(Request::Connect(login)) = dialog.borrow().browse(&window, "nas:8096") else {
        panic!("expected an explicit HTTP login");
    };
    assert_eq!(login.address, "jellyfin+http://nas:8096");
    let Ok(Request::Connect(pasted)) = dialog.borrow().browse(&window, "http://nas:8096/") else {
        panic!("expected a pasted HTTP origin");
    };
    assert_eq!(pasted.address, login.address);
    assert_eq!(
        jellyfin_origin("jellyfin://", "https://nas/").unwrap(),
        "jellyfin://nas"
    );
    assert!(jellyfin_origin("jellyfin://", "http://nas/").is_err());
    assert!(jellyfin_origin("jellyfin://", "https://nas/redirect").is_err());
    click(&window, "HTTPS");
    assert!(window.get_password().is_empty());

    let address = "jellyfin://nas/Music [11111111111111111111111111111111]/";
    let folder = Folder::parse(address, "listener", "fixture").unwrap();
    let entries = vec![
        (
            "Muzică [22222222222222222222222222222222].wav".into(),
            false,
        ),
        (
            "Muzică [33333333333333333333333333333333].wav".into(),
            false,
        ),
    ];
    show_listing(&window, &folder, &entries);
    dialog.borrow_mut().listing = Some(folder);
    dialog.borrow_mut().entries = entries.clone();
    window.invoke_filter_rows("muzică".into());
    assert_eq!(window.get_rows().row_count(), 2);
    assert_eq!(window.get_rows().row_data(1).unwrap().label, "Muzică");
    window.invoke_select(1, false, false);
    let Ok(Request::Files(_, names)) = dialog.borrow().open(&window, false, false) else {
        panic!("expected a track selection");
    };
    assert_eq!(names, [entries[1].0.clone()]);
}

/// A port edit replaces the old destination, invalidates credentials and preserves the host.
#[test]
fn jellyfin_custom_port() {
    use i_slint_backend_testing::ElementHandle;
    let root = tempfile::tempdir().unwrap();
    let (window, dialog) = picker(root.path());
    click(&window, "Jellyfin");
    click(&window, "HTTP");
    let address = ElementHandle::find_by_accessible_label(&window, "Folder path")
        .next()
        .unwrap();
    address.set_accessible_value("http://nas:8096/");
    window.set_account("listener".into());
    window.set_saved(true);
    window.set_password("fixture".into());
    let port = ElementHandle::find_by_accessible_label(&window, "Jellyfin port")
        .next()
        .unwrap();
    port.set_accessible_value("80");
    assert!(!window.get_saved() && window.get_password().is_empty());
    assert_eq!(window.get_path(), "http://nas/");
    window.set_password("fixture".into());
    let Ok(Request::Connect(login)) = dialog.borrow().open(&window, false, false) else {
        panic!("expected an HTTP login on port 80");
    };
    assert_eq!(login.address, "jellyfin+http://nas:80");

    for invalid in ["0", "65536", "80/other", "80@other", "-1"] {
        port.set_accessible_value(invalid);
        window.set_password("fixture".into());
        assert!(dialog.borrow().open(&window, false, false).is_err());
    }
    address.set_accessible_value("nas:8088");
    assert!(window.get_port().is_empty());
    assert_eq!(port_hint("jellyfin+http://", "nas:8088"), "8088");
    assert_eq!(port_hint("jellyfin+http://", "nas"), "80");
    assert_eq!(port_hint("jellyfin+http://", "http://nas"), "80");
    assert_eq!(port_hint("jellyfin://", "nas"), "443");
    assert_eq!(
        with_jellyfin_port("jellyfin://nas/Music/".into(), "8443").unwrap(),
        "jellyfin://nas:8443/Music/"
    );
    assert!(with_jellyfin_port("jellyfin://user:pass@nas".into(), "443").is_err());
}

/// Bare names, picker prefixes and web origins must produce the same explicit port.
#[test]
fn jellyfin_blank_port_uses_web_defaults() {
    let root = tempfile::tempdir().unwrap();
    let (window, dialog) = picker(root.path());
    click(&window, "Jellyfin");
    for (transport, prefix, port) in [("HTTPS", "jellyfin", 443), ("HTTP", "jellyfin+http", 80)] {
        click(&window, transport);
        window.set_account("listener".into());
        window.set_password("fixture".into());
        assert!(window.get_port().is_empty());
        for address in [
            "nas".to_owned(),
            format!("{prefix}://nas"),
            format!("{}://nas/", transport.to_lowercase()),
        ] {
            let Ok(Request::Connect(login)) = dialog.borrow().browse(&window, &address) else {
                panic!("expected a validated server");
            };
            assert_eq!(login.address, format!("{prefix}://nas:{port}"));
        }
    }
}

/// A password saved before web defaults must never follow a change of destination.
#[test]
fn jellyfin_legacy_login_requires_confirmation_on_original_port() {
    let root = tempfile::tempdir().unwrap();
    crate::profile_storage::write(
        root.path(),
        history::FILE,
        br#"["jellyfin://nas/","listener",true]"#,
    )
    .unwrap();
    let login = Recent::load_for_picker(root.path()).unwrap().unwrap();
    assert_eq!(login.address, "jellyfin://nas:8920/");
    assert!(!login.saved);
    assert!(Recent::load(root.path()).unwrap().unwrap().saved);
    assert_eq!(
        history::legacy_jellyfin_address("jellyfin+http://nas/Music/").as_deref(),
        Some("jellyfin+http://nas:8096/Music/")
    );
    assert!(history::legacy_jellyfin_address("jellyfin://nas:443/").is_none());
}

/// Service login shows an origin and never silently promotes an old folder credential.
#[test]
fn jellyfin_login_hides_saved_item_ids() {
    let root = tempfile::tempdir().unwrap();
    let folder = "jellyfin://nas:443/Music [11111111111111111111111111111111]/";
    let bytes = serde_json::to_vec(&(folder, "listener", true)).unwrap();
    crate::profile_storage::write(root.path(), history::FILE, &bytes).unwrap();
    let login = Recent::load_for_picker(root.path()).unwrap().unwrap();
    assert_eq!(login.address, "jellyfin://nas:443/");
    assert!(!login.saved);
    assert!(login.covers(Path::new(folder)));
    assert!(!login.covers(Path::new("jellyfin://nas:8443/song.wav")));
    let fallback = Recent::for_track(None, Path::new(&format!("{folder}song.wav"))).unwrap();
    assert_eq!(fallback.address, login.address);
}
