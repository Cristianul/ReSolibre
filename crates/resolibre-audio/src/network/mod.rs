//! Native network playback. One process and one private stream per selection.
//! Only explicit Library imports persist validated addresses. Logins stay in memory.

mod browse;
mod stream;
pub(crate) use browse::valid_reference;
pub use browse::{Directory, Listing, NetworkImport, is_remote};
#[cfg(windows)]
mod windows;

use crate::{LocalPlayer, PlaybackError};
use std::io::{self, Read, Write};
#[cfg(unix)]
use std::net::Shutdown;
#[cfg(unix)]
use std::os::fd::OwnedFd;
#[cfg(unix)]
use std::os::unix::net::UnixStream;
#[cfg(unix)]
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

const CHUNK: u64 = 65536;
const DEADLINE: Duration = Duration::from_secs(6);

/// An explicit one-shot selection. Intentionally neither Debug nor serializable.
pub struct NetworkTrack(Vec<u8>);

impl NetworkTrack {
    /// Accept a literal Unicode path with a DNS name or IPv4, never embedded credentials.
    pub fn new(address: &str, user: &str, password: &str) -> Result<Self, &'static str> {
        Self::request(address, user, password, "play")
    }

    /// Validate every direct, imported and restored reference with the same grammar.
    fn request(
        address: &str,
        user: &str,
        password: &str,
        mode: &str,
    ) -> Result<Self, &'static str> {
        let invalid = "Enter a full SMB, SMB3, FTP or FTPS address";
        if address.len() > 4096
            || user.len() > 256
            || password.len() > 1024
            || [address, user, password]
                .iter()
                .any(|field| field.chars().any(char::is_control))
        {
            return Err(invalid);
        }
        let (scheme, location) = address.split_once("://").ok_or(invalid)?;
        let smb = matches!(scheme, "smb" | "smb3");
        let default_port = match scheme {
            "smb" | "smb3" => 445,
            "ftp" | "ftps" => 21,
            _ => return Err(invalid),
        };
        let (authority, path) = location.split_once('/').ok_or(invalid)?;
        let (host, port) = match authority.split_once(':') {
            Some((host, port)) => (host, port.parse::<u16>().map_err(|_| invalid)?),
            None => (authority, default_port),
        };
        if port == 0 || host.len() > 253 || !host.split('.').all(valid_label) {
            return Err(invalid);
        }
        let file = matches!(mode, "play" | "restore");
        if path.is_empty() && (smb || file) {
            return Err(invalid);
        }
        if path.contains(['\\', '?', '#', '%', ':', '*'])
            || !path.is_empty()
                && path
                    .split('/')
                    .any(|part| part.is_empty() || part.ends_with(['.', ' ']) || part.len() > 255)
            || (smb
                && (file && !path.contains('/')
                    || path
                        .split('/')
                        .next()
                        .is_some_and(|p| p.eq_ignore_ascii_case("IPC$"))))
            || file && !crate::media_formats::is_candidate(std::path::Path::new(path))
        {
            return Err("Select a media file with a literal path and no URL escapes");
        }
        if scheme == "ftp" && (!user.is_empty() || !password.is_empty()) {
            return Err("Use ftps:// for password login. FTP is anonymous only");
        }
        if scheme == "smb3" && user.is_empty() && mode != "restore" {
            return Err("Encrypted SMB3 requires an account and password");
        }
        if user.is_empty() != password.is_empty()
            || user.ends_with('\\')
            || user.starts_with('\\')
            || user.matches('\\').count() > 1
        {
            return Err("Enter both account and password, or leave both blank for guest access");
        }
        let mut bytes = serde_json::to_vec(&(scheme, host, port, path, user, password, mode))
            .map_err(|_| invalid)?;
        bytes.push(b'\n');
        Ok(Self(bytes))
    }
}

/// Reject userinfo, UNC syntax, alternative transports and invalid DNS components.
fn valid_label(label: &str) -> bool {
    !label.is_empty()
        && label.len() <= 63
        && !label.starts_with('-')
        && !label.ends_with('-')
        && label
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-')
}

/// The registration stays boxed until mpv has joined all callback threads.
pub(crate) struct Source {
    #[cfg(unix)]
    child: Child,
    #[cfg(unix)]
    socket: UnixStream,
    #[cfg(windows)]
    channel: windows::Channel,
    opened: AtomicBool,
    failed: AtomicBool,
    cancelled: AtomicBool,
    size: AtomicU64,
    offset: AtomicU64,
}

impl Source {
    /// Send a single bounded request over an inherited socket, never argv or the environment.
    pub(crate) fn start(track: NetworkTrack) -> io::Result<Box<Self>> {
        #[cfg(windows)]
        let channel = windows::Channel::start(track.0)?;
        #[cfg(unix)]
        let (child, socket) = Self::unix_reader()?;
        let source = Box::new(Self {
            #[cfg(unix)]
            child,
            #[cfg(unix)]
            socket,
            #[cfg(windows)]
            channel,
            opened: false.into(),
            failed: false.into(),
            cancelled: false.into(),
            size: 0.into(),
            offset: 0.into(),
        });
        #[cfg(unix)]
        (&source.socket).write_all(&track.0)?;
        Ok(source)
    }

    /// Give the isolated Linux reader the other end of a private socket.
    #[cfg(unix)]
    fn unix_reader() -> io::Result<(Child, UnixStream)> {
        let (socket, peer) = UnixStream::pair()?;
        socket.set_write_timeout(Some(Duration::from_millis(250)))?;
        let mut command = Command::new("/usr/bin/python3");
        command.env_clear();
        if let Some(paths) = std::env::var_os("LD_LIBRARY_PATH") {
            command.env("LD_LIBRARY_PATH", paths);
        }
        // The loopback TLS test trusts a temporary CA exclusively in its own helper.
        #[cfg(test)]
        if let Some(cert) = std::env::var_os("RESOLIBRE_TEST_FTPS_CA") {
            command.env("SSL_CERT_FILE", cert);
        }
        let child = command
            .args(["-I", "-S", "-c", include_str!("reader.py")])
            .stdin(OwnedFd::from(peer.try_clone()?))
            .stdout(OwnedFd::from(peer))
            .stderr(Stdio::null())
            .spawn()?;
        Ok((child, socket))
    }

    /// Enforce one absolute response deadline even if a peer drips partial data.
    fn receive(&self, target: &mut [u8], end: Instant) -> io::Result<()> {
        self.receive_until(target, end, &self.cancelled)
    }

    /// Check cancellation between bounded reads, including in an unopened folder.
    fn receive_until(
        &self,
        mut target: &mut [u8],
        end: Instant,
        cancel: &AtomicBool,
    ) -> io::Result<()> {
        #[cfg(unix)]
        let mut socket = &self.socket;
        #[cfg(windows)]
        let mut socket = self
            .channel
            .reader
            .lock()
            .map_err(|_| io::ErrorKind::BrokenPipe)?;
        while !target.is_empty() {
            if cancel.load(Ordering::Acquire) {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let remaining = end
                .checked_duration_since(Instant::now())
                .ok_or(io::ErrorKind::TimedOut)?;
            socket.set_read_timeout(Some(remaining.min(Duration::from_millis(50))))?;
            match socket.read(target) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => target = &mut target[n..],
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                    ) =>
                {
                    continue;
                }
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    /// Wait only on mpv's demux thread. A stopped open is woken by socket shutdown.
    fn initialize(&self) -> io::Result<()> {
        let mut bytes = [0; 8];
        self.receive(&mut bytes, Instant::now() + DEADLINE)?;
        let size = u64::from_be_bytes(bytes);
        if !(1..=1 << 40).contains(&size) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        self.size.store(size, Ordering::Release);
        Ok(())
    }

    /// A serialized absolute request has exactly one reply. Only known EOF returns zero.
    fn read_at_cursor(&self, output: &mut [u8]) -> io::Result<i64> {
        let offset = self.offset.load(Ordering::Acquire);
        let available = self
            .size
            .load(Ordering::Acquire)
            .checked_sub(offset)
            .ok_or(io::ErrorKind::InvalidInput)?;
        let requested = available.min(output.len() as u64).min(CHUNK) as u32;
        if requested == 0 {
            return Ok(0);
        }
        #[cfg(unix)]
        let mut socket = &self.socket;
        #[cfg(windows)]
        let mut socket = self.channel.writer.as_ref();
        let mut request = [0; 12];
        request[..8].copy_from_slice(&offset.to_be_bytes());
        request[8..].copy_from_slice(&requested.to_be_bytes());
        let end = Instant::now() + DEADLINE;
        socket.write_all(&request)?;
        let mut header = [0; 4];
        self.receive(&mut header, end)?;
        let count = u32::from_be_bytes(header);
        if count == 0 || count > requested {
            return Err(io::ErrorKind::InvalidData.into());
        }
        self.receive(&mut output[..count as usize], end)?;
        if self.cancelled.load(Ordering::Acquire) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        self.offset
            .store(offset + u64::from(count), Ordering::Release);
        Ok(i64::from(count))
    }

    /// Wake any pending operation without taking the demux thread's lock.
    pub(crate) fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        #[cfg(unix)]
        let _ = self.socket.shutdown(Shutdown::Both);
    }

    /// A failed transaction poisons this session. Never reuse partial framing.
    fn fail(&self) {
        if !self.cancelled.load(Ordering::Acquire) {
            self.failed.store(true, Ordering::Release);
        }
        self.cancel();
    }
}

impl Drop for Source {
    /// Bound teardown even when name resolution or a native call has stalled.
    fn drop(&mut self) {
        self.cancel();
        #[cfg(windows)]
        self.channel.stop();
        #[cfg(unix)]
        Self::reap(&mut self.child);
    }
}

impl Source {
    /// Allow a short graceful close, then reclaim a stalled native child.
    fn reap(child: &mut std::process::Child) {
        for _ in 0..5 {
            if let Ok(Some(_)) = child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}

impl LocalPlayer {
    /// Never interpret an interrupted network read as natural end-of-track.
    pub(crate) fn check_network(&self) -> Result<(), PlaybackError> {
        if let super::Input::Network(source) = &self.input
            && source.failed.load(Ordering::Acquire)
        {
            return Err(PlaybackError::Network);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
