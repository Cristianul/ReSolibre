//! Ephemeral peer for tools/check_android_remote.py. The harness owns a private ADB forward.
use resolibre_link::{
    Action, Browse, Endpoint, PAGE, RGB, Row, ServicePage, ServiceRow, State, artwork,
};
use std::io::{BufRead, Write};
use std::time::{Duration, Instant};

/// Exercise a distant row, changing track revisions and native Android media commands.
#[test]
#[ignore = "requires the disposable Reso Android AVD harness"]
fn android_controls() {
    assert_eq!(std::env::var("RESOLIBRE_TEST_ROLE").as_deref(), Ok("avd"));
    let mut pc = Endpoint::new(false, "Media Lab");
    pc.add("127.0.0.1").unwrap();
    pc.open("127.0.0.1").unwrap();
    let mut state = State {
        service: Some(ServicePage {
            page: 1,
            heading: "Albums".into(),
            libraries: vec!["Music".into()],
            library: 0,
            section: 1,
            offset: 0,
            total: 1,
            busy: false,
            failed: false,
            back: false,
            rows: vec![ServiceRow {
                title: "Test album".into(),
                detail: "Artist".into(),
                seconds: 0,
                playable: false,
                collection: true,
            }],
        }),
        index: Some(1234),
        total: 1450,
        revision: 1,
        catalog: 2,
        title: "Native Test".into(),
        artist: "Test artist".into(),
        duration: 200,
        position: 32,
        playing: false,
        cover: Some(artwork(&vec![128; RGB]).unwrap().into()),
        ..Default::default()
    };
    let deadline = Instant::now() + Duration::from_secs(180);
    let mut approved = false;
    while Instant::now() < deadline {
        let status = pc.view().0;
        if !approved && status.starts_with("Compare ") {
            // The one-time value stays in an anonymous pipe to the test driver.
            println!("{status}");
            std::io::stdout().flush().unwrap();
            let reply = std::io::stdin().lock().lines().next().unwrap().unwrap();
            assert!(reply == "matched");
            pc.link.confirm(&status);
            approved = true;
        }
        let first = pc.link.offset().min(state.total as usize);
        state.first = first as u32;
        state.queue = (first..(first + PAGE).min(state.total as usize))
            .map(|index| Row {
                title: format!("Remote song {index}"),
                duration: 200,
            })
            .collect();
        if let Some(action) = pc.link.update(state.clone()) {
            match action {
                Action::Service {
                    page: 1,
                    intent: Browse::Add,
                } => {
                    state.service.as_mut().unwrap().page = 3;
                }
                Action::Service {
                    page: 3,
                    intent: Browse::Activate(0),
                } => {
                    let page = state.service.as_mut().unwrap();
                    page.page = 2;
                    page.heading = "Test album".into();
                    page.back = true;
                    page.rows[0].title = "Test stream".into();
                    page.rows[0].playable = true;
                    page.rows[0].collection = false;
                }
                Action::Service {
                    page: 2,
                    intent: Browse::Activate(0),
                } => {
                    state.title = "Test stream".into();
                    state.playing = true;
                    state.revision += 1;
                }
                Action::Play(active) => state.playing = active,
                Action::Next | Action::Previous => {
                    let step = if matches!(action, Action::Next) {
                        1
                    } else {
                        -1
                    };
                    let index = state.index.unwrap().saturating_add_signed(step);
                    state.index = Some(index);
                    state.title = format!("Remote song {index}");
                    state.revision += 1;
                    state.position = 0;
                }
                Action::Seek(seconds) => state.position = seconds,
                _ => panic!("unexpected command"),
            }
            println!("accepted {action:?}");
        }
        if approved && status == "Connection closed" {
            return;
        }
        std::thread::sleep(Duration::from_millis(32));
    }
    panic!("Android test peer timeout");
}
