//! Native network playback. One process and one private stream per selection.
//! Audio sessions persist only validated track addresses. The picker owns login preferences.

mod analysis;
mod browse;
mod buffer;
pub(crate) use buffer::PlaybackBuffer;
mod stream;
pub(crate) use browse::valid_reference;
pub use browse::{Directory, Listing, NetworkImport, catalog, is_remote, is_server_root};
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

const READER: &str = concat!(
    include_str!("jellyfin.py"),
    "\n",
    include_str!("sftp.py"),
    "\n",
    include_str!("reader.py")
);
const CHUNK: u64 = 65536;
const DEADLINE: Duration = Duration::from_secs(6);

/// An explicit one-shot selection. Intentionally neither Debug nor serializable.
pub struct NetworkTrack {
    pub(crate) label_key: [u8; 32],
    pub(crate) preview: Option<std::sync::Arc<catalog::Preview>>,
    request: Vec<u8>,
    has_open_facts: bool,
    smb: bool,
    jellyfin: bool,
}

impl NetworkTrack {
    /// Indicates whether the read-only open supplies file facts without another server command.
    pub(crate) fn has_open_facts(&self) -> bool {
        self.has_open_facts
    }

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
        Self::with_session(address, user, password, mode, None)
    }

    /// Only a live directory can supply a Jellyfin session, never a pasted password.
    fn with_session(
        address: &str,
        user: &str,
        password: &str,
        mode: &str,
        session: Option<&str>,
    ) -> Result<Self, &'static str> {
        let invalid = "Enter a full SMB, SMB3, SFTP, FTP, FTPS or Jellyfin address";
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
            "sftp" => 22,
            _ => jellyfin_default_port(scheme).ok_or(invalid)?,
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
        if path.is_empty() && (file || (smb && mode != "list")) {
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
        if matches!(scheme, "jellyfin" | "jellyfin+http") {
            if user.is_empty() && mode != "restore" {
                return Err("Jellyfin requires an account and password");
            }
            if file && !path.contains('/') {
                return Err("Choose a Jellyfin music library first");
            }
            validate_jellyfin_path(path, file)?;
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
        if mode == "restore" {
            return Ok(Self {
                preview: None,
                label_key: [0; 32],
                request: Vec::new(),
                has_open_facts: false,
                smb,
                jellyfin: is_jellyfin(address),
            });
        }
        if scheme == "sftp" && user.is_empty() {
            return Err("SFTP requires an account and password");
        }
        let listing = matches!(mode, "list" | "tree");
        let limits = (
            crate::session::MAX_SCAN_ENTRIES,
            crate::session::MAX_SCAN_BYTES,
        );
        let request = if matches!(scheme, "jellyfin" | "jellyfin+http") {
            let secret = if session.is_some() { "" } else { password };
            if listing {
                serde_json::to_vec(&(
                    scheme, host, port, path, user, secret, session, limits, mode,
                ))
            } else {
                serde_json::to_vec(&(scheme, host, port, path, user, secret, session, mode))
            }
        } else if scheme == "sftp" {
            // The helper has no HOME. Pass the fixed trust file only over its private channel.
            let hosts = std::env::home_dir().map(|home| home.join(".ssh/known_hosts"));
            #[cfg(test)]
            let hosts = std::env::var_os("RESOLIBRE_TEST_SSH_HOSTS")
                .map(std::path::PathBuf::from)
                .or(hosts);
            if listing {
                serde_json::to_vec(&(
                    scheme, host, port, path, user, password, hosts, limits, mode,
                ))
            } else {
                serde_json::to_vec(&(scheme, host, port, path, user, password, hosts, mode))
            }
        } else if listing {
            serde_json::to_vec(&(scheme, host, port, path, user, password, limits, mode))
        } else {
            serde_json::to_vec(&(scheme, host, port, path, user, password, mode))
        };
        let mut bytes = request.map_err(|_| invalid)?;
        bytes.push(b'\n');
        Ok(Self {
            preview: None,
            label_key: resolibre_storage::metadata::network_reference(address, user),
            request: bytes,
            has_open_facts: smb || scheme == "sftp" || is_jellyfin(address),
            smb,
            jellyfin: is_jellyfin(address),
        })
    }
}

/// Keep service IDs separate from display text, including for offline restores.
fn validate_jellyfin_path(path: &str, file: bool) -> Result<(), &'static str> {
    let invalid = "Choose a Jellyfin server and browse its music libraries";
    if path.is_empty() {
        return Ok(());
    }

    let mut parts = path.split('/').peekable();
    while let Some(part) = parts.next() {
        let stem = if file && parts.peek().is_none() {
            part.rsplit_once('.').ok_or(invalid)?.0
        } else {
            part
        };
        let (label, suffix) = stem.rsplit_once(" [").ok_or(invalid)?;
        let id = suffix.strip_suffix(']').ok_or(invalid)?;
        if label.is_empty() || id.len() != 32 || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(invalid);
        }
    }
    Ok(())
}

/// Share service defaults between the connection and the picker's port hint.
pub fn jellyfin_default_port(scheme: &str) -> Option<u16> {
    match scheme {
        "jellyfin" => Some(443),
        "jellyfin+http" => Some(80),
        _ => None,
    }
}

/// Identify service references without treating ordinary HTTP URLs as music.
pub fn is_jellyfin(address: &str) -> bool {
    address.starts_with("jellyfin://") || address.starts_with("jellyfin+http://")
}

/// Hide service IDs in picker rows and queue titles while preserving the original reference.
pub fn entry_label<'a>(address: &str, name: &'a str) -> &'a str {
    if is_jellyfin(address)
        && let Some((label, _)) = name.rsplit_once(" [")
    {
        return label;
    }
    name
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
    probe_budget: Option<AtomicU64>,
    has_open_facts: bool,
    smb: bool,
    jellyfin: bool,
    buffer: std::sync::OnceLock<std::sync::Arc<PlaybackBuffer>>,
    playback_key: std::sync::OnceLock<[u8; 32]>,
}

impl Source {
    /// Send a single bounded request over an inherited socket, never argv or the environment.
    pub(crate) fn start(track: NetworkTrack) -> io::Result<Box<Self>> {
        #[cfg(windows)]
        let channel = windows::Channel::start(track.request)?;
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
            probe_budget: None,
            has_open_facts: track.has_open_facts,
            smb: track.smb,
            jellyfin: track.jellyfin,
            buffer: Default::default(),
            playback_key: Default::default(),
        });
        #[cfg(unix)]
        (&source.socket).write_all(&track.request)?;
        Ok(source)
    }

    /// Bound a metadata-only demuxer independently of normal playback and full analysis.
    pub(crate) fn probe(track: NetworkTrack) -> io::Result<Box<Self>> {
        let mut source = Self::start(track)?;
        source.probe_budget = Some(AtomicU64::new(4 * 1024 * 1024));
        Ok(source)
    }

    /// Give the isolated Linux reader the other end of a private socket.
    #[cfg(unix)]
    fn unix_reader() -> io::Result<(Child, UnixStream)> {
        let (socket, peer) = UnixStream::pair()?;
        socket.set_write_timeout(Some(Duration::from_millis(250)))?;
        let mut command = Command::new("/usr/bin/python3");
        command.env_clear();
        // glibc can map its entire locale archive before the reader applies RLIMIT_AS.
        // Use the built-in C locale and explicitly keep Python's Unicode I/O in UTF-8.
        command.env("LC_ALL", "C");
        if let Some(paths) = std::env::var_os("LD_LIBRARY_PATH") {
            command.env("LD_LIBRARY_PATH", paths);
        }
        // The loopback TLS test trusts a temporary CA exclusively in its own helper.
        #[cfg(test)]
        if let Some(cert) = std::env::var_os("RESOLIBRE_TEST_FTPS_CA") {
            command.env("SSL_CERT_FILE", cert);
        }
        let child = command
            .args(["-I", "-S", "-X", "utf8", "-c", READER])
            .stdin(OwnedFd::from(peer.try_clone()?))
            .stdout(OwnedFd::from(peer))
            .stderr(Stdio::null())
            .spawn()?;
        Ok((child, socket))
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

    /// A metadata worker can already have opened the stream to check its cache key.
    fn initialize(&self) -> io::Result<()> {
        if self.size.load(Ordering::Acquire) != 0 {
            return Ok(());
        }
        // Only the demux thread talks to the helper. FTP may lack an MDTM stamp,
        // in which case playback continues without verified remote edge processing.
        if let Some(key) = self.prepare_index(&self.cancelled, true)? {
            let _ = self.playback_key.set(key);
        }
        if self.probe_budget.is_none()
            && let Some(buffer) = PlaybackBuffer::new(
                self.size.load(Ordering::Acquire),
                self.edge_key(),
                self.jellyfin,
            )
        {
            let _ = self.buffer.set(std::sync::Arc::new(buffer));
        }
        Ok(())
    }

    /// Share only this open stream's immutable blocks with its current analysis job.
    pub(crate) fn playback_buffer(&self) -> Option<std::sync::Arc<PlaybackBuffer>> {
        self.buffer.get().cloned()
    }

    /// Shares the retained stream's source and account stamp without moving its cursor.
    pub(crate) fn playback_key(&self) -> Option<[u8; 32]> {
        // Keep the existing MIX eligibility policy for protocols with open-time facts.
        if !self.has_open_facts {
            return None;
        }
        self.edge_key()
    }

    /// Match the separate edge decoder's read to this actual opened network recording.
    pub(crate) fn edge_key(&self) -> Option<[u8; 32]> {
        self.playback_key.get().copied()
    }

    /// Request a source-scoped freshness hint before handing the stream to a decoder.
    /// The zero-length request at offset zero is distinct from the final EOF check.
    pub(crate) fn prepare_index(
        &self,
        cancel: &AtomicBool,
        need_key: bool,
    ) -> io::Result<Option<[u8; 32]>> {
        self.initialize_with(cancel)?;
        if !need_key {
            return Ok(None);
        }
        self.send_request(&[0; 12])?;
        let mut key = [0; 32];
        self.receive_until(&mut key, Instant::now() + DEADLINE, cancel)?;
        Ok((key != [0; 32]).then_some(key))
    }

    /// The caller owns cancellation for either playback or a background analysis job.
    fn initialize_with(&self, cancel: &AtomicBool) -> io::Result<()> {
        let mut bytes = [0; 8];
        self.receive_until(&mut bytes, Instant::now() + DEADLINE, cancel)?;
        let size = u64::from_be_bytes(bytes);
        if !(1..=1 << 40).contains(&size) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        self.size.store(size, Ordering::Release);
        Ok(())
    }

    /// A serialized absolute request has exactly one reply. Only known EOF returns zero.
    fn read_at_cursor(&self, output: &mut [u8]) -> io::Result<i64> {
        // An expired SMB handle may need one verified reopen within the same read.
        let budget = if self.smb && self.probe_budget.is_none() {
            DEADLINE * 2
        } else {
            DEADLINE
        };
        let end = Instant::now() + budget;
        if let Some(buffer) = self.buffer.get() {
            return buffer.read(self, output, end);
        }
        self.read_chunk(output, &self.cancelled, end)
    }

    /// Bound both the response and the total transfer, even on a short or delayed reply.
    fn read_chunk(&self, output: &mut [u8], cancel: &AtomicBool, end: Instant) -> io::Result<i64> {
        if cancel.load(Ordering::Acquire) || Instant::now() >= end {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let offset = self.offset.load(Ordering::Acquire);
        let available = self
            .size
            .load(Ordering::Acquire)
            .checked_sub(offset)
            .ok_or(io::ErrorKind::InvalidInput)?;
        let mut requested = available.min(output.len() as u64).min(CHUNK) as u32;
        if let Some(budget) = &self.probe_budget
            && requested > 0
        {
            requested = requested.min(budget.load(Ordering::Relaxed) as u32);
            if requested == 0 {
                return Err(io::ErrorKind::InvalidData.into());
            }
        }
        if requested == 0 {
            return Ok(0);
        }
        let mut request = [0; 12];
        request[..8].copy_from_slice(&offset.to_be_bytes());
        request[8..].copy_from_slice(&requested.to_be_bytes());
        self.send_request(&request)?;
        let mut header = [0; 4];
        self.receive_until(&mut header, end, cancel)?;
        let count = u32::from_be_bytes(header);
        if count == 0 || count > requested {
            return Err(io::ErrorKind::InvalidData.into());
        }
        self.receive_until(&mut output[..count as usize], end, cancel)?;
        if self.cancelled.load(Ordering::Acquire) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        if let Some(budget) = &self.probe_budget {
            budget.fetch_sub(u64::from(count), Ordering::Relaxed);
        }
        #[cfg(test)]
        tests::MEDIA_BYTES.fetch_add(u64::from(count), Ordering::Relaxed);
        self.offset
            .store(offset + u64::from(count), Ordering::Release);
        Ok(i64::from(count))
    }

    /// One serialized reader owns the request stream and consumes the matching response.
    fn send_request(&self, request: &[u8; 12]) -> io::Result<()> {
        #[cfg(unix)]
        let mut socket = &self.socket;
        #[cfg(windows)]
        let mut socket = self.channel.writer.as_ref();
        socket.write_all(request)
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
