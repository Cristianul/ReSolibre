//! Native Windows ownership keeps auxiliary surfaces with the registered player.

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use slint::ComponentHandle;
use slint::winit_030::{WinitWindowAccessor, winit};
use std::cell::RefCell;
use std::rc::Rc;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::{RDW_NOCHILDREN, RDW_UPDATENOW, RedrawWindow};
use windows::Win32::UI::WindowsAndMessaging::{IsIconic, IsWindowVisible, MSG, WM_PAINT};
use windows_sys::Win32::Foundation::{GetLastError, SetLastError};
use windows_sys::Win32::UI::WindowsAndMessaging::{GWLP_HWNDPARENT, SetWindowLongPtrW};
use winit::platform::windows::EventLoopBuilderExtWindows;

/// Service pending player paint before winit ends a dispatch pass on an auxiliary redraw.
pub fn select_backend(group: &SharedGroup) -> Result<(), &'static str> {
    let owner = Rc::downgrade(group);
    let mut warned = false;
    let mut builder =
        winit::event_loop::EventLoop::<slint::winit_030::SlintEvent>::with_user_event();
    builder.with_msg_hook(move |message| {
        // SAFETY: winit lends its Win32 MSG for the duration of this callback.
        let message = unsafe { &*message.cast::<MSG>() };
        // winit 0.30 stops polling after one redraw. An animated owned window stays
        // above its owner and can win every WM_PAINT before the next dispatch pass.
        if message.message == WM_PAINT
            && let Some(group) = owner.upgrade()
            && paint_player(&group, message.hwnd).is_err()
            && !warned
        {
            warned = true;
            eprintln!("warn: cannot service pending player paint");
        }
        false
    });
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .with_winit_event_loop_builder(builder)
        .select()
        .map_err(|_| "Cannot start Windows display")
}

/// Flush only an existing paint request for the live owner of a registered auxiliary.
fn paint_player(group: &SharedGroup, source: HWND) -> Result<(), ()> {
    let player = {
        let group = group.borrow();
        let Some((_, player)) = group
            .configured
            .iter()
            .flatten()
            .find(|(child, _)| *child == source.0 as isize)
        else {
            return Ok(());
        };
        if group.main.as_ref().and_then(|main| main()) != Some(*player) {
            return Ok(());
        }
        HWND(*player as _)
    };

    // SAFETY: the live player belongs to this UI thread. Release all group borrows before
    // synchronous dispatch, which may call our own window listeners.
    unsafe {
        if IsWindowVisible(player).as_bool() && !IsIconic(player).as_bool() {
            return RedrawWindow(Some(player), None, None, RDW_UPDATENOW | RDW_NOCHILDREN)
                .ok()
                .map_err(|_| ());
        }
    }
    Ok(())
}

pub type SharedGroup = Rc<RefCell<WindowGroup>>;
type Configure = Box<dyn Fn(isize) -> Option<isize>>;

#[derive(Default)]
pub struct WindowGroup {
    main: Option<Box<dyn Fn() -> Option<isize>>>,
    members: Vec<Configure>,
    configured: Vec<Option<(isize, isize)>>,
    timer: slint::Timer,
}

impl WindowGroup {
    /// Registers weak application handles; no discovery or modification of external windows.
    pub fn watch<T: ComponentHandle + 'static>(
        owner: &SharedGroup,
        component: &T,
        events: &crate::window_events::WindowEvents,
    ) {
        let mut group = owner.borrow_mut();
        if group.members.len() >= 15 {
            eprintln!("warn: application window group is full");
            return;
        }
        let weak = component.as_weak();
        if group.main.is_none() {
            group.main = Some(Box::new(move || {
                weak.upgrade()?.window().with_winit_window(handle).flatten()
            }));
        } else {
            group.members.push(Box::new(move |leader| {
                let component = weak.upgrade()?;
                component
                    .window()
                    .with_winit_window(|native| {
                        let child = handle(native)?;
                        if leader != 0 {
                            use winit::platform::windows::WindowExtWindows;
                            // SAFETY: these two handles belong to live registered top-level components on this UI thread.
                            let failed = unsafe {
                                SetLastError(0);
                                SetWindowLongPtrW(child as _, GWLP_HWNDPARENT, leader) == 0
                                    && GetLastError() != 0
                            };
                            if failed {
                                eprintln!("warn: application window grouping unavailable");
                            }
                            native.set_skip_taskbar(true);
                        }
                        Some(child)
                    })
                    .flatten()
            }));
            group.configured.push(None);
        }
        drop(group);
        let weak = Rc::downgrade(owner);
        events.listen(move |_, event| {
            if !matches!(
                event,
                winit::event::WindowEvent::RedrawRequested | winit::event::WindowEvent::Focused(_)
            ) {
                return;
            }
            let Some(owner) = weak.upgrade() else {
                return;
            };
            let weak = Rc::downgrade(&owner);
            owner.borrow().timer.start(
                slint::TimerMode::SingleShot,
                std::time::Duration::ZERO,
                move || {
                    if let Some(owner) = weak.upgrade() {
                        owner.borrow_mut().configure();
                    }
                },
            );
        });
    }

    /// Installs native ownership once for each live child/leader pair after toolkit event dispatch.
    fn configure(&mut self) {
        let Some(leader) = self.main.as_ref().and_then(|main| main()) else {
            return;
        };
        for (member, configured) in self.members.iter().zip(&mut self.configured) {
            let Some(child) = member(0) else {
                continue;
            };
            if *configured != Some((child, leader)) {
                member(leader);
                *configured = Some((child, leader));
            }
        }
    }
}

/// Borrows the HWND from the current component without extending its native lifetime.
pub(crate) fn handle(window: &winit::window::Window) -> Option<isize> {
    match window.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(handle) => Some(handle.hwnd.get()),
        _ => None,
    }
}
