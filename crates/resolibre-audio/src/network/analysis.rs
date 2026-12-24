//! A single private, seekable snapshot for the existing original-audio decoders.
//! No player cursor, credentials, server path or writable handle reaches a decoder.

use super::{CHUNK, DEADLINE, Source};
use std::fs::File;
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const MAX_BYTES: u64 = 512 * 1024 * 1024;
const TRANSFER_LIMIT: Duration = Duration::from_secs(120);

impl Source {
    /// Copy exactly the advertised length on the analysis thread. Reject partial transfers.
    pub(crate) fn analysis_file(&self, cancel: &AtomicBool) -> io::Result<File> {
        if cancel.load(Ordering::Acquire) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let deadline = Instant::now() + TRANSFER_LIMIT;
        let size = self.size.load(Ordering::Acquire);
        if size > MAX_BYTES {
            return Err(io::ErrorKind::InvalidData.into());
        }
        crate::platform::check_file_limit(size)?;

        let mut scratch = scratch_file()?;
        let mut buffer = vec![0; CHUNK as usize];
        let mut copied = 0;
        while copied < size {
            let end = deadline.min(Instant::now() + DEADLINE);
            let count = self.read_chunk(&mut buffer, cancel, end)?;
            if count <= 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            scratch.write_all(&buffer[..count as usize])?;
            copied += count as u64;
        }
        if cancel.load(Ordering::Acquire) || scratch.metadata()?.len() != size {
            return Err(io::ErrorKind::Interrupted.into());
        }
        self.verify_snapshot(size, deadline, cancel)?;
        scratch_reader(&scratch)
    }

    /// Check the same handle again on a hit, without downloading the complete song.
    pub(crate) fn verify_hit(&self, cancel: &AtomicBool) -> io::Result<()> {
        let size = self.size.load(Ordering::Acquire);
        self.verify_snapshot(size, Instant::now() + DEADLINE, cancel)
    }

    /// A zero-length request at EOF asks the helper to recheck the original before decoding.
    fn verify_snapshot(&self, size: u64, deadline: Instant, cancel: &AtomicBool) -> io::Result<()> {
        let mut request = [0; 12];
        request[..8].copy_from_slice(&size.to_be_bytes());
        self.send_request(&request)?;
        let mut response = [0; 2];
        self.receive_until(
            &mut response,
            deadline.min(Instant::now() + DEADLINE),
            cancel,
        )?;
        if &response != b"OK" {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(())
    }
}

#[cfg(unix)]
pub(super) use crate::platform::independent_file as scratch_reader;
#[cfg(windows)]
pub(super) use crate::platform::windows::scratch_reader;

/// A nameless temporary file is reclaimed on all return paths and process exit.
#[cfg(unix)]
pub(super) fn scratch_file() -> io::Result<File> {
    tempfile::tempfile()
}

/// Allow independent read cursors while Windows owns deletion on last close.
#[cfg(windows)]
pub(super) fn scratch_file() -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_TEMPORARY, FILE_FLAG_DELETE_ON_CLOSE, FILE_SHARE_DELETE, FILE_SHARE_READ,
    };
    let scratch = tempfile::Builder::new()
        .disable_cleanup(true)
        .make(|path| {
            File::options()
                .read(true)
                .write(true)
                .create_new(true)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
                .custom_flags(FILE_ATTRIBUTE_TEMPORARY | FILE_FLAG_DELETE_ON_CLOSE)
                .open(path)
        })?;
    Ok(scratch.into_file())
}

/// The decoder and hasher must be able to reopen the read-only snapshot independently.
#[test]
fn scratch_allows_independent_readers() {
    use std::io::Read;
    let mut scratch = scratch_file().unwrap();
    scratch.write_all(b"audio").unwrap();
    let mut file = scratch_reader(&scratch).expect("first cursor");
    drop(scratch);
    let mut reader = crate::platform::independent_file(&file).expect("second cursor");
    let mut bytes = [0; 5];
    file.read_exact(&mut bytes).unwrap();
    assert_eq!(bytes, *b"audio");
    reader.read_exact(&mut bytes).unwrap();
    assert_eq!(bytes, *b"audio");
    assert!(reader.write_all(b"write").is_err());
}
