//! One bounded bridge between the displayed session and native media clients.
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as platform;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as platform;

use crate::PlayerWindow;
use async_channel::{Receiver, Sender};
use resolibre_audio::metadata::{COVER_SIDE, Cover, MediaTags};
use resolibre_audio::session::{Command, Snapshot};
use resolibre_core::queue::{QueueAction, RepeatMode};
use resolibre_core::session::SessionState;
#[cfg(target_os = "linux")]
use resolibre_core::session::Volume;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Track {
    generation: u64,
    id: u64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Action {
    Toggle,
    Play,
    Pause,
    Stop,
    Next,
    Previous,
    Seek(Track, i64, bool),
    #[cfg(target_os = "linux")]
    Volume(f64),
    Shuffle(bool),
    Repeat(RepeatMode),
    #[cfg(target_os = "linux")]
    Show,
    ToggleWindow,
    Exit,
}

impl Action {
    /// Converts only playback requests. Window actions stay on the desktop thread.
    fn command(self) -> Option<Command> {
        Some(match self {
            Self::Toggle => Command::TogglePause,
            Self::Play => Command::SetPlaying(true),
            Self::Pause => Command::SetPlaying(false),
            Self::Stop => Command::Stop,
            Self::Next => Command::Next,
            Self::Previous => Command::Previous,
            Self::Seek(track, micros, relative) => Command::MediaSeek {
                generation: track.generation,
                id: track.id,
                seconds: micros as f64 / 1e6,
                relative,
            },
            #[cfg(target_os = "linux")]
            Self::Volume(value) => Command::Volume(Volume::from_percent(value * 100.0)?),
            Self::Shuffle(value) => Command::Queue(QueueAction::SetShuffle(value)),
            Self::Repeat(mode) => Command::Queue(QueueAction::SetRepeat(mode)),
            _ => return None,
        })
    }
}

/// A projection with no source paths, searches, decoder handles or queue contents.
#[derive(Clone, Default)]
struct Frame {
    track: Option<Track>,
    tags: Option<Arc<MediaTags>>,
    cover: Option<Arc<Cover>>,
    position: i64,
    duration: i64,
    playing: bool,
    paused: bool,
    seekable: bool,
    playable: bool,
    previous: bool,
    next: bool,
    volume: f64,
    shuffle: bool,
    repeat: RepeatMode,
}

impl Frame {
    /// Follows the incoming MIX timeline only once the player displays it.
    fn capture(state: &Snapshot, share: bool) -> Self {
        let incoming = state.audible_next.filter(|_| state.display_next);
        let (index, position, duration, seekable, tags, cover) = match incoming {
            Some(next) => (
                Some(next.index),
                Some(next.position),
                Some(next.duration),
                next.seekable,
                &state.next_tags,
                &state.next_cover,
            ),
            None => (
                state.current,
                state.position,
                state.duration,
                state.seekable,
                &state.tags,
                &state.cover,
            ),
        };
        let track = state.media_track_id().map(|id| Track {
            generation: state.generation,
            id,
        });
        let duration = micros(duration);
        // An imported selection can already have tags before playback and after Stop.
        let remote_selection = index
            .and_then(|i| state.saved.paths.get(i))
            .is_some_and(|path| resolibre_audio::network::is_remote(path));
        let publish = track.is_some() && share && !state.network && !remote_selection;
        Self {
            track,
            tags: publish.then(|| tags.clone()),
            cover: if publish { cover.clone() } else { None },
            position: micros(position).min(duration),
            duration,
            playing: state.state == SessionState::Playing,
            paused: state.state == SessionState::Paused,
            seekable: track.is_some() && seekable && duration > 0,
            playable: state.network || !state.tracks.is_empty(),
            previous: state.can_previous,
            next: state.can_next,
            volume: state.volume.percent() / 100.0,
            shuffle: state.shuffle,
            repeat: state.repeat,
        }
    }

    /// Avoids scanning or re-encoding unchanged RGBA pixels on timer ticks.
    fn same_cover(&self, other: &Self) -> bool {
        match (&self.cover, &other.cover) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        }
    }

    /// Only track identity, metadata and duration affect the published media item.
    fn same_item(&self, other: &Self) -> bool {
        self.track == other.track
            && self.tags == other.tags
            && self.duration == other.duration
            && self.same_cover(other)
    }

    /// Compares controls separately from the advancing clock.
    fn same_controls(&self, other: &Self) -> bool {
        self.playing == other.playing
            && self.paused == other.paused
            && self.seekable == other.seekable
            && self.playable == other.playable
            && self.previous == other.previous
            && self.next == other.next
            && self.volume == other.volume
            && self.shuffle == other.shuffle
            && self.repeat == other.repeat
    }

    /// Provides a generic identity when tags are absent or publication is disabled.
    fn title(&self) -> &str {
        self.tags
            .as_ref()
            .map(|tags| tags.title.as_str())
            .filter(|title| !title.is_empty())
            .unwrap_or("ReSolibre")
    }
}

/// Bounds timestamps before converting to microseconds and Windows 100 ns units.
fn micros(seconds: Option<f64>) -> i64 {
    seconds
        .filter(|v| v.is_finite() && *v > 0.0)
        .map_or(0, |v| (v * 1e6) as i64)
        .min(i64::MAX / 10)
}

/// Encodes the validated thumbnail off the presentation thread, without embedded source metadata.
fn artwork(cover: &Cover) -> Option<Vec<u8>> {
    if cover.rgba.len() != COVER_SIDE as usize * COVER_SIDE as usize * 4 {
        return None;
    }
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, COVER_SIDE, COVER_SIDE);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    let mut writer = encoder.write_header().ok()?;
    writer.write_image_data(&cover.rgba).ok()?;
    writer.finish().ok()?;
    Some(bytes)
}

pub(crate) struct Bridge {
    native: platform::Native,
    ready: Arc<AtomicBool>,
    actions: Receiver<Action>,
    frames: Sender<Frame>,
    last: Option<Frame>,
    sent: Instant,
}

impl Bridge {
    /// Starts optional adapters only after restoration and native window creation.
    pub fn start(window: &PlayerWindow) -> Self {
        let (send, actions) = async_channel::bounded(32);
        let (frames, receive) = async_channel::bounded(1);
        let ready = Arc::new(AtomicBool::new(false));
        let native = platform::Native::start(window, send, receive, ready.clone());
        Self {
            native,
            ready,
            actions,
            frames,
            last: None,
            sent: Instant::now(),
        }
    }

    /// Stop accepting controls and wake the worker without blocking the closing UI.
    pub fn shutdown(&self) {
        self.frames.close();
        self.actions.close();
    }

    /// Coalesces time updates and limits external work per UI tick.
    pub fn refresh(
        &mut self,
        window: &PlayerWindow,
        controller: &std::rc::Rc<std::cell::RefCell<crate::presentation::Controller>>,
    ) {
        let frame = Frame::capture(&controller.borrow().snapshot(), window.get_share_media());
        self.native.refresh(&frame, &self.ready);
        let ready = self.ready.load(Ordering::Acquire);
        window.set_tray_ready(ready);
        if window.get_in_tray() && !ready {
            window.invoke_set_hidden(false);
        }
        if self.last.as_ref().is_none_or(|old| {
            !frame.same_item(old)
                || !frame.same_controls(old)
                || (frame.position != old.position
                    && (self.sent.elapsed() >= Duration::from_millis(250)
                        || frame.position.abs_diff(old.position) > 500_000))
        }) {
            let _ = self.frames.force_send(frame.clone());
            self.last = Some(frame);
            self.sent = Instant::now();
        }
        for _ in 0..8 {
            let Ok(action) = self.actions.try_recv() else {
                break;
            };
            match action {
                Action::Exit => {
                    window.invoke_exit_player();
                    break;
                }
                #[cfg(target_os = "linux")]
                Action::Show => window.invoke_set_hidden(false),
                Action::ToggleWindow => window.invoke_set_hidden(!window.get_in_tray() && ready),
                _ => {
                    if let Some(command) = action.command() {
                        controller.borrow_mut().submit(window, command);
                    }
                }
            }
        }
    }
}

impl Drop for Bridge {
    /// Wake the worker before joining it, even when no track is loaded.
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests;

/// X hides only with a working tray. Explicit Exit always uses normal session cleanup.
pub(crate) fn connect_visibility(
    window: &PlayerWindow,
    playlist: std::rc::Rc<std::cell::RefCell<crate::playlist_window::PlaylistHost>>,
    themes: std::rc::Rc<std::cell::RefCell<crate::themes::ThemeChooser>>,
    analysis: std::rc::Rc<std::cell::RefCell<crate::analysis_window::AnalysisHost>>,
) {
    use slint::ComponentHandle;
    let weak = window.as_weak();
    window.window().on_close_requested(move || {
        if let Some(main) = weak.upgrade() {
            if main.get_close_to_tray() && main.get_tray_ready() && !main.get_closing() {
                main.invoke_set_hidden(true);
            } else {
                main.invoke_exit_player();
            }
        }
        slint::CloseRequestResponse::KeepWindowShown
    });
    let weak = window.as_weak();
    let mut restore_themes = false;
    let mut restore_analysis = false;
    window.on_set_hidden(move |hide| {
        let Some(main) = weak.upgrade() else {
            return;
        };
        if hide && (!main.get_tray_ready() || main.get_in_tray()) {
            return;
        }
        if hide {
            if let Err(message) = playlist.borrow_mut().suspend(&main) {
                main.set_playlist_error(message.into());
                return;
            }
            main.set_app_menu_open(false);
            restore_themes = suspend_surface(themes.borrow().surface());
            restore_analysis = suspend_surface(analysis.borrow().surface());
            if hide_main(&main) {
                main.set_in_tray(true);
                return;
            }
            eprintln!("warn: cannot hide player in tray");
        }
        #[cfg(windows)]
        {
            use slint::winit_030::WinitWindowAccessor;
            main.window()
                .with_winit_window(|native| native.set_visible(true));
        }
        crate::window_snap::present(main.window());
        main.set_in_tray(false);
        if main.get_playlist_requested()
            && let Err(message) = playlist.borrow_mut().show(&main, &playlist)
        {
            main.set_playlist_error(message.into());
        }
        if restore_themes && let Some(view) = themes.borrow().surface() {
            crate::window_snap::present(view);
        }
        if restore_analysis && let Some(view) = analysis.borrow().surface() {
            crate::window_snap::present(view);
        }
        restore_themes = false;
        restore_analysis = false;
    });
}

/// Only surfaces that were actually visible should reappear with the player.
fn suspend_surface(surface: Option<&slint::Window>) -> bool {
    let Some(view) = surface.filter(|view| view.is_visible()) else {
        return false;
    };
    if view.hide().is_err() {
        eprintln!("warn: cannot hide auxiliary window");
        return false;
    }
    true
}

/// Keep the HWND alive for taskbar messages while hidden. Wayland needs a Slint unmap.
fn hide_main(main: &PlayerWindow) -> bool {
    use slint::ComponentHandle;
    #[cfg(windows)]
    {
        use slint::winit_030::WinitWindowAccessor;
        if main
            .window()
            .with_winit_window(|native| native.set_visible(false))
            .is_some()
        {
            return true;
        }
    }
    main.hide().is_ok()
}

/// Downsample the single bundled brand asset once for native 32 px notification icons.
fn tray_logo() -> Option<Vec<u8>> {
    let file = std::io::Cursor::new(include_bytes!("../../ui/assets/resolibre.png"));
    let mut reader = png::Decoder::new(file).read_info().ok()?;
    let mut pixels = vec![0; 256 * 256 * 4];
    let image = reader.next_frame(&mut pixels).ok()?;
    if (image.width, image.height, image.color_type, image.bit_depth)
        != (256, 256, png::ColorType::Rgba, png::BitDepth::Eight)
    {
        return None;
    }
    let mut icon = Vec::with_capacity(32 * 32 * 4);
    for y in (4..256).step_by(8) {
        for x in (4..256).step_by(8) {
            let start = (y * 256 + x) * 4;
            icon.extend_from_slice(&pixels[start..start + 4]);
        }
    }
    Some(icon)
}

/// Shared menu order and actions across desktop hosts.
fn tray_actions(playing: bool) -> [(&'static str, Action); 6] {
    [
        ("Show / Hide", Action::ToggleWindow),
        ("Previous", Action::Previous),
        (if playing { "Pause" } else { "Play" }, Action::Toggle),
        ("Next", Action::Next),
        ("Stop", Action::Stop),
        ("Exit", Action::Exit),
    ]
}
