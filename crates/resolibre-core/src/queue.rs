//! Reusable temporary-queue policy; consumers dispatch actions by occurrence identity.

mod order;
use order::ShuffleOrder;
pub use order::{Advance, RepeatMode};
use std::sync::Arc;

pub const MAX_QUEUE_ITEMS: usize = 50_000;

/// One action vocabulary for UI, tests and future keyboard/remote consumers.
pub enum QueueAction {
    Select(u64),
    Remove(u64),
    Move { id: u64, forward: bool },
    MoveTo { id: u64, target: u64, after: bool },
    SetShuffle(bool),
    SetRepeat(RepeatMode),
    ToggleShuffle,
    CycleRepeat,
}

/// An occurrence retains identity even when the same source appears twice.
#[derive(Clone, Debug)]
pub struct QueueEntry<T> {
    pub id: u64,
    pub source: T,
}

/// Owns order and selection; the source adapter supplies its own payload type.
#[derive(Clone, Debug)]
pub struct Queue<T> {
    entries: Vec<QueueEntry<T>>,
    current: Option<usize>,
    next_id: u64,
    shuffle: bool,
    repeat: RepeatMode,
    order: ShuffleOrder,
    playback: Option<Arc<[usize]>>,
    ranks: Vec<usize>,
    playback_revision: u64,
}

impl<T> Default for Queue<T> {
    /// Creates an empty session whose occurrence IDs are never path-derived.
    fn default() -> Self {
        Self::with_seed(1)
    }
}

impl<T> Queue<T> {
    /// Creates a portable queue with reproducible shuffle; the runtime supplies a fresh seed.
    pub fn with_seed(seed: u64) -> Self {
        Self {
            entries: Vec::new(),
            current: None,
            next_id: 1,
            shuffle: false,
            repeat: RepeatMode::Off,
            order: ShuffleOrder::new(seed),
            playback: None,
            ranks: Vec::new(),
            playback_revision: 0,
        }
    }

    /// Install a complete traversal of manual indices without moving sources or selection.
    /// Invalid permutations leave the previous order intact. Edits invalidate the mapping.
    pub fn set_playback_order(&mut self, order: Option<Arc<[usize]>>) -> bool {
        match (&self.playback, &order) {
            (None, None) => return true,
            (Some(old), Some(new)) if Arc::ptr_eq(old, new) => return true,
            _ => {}
        }

        let mut ranks = Vec::new();
        if let Some(indices) = &order {
            if indices.len() != self.entries.len() {
                return false;
            }
            ranks.resize(indices.len(), usize::MAX);
            for (position, &index) in indices.iter().enumerate() {
                if index >= ranks.len() || ranks[index] != usize::MAX {
                    return false;
                }
                ranks[index] = position;
            }
        }
        self.ranks = ranks;
        self.playback = order;
        self.playback_revision = self.playback_revision.wrapping_add(1);
        true
    }

    /// Invalidate cached successors even when only the presentation keys changed.
    pub fn playback_revision(&self) -> u64 {
        self.playback_revision
    }

    /// Adds a whole bounded batch or rejects it without changing the queue.
    pub fn append(&mut self, sources: Vec<T>) -> bool {
        if sources.len() > MAX_QUEUE_ITEMS.saturating_sub(self.entries.len()) {
            return false;
        }
        let Some(next_id) = self.next_id.checked_add(sources.len() as u64) else {
            return false;
        };
        if !sources.is_empty() {
            self.set_playback_order(None);
        }
        for source in sources {
            self.entries.push(QueueEntry {
                id: self.next_id,
                source,
            });
            if self.shuffle {
                self.order.append(self.next_id);
            }
            self.next_id += 1;
        }
        self.next_id = next_id;
        true
    }

    /// Replaces a bounded batch atomically, preserving modes and never reusing occurrence IDs.
    pub fn replace(&mut self, sources: Vec<T>) -> bool {
        self.replace_selection(sources, Some(0))
    }

    /// Restore a complete queue, including an empty Library or one with no current track.
    pub fn replace_selection(&mut self, sources: Vec<T>, current: Option<usize>) -> bool {
        if current.is_some_and(|index| index >= sources.len())
            || sources.len() > MAX_QUEUE_ITEMS
            || self.next_id.checked_add(sources.len() as u64).is_none()
        {
            return false;
        }

        self.set_playback_order(None);
        self.entries.clear();
        self.current = None;
        self.order.clear();
        self.append(sources);
        if let Some(index) = current {
            self.select(index);
        }
        true
    }

    /// Reads ordered occurrences without allowing an independent external queue.
    pub fn entries(&self) -> &[QueueEntry<T>] {
        &self.entries
    }

    /// Returns the selected index, even while stopped, ended or failed.
    pub fn current(&self) -> Option<usize> {
        self.current
    }

    /// Selects only an existing occurrence; invalid requests preserve selection.
    pub fn select(&mut self, index: usize) -> bool {
        if index >= self.entries.len() {
            return false;
        }
        if self.shuffle && self.current != Some(index) {
            self.order.select(self.entries[index].id);
        }
        self.current = Some(index);
        true
    }

    /// Resolves a stable occurrence, rejecting stale IDs rather than selecting another row.
    pub fn index_of(&self, id: u64) -> Option<usize> {
        // An unedited import is contiguous, including after a replacement.
        let first = self.entries.first()?.id;
        if let Some(offset) = id.checked_sub(first)
            && let Ok(index) = usize::try_from(offset)
            && self.entries.get(index).is_some_and(|entry| entry.id == id)
        {
            return Some(index);
        }
        self.entries.iter().position(|entry| entry.id == id)
    }

    /// Returns the selected occurrence identity independently of its current position.
    pub fn current_id(&self) -> Option<u64> {
        self.current.map(|index| self.entries[index].id)
    }

    /// Removes only a queue occurrence, never its source. Selects the following item
    /// (or the last remaining item) when removing the current one; does not start audio.
    pub fn remove(&mut self, id: u64) -> bool {
        self.remove_many(&std::collections::HashSet::from([id]))
    }

    /// Remove each occurrence once, keeping the nearest surviving successor or the final row.
    pub fn remove_many(&mut self, ids: &std::collections::HashSet<u64>) -> bool {
        let before = self.entries.len();
        let removed_current = self.current_id().is_some_and(|id| ids.contains(&id));
        let selected = self.current.and_then(|index| {
            let position = self.playback_position(index);
            let candidates = (position..before).chain((0..position).rev());
            candidates
                .map(|rank| self.entries[self.manual_index(rank)].id)
                .find(|id| !ids.contains(id))
        });

        self.entries.retain(|entry| !ids.contains(&entry.id));
        if self.entries.len() == before {
            return false;
        }
        self.set_playback_order(None);
        self.current = selected.and_then(|id| self.index_of(id));
        self.order.remove(ids);
        if self.shuffle && removed_current {
            self.reset_order();
        }
        true
    }

    /// Moves an occurrence one position, preserving the selected identity and bounds.
    pub fn move_adjacent(&mut self, id: u64, forward: bool) -> bool {
        let Some(index) = self.index_of(id) else {
            return false;
        };
        let neighbour = if forward {
            index.checked_add(1)
        } else {
            index.checked_sub(1)
        };
        let Some(neighbour) = neighbour.filter(|next| *next < self.entries.len()) else {
            return false;
        };
        let selected = self.current_id();
        self.set_playback_order(None);
        self.entries.swap(index, neighbour);
        self.current = selected.and_then(|id| self.index_of(id));
        true
    }

    /// Relocates one occurrence relative to another, preserving playback and shuffle history.
    /// Stale identities and self-drops are rejected without mutation.
    pub fn move_to(&mut self, id: u64, target: u64, after: bool) -> bool {
        let (Some(source), Some(destination)) = (self.index_of(id), self.index_of(target)) else {
            return false;
        };
        if source == destination {
            return false;
        }
        let insertion = destination + usize::from(after);
        let insertion = if source < insertion {
            insertion - 1
        } else {
            insertion
        };
        if insertion == source {
            return false;
        }
        let current = self.current_id();
        self.set_playback_order(None);
        let entry = self.entries.remove(source);
        self.entries.insert(insertion, entry);
        self.current = current.and_then(|id| self.index_of(id));
        true
    }

    /// Returns confirmed Shuffle mode; the visible queue order remains unchanged.
    pub fn shuffle(&self) -> bool {
        self.shuffle
    }

    /// Returns confirmed repeat policy independently of playback state.
    pub fn repeat(&self) -> RepeatMode {
        self.repeat
    }

    /// Changes traversal mode without changing current selection; repeated sets are idempotent.
    pub fn set_shuffle(&mut self, enabled: bool) {
        if self.shuffle == enabled {
            return;
        }
        self.shuffle = enabled;
        if enabled {
            self.reset_order();
        } else {
            self.order.clear();
        }
    }

    /// Changes repeat behavior without resetting pending shuffle work or history.
    pub fn set_repeat(&mut self, mode: RepeatMode) {
        self.repeat = mode;
    }

    /// Reports navigation from the same policy used by native execution, without mutation.
    pub fn can_advance(&self, reason: Advance) -> bool {
        if reason == Advance::Ended && self.repeat == RepeatMode::One {
            return self.current.is_some();
        }
        if self.shuffle {
            if reason == Advance::Previous {
                return self.order.can_previous();
            }
            return self
                .order
                .can_next(self.repeat == RepeatMode::All, !self.entries.is_empty());
        }
        self.ordered_target(reason).is_some()
    }

    /// Predict natural completion without advancing shuffle history or cloning media paths.
    pub fn next_on_end(&self) -> Option<usize> {
        if self.repeat == RepeatMode::One {
            return self.current;
        }
        if !self.shuffle {
            return self.ordered_target(Advance::Ended);
        }
        let mut order = self.order.clone();
        let id = order.next(
            &self.ids(),
            self.current_id(),
            self.repeat == RepeatMode::All,
        )?;
        self.index_of(id)
    }

    /// Selects the next policy target; natural EOF alone honors Repeat One.
    pub fn advance(&mut self, reason: Advance) -> Option<usize> {
        if reason == Advance::Ended && self.repeat == RepeatMode::One {
            return self.current;
        }
        let target = if self.shuffle {
            let id = if reason == Advance::Previous {
                self.order.previous()?
            } else {
                self.order.next(
                    &self.ids(),
                    self.current_id(),
                    self.repeat == RepeatMode::All,
                )?
            };
            self.index_of(id)?
        } else {
            self.ordered_target(reason)?
        };
        self.current = Some(target);
        Some(target)
    }

    /// Resolve a source index to its rank in the active Library order.
    fn playback_position(&self, index: usize) -> usize {
        self.ranks.get(index).copied().unwrap_or(index)
    }

    /// Resolve a playback rank to the original queue entry.
    fn manual_index(&self, position: usize) -> usize {
        self.playback
            .as_ref()
            .map_or(position, |indices| indices[position])
    }

    /// Return the manual index corresponding to the next ordered row.
    fn ordered_target(&self, reason: Advance) -> Option<usize> {
        let position = self.ordered_position(reason)?;
        Some(self.manual_index(position))
    }

    /// Resolve navigation and Repeat All wrapping in playback order.
    fn ordered_position(&self, reason: Advance) -> Option<usize> {
        if self.entries.is_empty() {
            return None;
        }
        let Some(index) = self.current.map(|i| self.playback_position(i)) else {
            return if reason == Advance::Previous {
                None
            } else {
                Some(0)
            };
        };
        if reason == Advance::Previous {
            if index > 0 {
                return Some(index - 1);
            }
            if self.repeat == RepeatMode::All {
                return Some(self.entries.len() - 1);
            }
        } else {
            if index + 1 < self.entries.len() {
                return Some(index + 1);
            }
            if self.repeat == RepeatMode::All {
                return Some(0);
            }
        }
        None
    }

    /// Collects only bounded occurrence IDs; source data stays out of traversal state.
    fn ids(&self) -> Vec<u64> {
        self.entries.iter().map(|entry| entry.id).collect()
    }

    /// Anchors a fresh shuffle pass at the current occurrence after mode/current removal changes.
    fn reset_order(&mut self) {
        self.order.reset(&self.ids(), self.current_id());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// All traversal consumers use the same ranks, while shuffle owns its history.
    #[test]
    fn library_order_controls_navigation_and_predictions() {
        let mut queue = Queue::default();
        queue.append(vec!["z", "a", "m", "m"]);
        assert!(queue.set_playback_order(Some(Arc::from([1, 2, 3, 0]))));
        assert_eq!(queue.next_on_end(), Some(1));
        assert_eq!(queue.advance(Advance::Next), Some(1));
        assert!(!queue.can_advance(Advance::Previous));
        assert_eq!(queue.advance(Advance::Ended), Some(2));
        queue.set_repeat(RepeatMode::One);
        assert_eq!(queue.next_on_end(), Some(2));
        assert_eq!(queue.advance(Advance::Next), Some(3));
        assert_eq!(queue.advance(Advance::Next), Some(0));
        assert!(!queue.can_advance(Advance::Next));
        queue.set_repeat(RepeatMode::All);
        assert_eq!(queue.advance(Advance::Ended), Some(1));
        assert_eq!(queue.advance(Advance::Previous), Some(0));
        queue.set_shuffle(true);
        let predicted = queue.next_on_end();
        assert_eq!(queue.advance(Advance::Next), predicted);
        assert_eq!(queue.advance(Advance::Previous), Some(0));
        queue.set_shuffle(false);
        queue.set_playback_order(None);
        assert_eq!(queue.advance(Advance::Previous), Some(3));
    }

    /// Invalid permutations and stale ranks cannot redirect selection after edits.
    #[test]
    fn playback_order_validates_indices_and_preserves_surviving_successor() {
        let mut queue = Queue::default();
        queue.replace(vec!["z", "a", "m"]);
        queue.select(2);
        assert!(queue.set_playback_order(Some(Arc::from([1, 2, 0]))));
        for invalid in [vec![0], vec![1, 1, 0], vec![0, 1, 3]] {
            assert!(!queue.set_playback_order(Some(invalid.into())));
            assert_eq!(queue.next_on_end(), Some(0));
        }
        assert!(queue.remove(queue.current_id().unwrap()));
        assert_eq!(queue.current(), Some(0));
        assert_eq!(queue.next_on_end(), Some(1));
    }

    /// Repeated sources retain distinct identities and navigation never wraps.
    #[test]
    fn repeated_entries_and_boundaries() {
        let mut queue = Queue::default();
        assert!(!queue.can_advance(Advance::Next));
        assert!(queue.append(vec!["same", "same"]));
        assert_ne!(queue.entries()[0].id, queue.entries()[1].id);
        assert!(queue.select(0));
        assert!(!queue.can_advance(Advance::Previous));
        assert!(queue.can_advance(Advance::Next));
        assert!(!queue.select(3));
        assert_eq!(queue.current(), Some(0));
        assert!(queue.select(1));
        assert!(!queue.can_advance(Advance::Next));
    }

    /// Oversized batches are atomic, preserving selection and existing IDs.
    #[test]
    fn refuses_queue_overflow() {
        let mut queue = Queue::default();
        assert!(queue.append(vec![0; MAX_QUEUE_ITEMS]));
        assert!(queue.select(7));
        assert!(!queue.append(vec![1]));
        assert_eq!(queue.entries().len(), MAX_QUEUE_ITEMS);
        assert_eq!(queue.current(), Some(7));
    }
    /// Editing duplicate sources preserves selected identity; stale IDs never hit neighbours.
    #[test]
    fn edits_preserve_identity_and_reject_stale_occurrences() {
        let mut queue = Queue::default();
        assert!(queue.append(vec!["same", "same", "third"]));
        let first = queue.entries()[0].id;
        let second = queue.entries()[1].id;
        let third = queue.entries()[2].id;
        assert!(queue.select(1));
        assert!(queue.move_adjacent(second, false));
        assert_eq!(queue.current_id(), Some(second));
        assert_eq!(queue.current(), Some(0));
        assert!(!queue.move_adjacent(second, false));
        assert!(queue.remove(first));
        assert_eq!(queue.current_id(), Some(second));
        assert!(!queue.remove(first));
        assert!(!queue.move_adjacent(first, true));
        assert_eq!(queue.index_of(first), None);
        assert!(queue.remove(second));
        assert_eq!(queue.current_id(), Some(third));
        assert!(queue.remove(third));
        assert_eq!(queue.current(), None);
        assert!(queue.append(vec!["same"]));
        assert!(queue.entries()[0].id > third);
        assert_eq!(queue.current(), None);
    }

    /// Relative moves preserve playback identity/modes and reject stale/self/no-op targets.
    #[test]
    fn relative_moves_are_atomic_and_identity_based() {
        let mut queue = Queue::default();
        queue.append(vec!["same", "same", "last", "fourth"]);
        let ids: Vec<_> = queue.entries().iter().map(|entry| entry.id).collect();
        queue.select(0);
        queue.set_shuffle(true);
        queue.set_repeat(RepeatMode::All);
        assert!(queue.move_to(ids[0], ids[3], true));
        assert_eq!(queue.current(), Some(3));
        assert_eq!(queue.current_id(), Some(ids[0]));
        assert!(queue.move_to(ids[0], ids[1], false));
        assert_eq!(queue.current(), Some(0));
        assert!(!queue.move_to(ids[0], ids[1], false));
        assert!(!queue.move_to(ids[0], ids[0], true));
        assert!(!queue.move_to(u64::MAX, ids[0], true));
        assert!(!queue.move_to(ids[0], u64::MAX, true));
        assert_eq!(
            queue
                .entries()
                .iter()
                .map(|entry| entry.id)
                .collect::<Vec<_>>(),
            ids
        );
        assert!(queue.shuffle());
        assert_eq!(queue.repeat(), RepeatMode::All);
    }

    /// Replacement preserves modes, resets traversal and rejects invalid batches without mutation.
    #[test]
    fn replacement_is_atomic_and_never_reuses_ids() {
        let mut queue = Queue::default();
        queue.append(vec![1, 2]);
        queue.select(1);
        queue.set_shuffle(true);
        queue.set_repeat(RepeatMode::All);
        let old_id = queue.current_id().unwrap();
        assert!(!queue.replace(Vec::new()));
        assert!(!queue.replace(vec![3; MAX_QUEUE_ITEMS + 1]));
        assert_eq!(queue.current_id(), Some(old_id));
        assert!(queue.replace(vec![4, 5]));
        assert!(queue.shuffle());
        assert_eq!(queue.repeat(), RepeatMode::All);
        assert_eq!(queue.current(), Some(0));
        assert!(queue.current_id().unwrap() > old_id);
        assert_eq!(queue.index_of(old_id), None);
        assert!(queue.advance(Advance::Next).is_some());
        assert!(!queue.replace_selection(vec![6], Some(1)));
        assert_eq!(queue.entries().len(), 2);
        assert!(queue.replace_selection(vec![7], None));
        assert_eq!(queue.current(), None);
        assert!(queue.replace_selection(vec![], None));
        assert!(queue.entries().is_empty());
    }

    /// Removing the last selected row falls back to its predecessor; earlier edits keep identity.
    #[test]
    fn removing_rows_keeps_selection_valid() {
        let mut queue = Queue::default();
        assert!(queue.append(vec![1, 2, 3]));
        let ids: Vec<_> = queue.entries().iter().map(|entry| entry.id).collect();
        assert!(queue.select(2));
        assert!(queue.move_adjacent(ids[0], true));
        assert_eq!(queue.current_id(), Some(ids[2]));
        assert!(queue.remove(ids[2]));
        assert_eq!(queue.current_id(), Some(ids[0]));
        assert!(queue.remove(ids[1]));
        assert_eq!(queue.current(), Some(0));
    }

    /// Repeated predictions never consume a shuffle item, including at a repeat boundary.
    #[test]
    fn end_prediction_matches_playback() {
        for shuffle in [false, true] {
            for repeat in [RepeatMode::Off, RepeatMode::One, RepeatMode::All] {
                let mut queue = Queue::with_seed(73);
                queue.append(vec![1, 2, 3]);
                queue.select(1);
                queue.set_shuffle(shuffle);
                queue.set_repeat(repeat);
                for _ in 0..8 {
                    let predicted = queue.next_on_end();
                    assert_eq!(queue.next_on_end(), predicted);
                    assert_eq!(queue.advance(Advance::Ended), predicted);
                }
            }
        }
    }
}

#[cfg(test)]
mod order_tests;
