//! Ephemeral peer for tools/check_android_remote.py. The harness owns a private ADB forward.
use resolibre_link::{Action, Endpoint, PAGE, RGB, Row, State, artwork};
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
