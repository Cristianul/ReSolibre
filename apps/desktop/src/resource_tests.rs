//! Explicit Linux resource probe using owned generated music, silent output and production hosts.

use crate::*;
use resolibre_audio::session::AnalysisStatus;
use slint::ComponentHandle;
use std::{
    fs,
    io::Write,
    time::{Duration, Instant},
};

/// Generates two minutes of bounded stereo PCM without retaining an entire recording in RAM.
fn write_music(directory: &std::path::Path) -> std::path::PathBuf {
    let path = directory.join("generated.wav");
    let rate = 44_100_u32;
    let data_bytes = rate * 120 * 4;
    let mut file = fs::File::create(&path).unwrap();
    file.write_all(b"RIFF").unwrap();
    file.write_all(&(36 + data_bytes).to_le_bytes()).unwrap();
    file.write_all(b"WAVEfmt \x10\0\0\0\x01\0\x02\0").unwrap();
    file.write_all(&rate.to_le_bytes()).unwrap();
    file.write_all(&(rate * 4).to_le_bytes()).unwrap();
    file.write_all(b"\x04\0\x10\0data").unwrap();
    file.write_all(&data_bytes.to_le_bytes()).unwrap();
    let mut second = Vec::with_capacity(rate as usize * 4);
    for frame in 0..rate {
        let time = f64::from(frame) / f64::from(rate);
        let envelope = if frame % (rate / 2) < rate / 20 {
            0.8
        } else {
            0.1
        };
        let sample = (envelope * 4000.0 * (time * 440.0 * std::f64::consts::TAU).sin()) as i16;
        second.extend_from_slice(&sample.to_le_bytes());
        second.extend_from_slice(&sample.to_le_bytes());
    }
    for _ in 0..120 {
        file.write_all(&second).unwrap();
    }
    path
}

/// Reads resident memory by allocation kind, with no paths, tags or raw native diagnostics in reports.
fn report(phase: &str, started: Instant) {
    let rollup = fs::read_to_string("/proc/self/smaps_rollup").unwrap();
    let value = |name: &str| -> u64 {
        rollup
            .lines()
            .find_map(|line| line.strip_prefix(name))
            .and_then(|line| line.split_whitespace().next())
            .unwrap()
            .parse()
            .unwrap()
    };
    let status = fs::read_to_string("/proc/self/status").unwrap();
    let high_water = status
        .lines()
        .find_map(|line| line.strip_prefix("VmHWM:"))
        .and_then(|line| line.split_whitespace().next())
        .unwrap();
    let stat = fs::read_to_string("/proc/self/stat").unwrap();
    let fields: Vec<_> = stat
        .rsplit_once(')')
        .unwrap()
        .1
        .split_whitespace()
        .collect();
    let ticks = fields[11].parse::<u64>().unwrap() + fields[12].parse::<u64>().unwrap();
    println!(
        "RESOURCE phase={phase} elapsed={:.2} rss_kib={} pss_kib={} anonymous_kib={} private_dirty_kib={} hwm_kib={high_water} cpu_ticks={ticks}",
        started.elapsed().as_secs_f64(),
        value("Rss:"),
        value("Pss:"),
        value("Anonymous:"),
        value("Private_Dirty:")
    );
    let maps = fs::read_to_string("/proc/self/smaps").unwrap();
    let mut category = 0;
    let mut resident = [0_u64; 5];
    for line in maps.lines() {
        if line
            .split_whitespace()
            .next()
            .is_some_and(|first| first.contains('-'))
        {
            category = if line.contains("libLLVM")
                || line.contains("libgallium")
                || line.contains("radeonsi")
            {
                0
            } else if line.contains("libmpv") || line.contains("libav") || line.contains("libsw") {
                1
            } else if line.contains("resolibre_desktop") {
                2
            } else if line.split_whitespace().count() < 6
                || line.contains("[heap]")
                || line.contains("[stack")
            {
                3
            } else {
                4
            };
        } else if let Some(rss) = line.strip_prefix("Rss:") {
            resident[category] += rss
                .split_whitespace()
                .next()
                .unwrap()
                .parse::<u64>()
                .unwrap();
        }
    }
    println!(
        "RESOURCE_MAP phase={phase} graphics_kib={} audio_libraries_kib={} executable_kib={} heap_anonymous_kib={} other_kib={}",
        resident[0], resident[1], resident[2], resident[3], resident[4]
    );
}

/// Measures the actual hosts/session at each workload; results exclude compositor/GPU allocations and child processes.
#[test]
#[ignore = "Linux /proc, native display and generated music; run alone with MALLOC_MMAP_THRESHOLD_=65536"]
fn native_resource_probe() {
    window_snap::select_x11().unwrap();
    let directory =
        std::env::temp_dir().join(format!("resolibre-resources-{}", std::process::id()));
    fs::create_dir(&directory).unwrap();
    let source = write_music(&directory);
    let source_size = fs::metadata(&source).unwrap().len();
    let started = Instant::now();
    report("before_ui", started);
    let main = PlayerWindow::new().unwrap();
    main.set_reduced_motion(true);
    main.set_eq_expanded(false);
    let session =
        Session::start_with_analysis_cache(AudioOutput::Silent, Some(directory.join("cache")))
            .unwrap();
    let controller = Rc::new(RefCell::new(presentation::Controller::new(session)));
    presentation::connect(&main, &controller);
    main.set_reduced_motion(true);
    let group = window_group::SharedGroup::default();
    let library = playlist_window::connect(&main, Default::default(), group.clone());
    let analysis = analysis_window::connect(&main, &controller, group);
    main.show().unwrap();
    let weak = main.as_weak();
    let timer = slint::Timer::default();
    let mut phase = 0;
    let mut phase_started = Instant::now();
    let mut samples = 0;
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(100),
        move || {
            let main = weak.upgrade().unwrap();
            controller.borrow_mut().refresh(&main);
            library.borrow().refresh(&main);
            let snapshot = controller.borrow().snapshot();
            analysis.borrow_mut().refresh(&snapshot);
            samples += 1;
            let labels = [
                "player",
                "equalizer",
                "library",
                "playing_analysis",
                "diagnostics",
                "mix",
                "stopped",
                "minimized",
            ];
            if samples % 10 == 0 {
                report(labels[phase], started);
            }
            let seconds = match phase {
                3 | 4 => 12,
                5 => 7,
                _ => 4,
            };
            if phase_started.elapsed() < Duration::from_secs(seconds) {
                return;
            }
            report(labels[phase], started);
            match phase {
                0 => {
                    main.invoke_toggle_equalizer();
                }
                1 => {
                    library.borrow_mut().show(&main, &library).unwrap();
                }
                2 => {
                    controller
                        .borrow_mut()
                        .submit(&main, Command::Open(vec![source.clone(), source.clone()]));
                }
                3 => {
                    main.invoke_open_analysis();
                }
                4 => {
                    println!(
                        "RESOURCE_STATUS completed={}",
                        matches!(snapshot.analysis, AnalysisStatus::Complete(_))
                    );
                    controller.borrow_mut().submit(&main, Command::SetMix(true));
                    controller.borrow_mut().submit(
                        &main,
                        Command::Seek {
                            generation: snapshot.generation,
                            seconds: 106.0,
                        },
                    );
                }
                5 => {
                    println!(
                        "RESOURCE_STATUS overlap={}",
                        snapshot.audible_next.is_some()
                    );
                    controller.borrow_mut().submit(&main, Command::Stop);
                    analysis.borrow_mut().close();
                }
                6 => {
                    main.window().set_minimized(true);
                }
                _ => {
                    controller.borrow_mut().close();
                    library.borrow_mut().close();
                    slint::quit_event_loop().unwrap();
                }
            }
            phase += 1;
            samples = 0;
            phase_started = Instant::now();
        },
    );
    slint::run_event_loop_until_quit().unwrap();
    drop(timer);
    assert_eq!(
        fs::metadata(directory.join("generated.wav")).unwrap().len(),
        source_size
    );
    // The controller/worker drops before its private cache/fixtures are removed.
    drop(main);
    fs::remove_dir_all(directory).unwrap();
}
