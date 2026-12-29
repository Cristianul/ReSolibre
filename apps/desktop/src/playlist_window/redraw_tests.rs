//! Native Windows regression for simultaneous library and player frames.

use super::*;
use slint::winit_030::WinitWindowAccessor;
use std::time::{Duration, Instant};

/// Count completed renderer passes independently of property and timer updates.
fn frames(window: &slint::Window) -> Rc<Cell<u32>> {
    let count = Rc::new(Cell::new(0));
    let observed = count.clone();
    window
        .set_rendering_notifier(move |state, _| {
            if matches!(state, slint::RenderingState::AfterRendering) {
                observed.set(observed.get() + 1);
            }
        })
        .unwrap();
    count
}

/// Keep the library ready to paint on every dispatch pass, even on a fast GPU.
fn request_library_frame(library: &PlaylistWindow) {
    library
        .window()
        .with_winit_window(|native| native.request_redraw());
    // Simulate a frame that takes longer than the test timer interval.
    std::thread::sleep(Duration::from_millis(3));
}

/// Both windows must render under continuous paint pressure, including after a remap.
#[test]
#[ignore = "requires an interactive Windows desktop"]
fn animated_library_keeps_player_rendering() {
    let windows = crate::window_group::SharedGroup::default();
    crate::window_group::select_backend(&windows).unwrap();
    let main = PlayerWindow::new().unwrap();
    let host = connect(&main, Default::default(), windows);
    main.show().unwrap();
    host.borrow_mut().show(&main, &host).unwrap();

    let player = frames(main.window());
    let view = host.borrow().window.as_ref().unwrap().clone_strong();
    let library = frames(view.window());
    let samples = Rc::new(RefCell::new(Vec::new()));
    let results = samples.clone();
    let weak = main.as_weak();
    let timer = slint::Timer::default();
    let mut started = Instant::now();

    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(2),
        move || {
            let main = weak.upgrade().unwrap();
            main.window().request_redraw();
            if host.borrow().visible {
                request_library_frame(&view);
            }
            if started.elapsed() < Duration::from_secs(1) {
                return;
            }

            started = Instant::now();
            let mut results = results.borrow_mut();
            results.push((player.replace(0), library.replace(0)));
            match results.len() {
                // Let both native windows map before giving the library focus.
                1 => crate::window_snap::present(view.window()),
                3 => host.borrow_mut().hide(&main).unwrap(),
                4 => host.borrow_mut().show(&main, &host).unwrap(),
                6 => slint::quit_event_loop().unwrap(),
                _ => {}
            }
        },
    );
    slint::run_event_loop().unwrap();
    timer.stop();

    let samples = samples.borrow();
    assert_eq!(samples.len(), 6);
    for &(player, _) in &samples[1..] {
        assert!(player >= 4, "player stalled: {samples:?}");
    }
    for index in [1, 2, 4, 5] {
        assert!(samples[index].1 >= 4, "library stalled: {samples:?}");
    }
    assert!(
        samples[3].1 <= 1,
        "hidden library kept rendering: {samples:?}"
    );
}
