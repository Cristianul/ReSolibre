//! Share original stream bytes between playback and analysis, even without an ETag.
use super::{CHUNK, Source, analysis};
use std::fs::File;
use std::io::{self, Write};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const MAX_BYTES: u64 = 48 * 1024 * 1024;
const UNSTAMPED_JELLYFIN_BYTES: u64 = 96 * 1024 * 1024;

/// Only the demux thread fills blocks. A seek never waits for the analysis reader.
pub(crate) struct PlaybackBuffer {
    size: u64,
    pub(crate) facts: Option<[u8; 32]>,
    blocks: Box<[OnceLock<Vec<u8>>]>,
}

impl PlaybackBuffer {
    /// Reserve just the block table. Larger files use the rolling demux cache alone.
    pub(super) fn new(size: u64, facts: Option<[u8; 32]>, jellyfin: bool) -> Option<Self> {
        // Without a strong ETag a second transfer cannot establish playback identity.
        let limit = if jellyfin && facts.is_none() {
            UNSTAMPED_JELLYFIN_BYTES
        } else {
            MAX_BYTES
        };
        if !(1..=limit).contains(&size) {
            return None;
        }
        let blocks = (0..size.div_ceil(CHUNK)).map(|_| OnceLock::new()).collect();
        Some(Self {
            size,
            facts,
            blocks,
        })
    }

    /// Only extended buffers need more forward packet space to reach the final block.
    pub(crate) fn extended_read_ahead(&self) -> Option<u64> {
        (self.size > MAX_BYTES).then_some(UNSTAMPED_JELLYFIN_BYTES)
    }

    /// Fetch a missing aligned block once, then return only the requested portion.
    pub(super) fn read(&self, source: &Source, output: &mut [u8], end: Instant) -> io::Result<i64> {
        if source.cancelled.load(Ordering::Acquire) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let offset = source.offset.load(Ordering::Acquire);
        if offset == self.size || output.is_empty() {
            return Ok(0);
        }
        let index = (offset / CHUNK) as usize;
        let slot = self.blocks.get(index).ok_or(io::ErrorKind::InvalidInput)?;
        if slot.get().is_none() {
            let start = index as u64 * CHUNK;
            let length = CHUNK.min(self.size - start) as usize;
            let mut bytes = vec![0; length];
            source.offset.store(start, Ordering::Release);
            let mut filled = 0;
            while filled < length {
                let count = source.read_chunk(&mut bytes[filled..], &source.cancelled, end)?;
                if count <= 0 {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
                filled += count as usize;
            }
            slot.set(bytes).map_err(|_| io::ErrorKind::InvalidData)?;
        }
        let bytes = slot.get().ok_or(io::ErrorKind::InvalidData)?;
        let remaining = &bytes[(offset % CHUNK) as usize..];
        let count = remaining.len().min(output.len());
        output[..count].copy_from_slice(&remaining[..count]);
        source
            .offset
            .store(offset + count as u64, Ordering::Release);
        Ok(count as i64)
    }

    /// The analysis worker waits briefly for read-ahead. A seek can leave holes,
    /// so fall back to the independent verified reader if the buffer stops advancing.
    pub(crate) fn snapshot(&self, cancel: &AtomicBool) -> io::Result<Option<File>> {
        let deadline = Instant::now() + Duration::from_secs(120);
        let mut idle = Instant::now();
        for slot in &self.blocks {
            while slot.get().is_none() {
                if cancel.load(Ordering::Acquire) {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                if Instant::now() >= deadline || idle.elapsed() >= Duration::from_secs(4) {
                    return Ok(None);
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            idle = Instant::now();
        }

        if cancel.load(Ordering::Acquire) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        crate::platform::check_file_limit(self.size)?;
        let mut scratch = analysis::scratch_file()?;
        for slot in &self.blocks {
            if cancel.load(Ordering::Acquire) {
                return Err(io::ErrorKind::Interrupted.into());
            }
            scratch.write_all(slot.get().ok_or(io::ErrorKind::UnexpectedEof)?)?;
        }
        if scratch.metadata()?.len() != self.size {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        analysis::scratch_reader(&scratch).map(Some)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    /// Only unstamped Jellyfin streams may retain more than the standard 48 MiB.
    #[test]
    fn extended_buffer_requires_unstamped_jellyfin() {
        let small = PlaybackBuffer::new(MAX_BYTES, None, true).unwrap();
        assert_eq!(small.extended_read_ahead(), None);
        assert!(PlaybackBuffer::new(MAX_BYTES + 1, Some([1; 32]), true).is_none());
        assert!(PlaybackBuffer::new(MAX_BYTES + 1, None, false).is_none());

        let large = PlaybackBuffer::new(96 << 20, None, true).unwrap();
        assert_eq!(large.extended_read_ahead(), Some(96 << 20));
        assert!(large.blocks.iter().all(|block| block.get().is_none()));
        assert!(PlaybackBuffer::new((96 << 20) + 1, None, true).is_none());
    }

    /// A partial or cancelled transfer cannot become an analysis input. No bytes cross streams.
    #[test]
    fn snapshots_are_complete_bounded_and_private() {
        assert!(PlaybackBuffer::new(0, None, false).is_none());
        assert!(PlaybackBuffer::new(MAX_BYTES + 1, None, false).is_none());
        let size = CHUNK + 1;
        let first = PlaybackBuffer::new(size, None, false).unwrap();
        let other = PlaybackBuffer::new(size, None, false).unwrap();
        first.blocks[1].set(vec![9]).unwrap();
        let cancel = AtomicBool::new(true);
        assert!(first.snapshot(&cancel).is_err());
        first.blocks[0].set(vec![7; CHUNK as usize]).unwrap();
        assert!(first.snapshot(&cancel).is_err());
        cancel.store(false, Ordering::Release);
        let mut file = first.snapshot(&cancel).unwrap().unwrap();
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes.len() as u64, size);
        assert!(bytes[..CHUNK as usize].iter().all(|value| *value == 7));
        assert_eq!(bytes.last(), Some(&9));
        assert!(file.write_all(b"write").is_err());
        assert!(other.blocks.iter().all(|block| block.get().is_none()));
    }
}
