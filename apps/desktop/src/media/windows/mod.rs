//! Own the main window's notification icon and thumbnail toolbar on the UI thread.
use super::*;
use ::windows::Win32::{
    Foundation::*,
    System::Com::*,
    UI::{Shell::*, WindowsAndMessaging::*},
};
use ::windows::core::{HSTRING, w};
use slint::{ComponentHandle, winit_030::WinitWindowAccessor};
use std::cell::{Cell, RefCell};
mod smtc;

const TRAY_MESSAGE: u32 = WM_APP + 0x347;
const ID: usize = 0x524c;
const BUTTONS: [Action; 3] = [Action::Previous, Action::Toggle, Action::Next];

thread_local! {
    static SENDER:RefCell<Option<Sender<Action>>> = const { RefCell::new(None) };
    static RESTART:Cell<u32> = const { Cell::new(0) };
    static BUTTON_CREATED:Cell<u32> = const { Cell::new(0) };
    static REINSTALL:Cell<bool> = const { Cell::new(false) };
    static REBUILD:Cell<bool> = const { Cell::new(false) };
    static MENU:Cell<bool> = const { Cell::new(false) };
}

/// Only accept our three thumbnail button IDs and the documented notification code.
fn thumbnail_action(word: usize) -> Option<Action> {
    if word >> 16 != THBN_CLICKED as usize {
        return None;
    }
    BUTTONS.get((word & 0xffff).checked_sub(ID)?).copied()
}

/// The subclass only records requests. No borrowed Rust object crosses the message boundary.
unsafe extern "system" fn messages(
    hwnd: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    if msg != 0 && msg == RESTART.get() {
        REINSTALL.set(true);
        REBUILD.set(true);
    }
    if msg != 0 && msg == BUTTON_CREATED.get() {
        REBUILD.set(true);
    }
    let action = if msg == WM_COMMAND && l.0 == 0 {
        thumbnail_action(w.0)
    } else if msg == TRAY_MESSAGE && w.0 == ID {
        match l.0 as u32 {
            WM_LBUTTONUP => Some(Action::ToggleWindow),
            WM_RBUTTONUP => {
                MENU.set(true);
                return LRESULT(0);
            }
            _ => None,
        }
    } else {
        None
    };
    if let Some(action) = action {
        let _ = SENDER.try_with(|slot| {
            if let Ok(sender) = slot.try_borrow()
                && let Some(sender) = sender.as_ref()
            {
                let _ = sender.try_send(action);
            }
        });
        return LRESULT(0);
    }
    // SAFETY: forward unhandled messages and their unmodified arguments to the owner.
    unsafe { DefSubclassProc(hwnd, msg, w, l) }
}

struct Icon(HICON);
impl Drop for Icon {
    /// Releases the non-shared icon returned by CreateIcon.
    fn drop(&mut self) {
        // SAFETY: this wrapper owns one successfully created icon.
        unsafe {
            let _ = DestroyIcon(self.0);
        }
    }
}

/// Rasterize only the bundled 24 px Lucide glyphs and give the shell its own bitmap.
fn icon(svg: &str) -> Option<Icon> {
    let source = svg.replace("currentColor", "#39c887");
    let pixels = slint::Image::load_from_svg_data(source.as_bytes())
        .ok()?
        .to_rgba8_premultiplied()?;
    if (pixels.width(), pixels.height()) != (24, 24) {
        return None;
    }
    native_icon(pixels.as_bytes().to_vec(), 24)
}

/// CreateIcon accepts premultiplied BGRA, with a separate word-aligned mask.
fn native_icon(mut bgra: Vec<u8>, side: i32) -> Option<Icon> {
    if !matches!(side, 24 | 32) || bgra.len() != (side * side * 4) as usize {
        return None;
    }
    for pixel in bgra.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    let mask = [0u8; 32 * 4];
    // SAFETY: the mask fits both sizes and the color length was validated above.
    unsafe {
        CreateIcon(None, side, side, 1, 32, mask.as_ptr(), bgra.as_ptr())
            .ok()
            .map(Icon)
    }
}

/// Leaves space for NUL and never truncates a UTF-16 surrogate pair.
fn tooltip<const N: usize>(text: &str) -> [u16; N] {
    let mut buffer = [0; N];
    let mut end = 0;
    for ch in text.chars() {
        if end + ch.len_utf16() >= N {
            break;
        }
        end += ch.encode_utf16(&mut buffer[end..]).len();
    }
    buffer
}

pub(super) struct Native {
    window: HWND,
    worker: Option<std::thread::JoinHandle<()>>,
    subclass: bool,
    apartment: bool,
    taskbar: Option<ITaskbarList3>,
    icons: Vec<Icon>,
    logo: Option<Icon>,
    installed: bool,
    previous: Option<(bool, bool, bool, bool)>,
    title: String,
}

impl Native {
    /// Shell integration and WinRT are independent so one failure cannot disable both.
    pub(super) fn start(
        main: &PlayerWindow,
        actions: Sender<Action>,
        frames: Receiver<Frame>,
        _: Arc<AtomicBool>,
    ) -> Self {
        let handle = main
            .window()
            .with_winit_window(crate::window_group::handle)
            .flatten()
            .unwrap_or_default();
        let mut native = Self {
            window: HWND(handle as _),
            worker: None,
            subclass: false,
            apartment: false,
            taskbar: None,
            icons: Vec::new(),
            logo: None,
            installed: false,
            previous: None,
            title: "ReSolibre".into(),
        };
        if handle == 0 {
            eprintln!("warn: no native media window");
            return native;
        }
        let send = actions.clone();
        native.worker = std::thread::Builder::new()
            .name("media-controls".into())
            .spawn(move || {
                if smtc::run(handle, send, frames).is_err() {
                    eprintln!("warn: Windows media session unavailable");
                }
            })
            .ok();
        if native.worker.is_none() {
            eprintln!("warn: cannot start Windows media worker");
        }
        // SAFETY: this is the HWND owner thread. The callback has static lifetime and no raw user data.
        unsafe {
            RESTART.set(RegisterWindowMessageW(w!("TaskbarCreated")));
            BUTTON_CREATED.set(RegisterWindowMessageW(w!("TaskbarButtonCreated")));
            native.subclass = SetWindowSubclass(native.window, Some(messages), ID, 0).as_bool();
        }
        if !native.subclass {
            eprintln!("warn: Windows shell controls unavailable");
            return native;
        }
        SENDER.replace(Some(actions));
        // SAFETY: successful initialization is balanced on this thread after releasing the taskbar.
        unsafe {
            native.apartment = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
            native.taskbar =
                CoCreateInstance::<_, ITaskbarList3>(&TaskbarList, None, CLSCTX_INPROC_SERVER)
                    .ok()
                    .filter(|bar| bar.HrInit().is_ok());
        }
        native.logo = tray_logo().and_then(|mut data| {
            for pixel in data.as_chunks_mut::<4>().0 {
                let alpha = u16::from(pixel[3]);
                for channel in &mut pixel[..3] {
                    *channel = (u16::from(*channel) * alpha / 255) as u8;
                }
            }
            native_icon(data, 32)
        });
        let assets = [
            include_str!("../../../ui/assets/play.svg"),
            include_str!("../../../ui/assets/pause.svg"),
            include_str!("../../../ui/assets/skip-back.svg"),
            include_str!("../../../ui/assets/skip-forward.svg"),
        ];
        native.icons = assets
            .into_iter()
            .map(icon)
            .collect::<Option<Vec<_>>>()
            .unwrap_or_default();
        if native.icons.is_empty() {
            eprintln!("warn: Windows media icons unavailable");
        }
        REINSTALL.set(true);
        native
    }

    /// The callback and icon are scoped to this process's main window.
    fn notify(&self, operation: NOTIFY_ICON_MESSAGE) -> bool {
        let Some(icon) = self.logo.as_ref().or_else(|| self.icons.first()) else {
            return false;
        };
        let data = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.window,
            uID: ID as u32,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: TRAY_MESSAGE,
            hIcon: icon.0,
            szTip: tooltip(&self.title),
            ..Default::default()
        };
        // SAFETY: data and icon stay alive through the synchronous shell call.
        unsafe { Shell_NotifyIconW(operation, &data).as_bool() }
    }

    /// Reinstall shell resources after Explorer restarts. Do no work on ordinary position ticks.
    pub(super) fn refresh(&mut self, frame: &Frame, ready: &AtomicBool) {
        if !self.subclass {
            return;
        }
        let install = REINSTALL.replace(false);
        if install || self.title != frame.title() {
            self.title = frame.title().into();
            let available = if install {
                self.notify(NIM_ADD)
            } else {
                self.notify(NIM_MODIFY) || self.notify(NIM_ADD)
            };
            ready.store(available, Ordering::Release);
        }
        if REBUILD.replace(false) {
            self.installed = false;
            self.previous = None;
        }
        let state = (frame.previous, frame.playable, frame.playing, frame.next);
        if self.icons.len() == 4 && self.previous != Some(state) {
            self.previous = Some(state);
            self.toolbar(frame);
        }
        if MENU.replace(false) {
            self.popup(frame.playing);
        }
    }

    /// Windows permits a single Add per taskbar button, followed by updates only.
    fn toolbar(&mut self, frame: &Frame) {
        let Some(bar) = &self.taskbar else {
            return;
        };
        let entries = [
            ("Previous", 2, frame.previous),
            (
                if frame.playing { "Pause" } else { "Play" },
                usize::from(frame.playing),
                frame.playable,
            ),
            ("Next", 3, frame.next),
        ];
        let buttons: [THUMBBUTTON; 3] = std::array::from_fn(|i| {
            let (label, index, enabled) = entries[i];
            THUMBBUTTON {
                dwMask: THB_ICON | THB_FLAGS | THB_TOOLTIP,
                iId: (ID + i) as u32,
                hIcon: self.icons[index].0,
                szTip: tooltip(label),
                dwFlags: if enabled { THBF_ENABLED } else { THBF_DISABLED },
                ..Default::default()
            }
        });
        // SAFETY: owner window and all three icons remain live for the toolbar lifetime.
        unsafe {
            if self.installed {
                if bar.ThumbBarUpdateButtons(self.window, &buttons).is_err() {
                    eprintln!("warn: thumbnail controls update failed");
                }
            } else {
                self.installed = bar.ThumbBarAddButtons(self.window, &buttons).is_ok();
            }
        }
    }

    /// Resolves the selected local menu ID without forwarding arbitrary WM_COMMAND values.
    fn popup(&self, playing: bool) {
        let items = tray_actions(playing);
        // SAFETY: the popup is owned and destroyed on this thread. AppendMenu copies each string.
        unsafe {
            let Ok(menu) = CreatePopupMenu() else {
                return;
            };
            let title = HSTRING::from(self.title.replace('&', "&&"));
            let _ = AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, &title);
            for (i, (label, _)) in items.iter().enumerate() {
                let _ = AppendMenuW(menu, MF_STRING, i + 1, &HSTRING::from(*label));
            }
            let mut point = POINT::default();
            if GetCursorPos(&mut point).is_ok() {
                let _ = SetForegroundWindow(self.window);
                let choice = TrackPopupMenu(
                    menu,
                    TPM_RETURNCMD | TPM_RIGHTBUTTON,
                    point.x,
                    point.y,
                    None,
                    self.window,
                    None,
                )
                .0;
                if choice > 0
                    && let Some((_, action)) = items.get(choice as usize - 1)
                {
                    SENDER.with_borrow(|sender| {
                        if let Some(sender) = sender {
                            let _ = sender.try_send(*action);
                        }
                    });
                }
                let _ = PostMessageW(Some(self.window), WM_NULL, WPARAM(0), LPARAM(0));
            }
            let _ = DestroyMenu(menu);
        }
    }
}

impl Drop for Native {
    /// Remove shell registrations before releasing the owning HWND and icon storage.
    fn drop(&mut self) {
        if self.subclass {
            self.notify(NIM_DELETE);
            SENDER.replace(None);
            // SAFETY: same thread, function, HWND and ID as installation.
            unsafe {
                let _ = RemoveWindowSubclass(self.window, Some(messages), ID);
            }
        }
        self.taskbar = None;
        if self.apartment {
            // SAFETY: balances exactly one successful UI-thread initialization.
            unsafe {
                CoUninitialize();
            }
        }
        if let Some(task) = self.worker.take()
            && task.join().is_err()
        {
            eprintln!("warn: Windows media worker failed");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Reject unrelated commands and safely truncate supplementary characters.
    #[test]
    fn shell_boundaries() {
        assert_eq!(tooltip::<3>("a🎵"), [97, 0, 0]);
        assert_eq!(thumbnail_action(ID), None);
        let prefix = (THBN_CLICKED as usize) << 16;
        assert_eq!(thumbnail_action(prefix + ID + 1), Some(Action::Toggle));
        assert_eq!(thumbnail_action(prefix + ID + 3), None);
    }
}

/// Exercise a real Explorer toolbar, owned window messages and SMTC updates on a Windows desktop.
#[test]
#[ignore = "requires interactive Windows with Explorer and the media service"]
fn native_windows_media() {
    use ::windows::Media::{MediaPlaybackStatus, SystemMediaTransportControls};
    use ::windows::Win32::System::WinRT::ISystemMediaTransportControlsInterop;
    let main = PlayerWindow::new().unwrap();
    main.show().unwrap();
    let mut bridge = Bridge::start(&main);
    let hwnd = bridge.native.window;
    let factory = ::windows::core::factory::<
        SystemMediaTransportControls,
        ISystemMediaTransportControlsInterop,
    >()
    .unwrap();
    // SAFETY: this test owns the player for the entire media session.
    let controls = unsafe { factory.GetForWindow::<SystemMediaTransportControls>(hwnd) }.unwrap();
    let timer = slint::Timer::default();
    let deadline = Instant::now() + Duration::from_secs(8);
    let mut frame = Frame::capture(&super::tests::sample(), true);
    bridge.frames.try_send(frame.clone()).unwrap();
    let mut published = false;
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(100),
        move || {
            assert!(
                Instant::now() < deadline,
                "Windows media registration deadline"
            );
            bridge.native.refresh(&frame, &bridge.ready);
            if !bridge.native.installed || !bridge.ready.load(Ordering::Acquire) {
                return;
            }
            if !published {
                if controls.PlaybackStatus().unwrap() != MediaPlaybackStatus::Playing {
                    return;
                }
                assert_eq!(
                    controls
                        .DisplayUpdater()
                        .unwrap()
                        .MusicProperties()
                        .unwrap()
                        .Title()
                        .unwrap()
                        .to_string(),
                    "音楽"
                );
                let click = ((THBN_CLICKED as usize) << 16) + ID + 1;
                // SAFETY: send only scalar test notifications to this test's own live HWND.
                unsafe {
                    let _ =
                        SendMessageW(hwnd, WM_COMMAND, Some(WPARAM(click + 5)), Some(LPARAM(0)));
                    let _ = SendMessageW(hwnd, WM_COMMAND, Some(WPARAM(click)), Some(LPARAM(0)));
                    let _ = SendMessageW(
                        hwnd,
                        TRAY_MESSAGE,
                        Some(WPARAM(ID)),
                        Some(LPARAM(WM_LBUTTONUP as isize)),
                    );
                }
                assert_eq!(bridge.actions.try_recv().unwrap(), Action::Toggle);
                assert_eq!(bridge.actions.try_recv().unwrap(), Action::ToggleWindow);
                assert!(bridge.actions.is_empty());
                frame.playing = false;
                frame.paused = true;
                frame.tags = None;
                frame.cover = None;
                bridge.frames.try_send(frame.clone()).unwrap();
                published = true;
            } else if controls.PlaybackStatus().unwrap() == MediaPlaybackStatus::Paused {
                assert_eq!(
                    controls
                        .DisplayUpdater()
                        .unwrap()
                        .MusicProperties()
                        .unwrap()
                        .Title()
                        .unwrap()
                        .to_string(),
                    "ReSolibre"
                );
                bridge.shutdown();
                slint::quit_event_loop().unwrap();
            }
        },
    );
    slint::run_event_loop_until_quit().unwrap();
}
