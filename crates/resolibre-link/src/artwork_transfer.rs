//! One fixed-size RGB cover per player, interleaved with commands and queue pages.
use crate::{RGB, State};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

// Leave space for a worst-case queue page and the Noise authentication tag.
const CHUNK: usize = 32768;
const SIZE: usize = RGB / 3 * 4;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Piece {
    start: usize,
    data: String,
}

#[derive(Default)]
pub(super) struct Sender {
    previous: Option<Arc<str>>,
    revision: Option<u64>,
    offset: usize,
}

impl Sender {
    /// Restart on replacement, including a late cover after a track change.
    pub fn next(&mut self, state: &State) -> Option<Piece> {
        let changed = match (&self.previous, &state.cover) {
            (Some(old), Some(new)) => !Arc::ptr_eq(old, new),
            (None, None) => false,
            _ => true,
        };
        if self.revision != Some(state.revision) || changed {
            self.revision = Some(state.revision);
            self.previous = state.cover.clone();
            self.offset = 0;
        }
        let start = self.offset;
        let cover = self.previous.as_deref().unwrap_or_default();
        if start >= SIZE {
            return None;
        }
        if cover.is_empty() {
            self.offset = SIZE;
            return Some(Piece {
                start,
                data: String::new(),
            });
        }
        self.offset += CHUNK;
        let data = cover.get(start..self.offset)?.to_owned();
        Some(Piece { start, data })
    }
}

#[derive(Default)]
pub(super) struct Receiver {
    revision: Option<u64>,
    partial: String,
    complete: Option<Arc<str>>,
}

impl Receiver {
    /// Reject gaps, stale continuations and non-RGB payloads. Never publish partial pixels.
    pub fn accept(&mut self, revision: u64, part: Option<Piece>) -> Option<Option<Arc<str>>> {
        if self.revision != Some(revision) {
            self.revision = Some(revision);
            self.complete = None;
            self.partial.clear();
        }
        let Some(Piece { start, data }) = part else {
            return Some(self.complete.clone());
        };
        if start == 0 {
            self.partial.clear();
            self.complete = None;
            if data.is_empty() {
                self.complete = Some("".into());
                return Some(self.complete.clone());
            }
        }
        // RGB is a multiple of three bytes, hence there is no base64 padding.
        if self.partial.len() != start
            || data.len() != CHUNK
            || start > SIZE - CHUNK
            || !data
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/'))
        {
            return None;
        }
        self.partial.push_str(&data);
        if self.partial.len() == SIZE {
            self.complete = Some(std::mem::take(&mut self.partial).into());
        }
        Some(self.complete.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// No earlier track or out-of-order record can contribute bytes to a later cover.
    #[test]
    fn interrupted_cover_is_discarded() {
        let mut tx = Sender::default();
        let mut rx = Receiver::default();
        let mut state = State {
            cover: Some("A".repeat(SIZE).into()),
            ..Default::default()
        };
        assert_eq!(rx.accept(0, tx.next(&state)), Some(None));
        assert!(rx.accept(1, tx.next(&state)).is_none());
        assert!(
            rx.accept(
                1,
                Some(Piece {
                    start: 0,
                    data: "!".repeat(CHUNK)
                })
            )
            .is_none()
        );
        state.revision = 1;
        state.cover = Some("B".repeat(SIZE).into());
        for _ in 1..SIZE / CHUNK {
            assert_eq!(rx.accept(1, tx.next(&state)), Some(None));
        }
        assert_eq!(rx.accept(1, tx.next(&state)), Some(state.cover.clone()));
        assert!(tx.next(&state).is_none());
        assert_eq!(rx.accept(2, None), Some(None));
    }
}
