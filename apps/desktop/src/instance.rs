//! One interactive player per profile. Only a show request crosses process boundaries.
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;

/// Claims the profile before opening windows, audio or storage. Helpers bypass this entirely.
pub fn claim() -> Result<Option<Rc<platform::Instance>>, &'static str> {
    let directory = crate::profile_storage::default_directory().ok();
    // Keep private paths out of OS object names. Missing storage still permits one player.
    let mut hash = DefaultHasher::new();
    directory.hash(&mut hash);
    let name = format!("ReSolibre.Activate.{:016x}", hash.finish());
    platform::Instance::open(&name).map(|instance| instance.map(Rc::new))
}

impl platform::Instance {
    /// Use the same restore path as the tray without toggling an already visible player.
    pub fn restore_if_requested(&self, window: &crate::PlayerWindow) {
        if self.take_activation() {
            window.invoke_set_hidden(false);
        }
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use rustix::fd::OwnedFd;
    use rustix::io::Errno;
    use rustix::net::{self, AddressFamily, SocketAddrUnix, SocketFlags, SocketType};
    use rustix::process::geteuid;
    use std::time::Duration;

    const BACKLOG: i32 = 16;
    pub struct Instance(OwnedFd);

    /// Abstract socket names are public. Only a peer with our effective UID may activate us.
    fn same_user(socket: &OwnedFd) -> bool {
        net::sockopt::socket_peercred(socket).is_ok_and(|peer| peer.uid == geteuid())
    }

    impl Instance {
        /// Bind atomically or notify the owner. The kernel frees the address even after a crash.
        pub fn open(name: &str) -> Result<Option<Self>, &'static str> {
            let name = format!("{}.{}", name, geteuid().as_raw());
            let address = SocketAddrUnix::new_abstract_name(name.as_bytes())
                .map_err(|_| "Invalid player activation address")?;
            let flags = SocketFlags::NONBLOCK | SocketFlags::CLOEXEC;

            for _ in 0..20 {
                let socket = net::socket_with(AddressFamily::UNIX, SocketType::STREAM, flags, None)
                    .map_err(|_| "Cannot create player activation socket")?;
                match net::bind(&socket, &address) {
                    Ok(()) => {
                        net::listen(&socket, BACKLOG)
                            .map_err(|_| "Cannot listen for player activation")?;
                        return Ok(Some(Self(socket)));
                    }
                    Err(Errno::ADDRINUSE) => {}
                    Err(_) => return Err("Cannot reserve player activation address"),
                }

                // Connecting is the entire signal. Never transmit paths or accept commands.
                match net::connect(&socket, &address) {
                    Ok(()) if same_user(&socket) => return Ok(None),
                    // Another launch may be between bind and listen, exiting, or draining a burst.
                    Err(Errno::CONNREFUSED | Errno::AGAIN) => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    _ => return Err("Cannot activate the existing player"),
                }
            }
            Err("Existing player did not accept activation")
        }

        /// Drain a bounded burst without waiting for any client or reading its data.
        pub fn take_activation(&self) -> bool {
            let mut requested = false;
            for _ in 0..BACKLOG {
                let flags = SocketFlags::NONBLOCK | SocketFlags::CLOEXEC;
                let Ok(peer) = net::accept_with(&self.0, flags) else {
                    break;
                };
                requested |= same_user(&peer);
            }
            requested
        }
    }

    /// A stalled owner must neither hang the launcher indefinitely nor allow another player.
    #[test]
    fn occupied_address_without_listener_fails_closed() {
        let name = format!("ReSolibre.Test.Stalled.{}", std::process::id());
        let address = format!("{}.{}", name, geteuid().as_raw());
        let address = SocketAddrUnix::new_abstract_name(address.as_bytes()).unwrap();
        let stalled = net::socket(AddressFamily::UNIX, SocketType::STREAM, None).unwrap();
        net::bind(&stalled, &address).unwrap();
        assert!(Instance::open(&name).is_err());
        drop(stalled);
        assert!(Instance::open(&name).unwrap().is_some());
    }
}

#[cfg(windows)]
mod platform {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{CreateEventW, SetEvent, WaitForSingleObject};

    pub struct Instance(OwnedHandle);

    impl Instance {
        /// A session-local auto-reset event both elects the owner and remembers early launches.
        pub fn open(name: &str) -> Result<Option<Self>, &'static str> {
            let name: Vec<_> = format!("Local\\{name}\0").encode_utf16().collect();
            // SAFETY: name is terminated and alive. Use the user's default ACL and no inheritance.
            let handle = unsafe { CreateEventW(std::ptr::null(), 0, 0, name.as_ptr()) };
            // SAFETY: read the calling thread's status immediately after CreateEventW.
            let status = unsafe { GetLastError() };
            if handle.is_null() {
                return Err("Cannot open player activation event");
            }
            // SAFETY: CreateEventW returned one owned handle, closed exactly once by OwnedHandle.
            let event = unsafe { OwnedHandle::from_raw_handle(handle) };
            if status != ERROR_ALREADY_EXISTS {
                return Ok(Some(Self(event)));
            }
            // SAFETY: event keeps the handle valid throughout this call.
            if unsafe { SetEvent(event.as_raw_handle()) } == 0 {
                return Err("Cannot activate the existing player");
            }
            Ok(None)
        }

        /// Consume a pending show request without blocking the UI thread.
        pub fn take_activation(&self) -> bool {
            // SAFETY: the owner holds the event until after the nonblocking wait.
            unsafe { WaitForSingleObject(self.0.as_raw_handle(), 0) == WAIT_OBJECT_0 }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::platform::Instance;
    use std::sync::{Arc, Barrier};
    use std::thread;

    /// A double click during startup elects one owner and queues a single show, never a toggle.
    #[test]
    fn concurrent_launches_share_one_owner() {
        let name = format!("ReSolibre.Test.Race.{}", std::process::id());
        let start = Arc::new(Barrier::new(8));
        let mut launches = Vec::new();
        for _ in 0..8 {
            let name = name.clone();
            let start = start.clone();
            launches.push(thread::spawn(move || {
                start.wait();
                Instance::open(&name).unwrap()
            }));
        }
        let owners: Vec<_> = launches
            .into_iter()
            .filter_map(|job| job.join().unwrap())
            .collect();
        assert_eq!(owners.len(), 1);
        assert!(owners[0].take_activation());
        assert!(!owners[0].take_activation());
    }

    /// Signals cannot wake a different profile and dropping the owner permits a clean restart.
    #[test]
    fn profile_ownership_ends_with_the_last_handle() {
        let name = format!("ReSolibre.Test.Profile.{}", std::process::id());
        let first = Instance::open(&name).unwrap().unwrap();
        let other = Instance::open(&format!("{name}.other")).unwrap().unwrap();
        assert!(Instance::open(&name).unwrap().is_none());
        assert!(!other.take_activation());
        assert!(first.take_activation());
        assert!(Instance::open(&name).unwrap().is_none());
        drop(first);

        let next = Instance::open(&name).unwrap().unwrap();
        assert!(!next.take_activation());
    }
}
