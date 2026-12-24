//! Queue-owned tag labels and one current cover; late results cannot relabel another occurrence.

use super::Snapshot;
use crate::metadata::Job;
use resolibre_core::queue::Queue;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;

struct Pending {
    id: u64,
    cover: bool,
    job: Job,
}

#[derive(Default)]
struct CachedMetadata {
    title: Option<String>,
    search_text: String,
    duration_seconds: Option<u32>,
    lossless: bool,
    refresh_codec: bool,
}

#[derive(Default)]
pub(super) struct MetadataRuntime {
    persistent: Option<Arc<crate::analysis_cache::CacheConfig>>,
    labels: HashMap<u64, CachedMetadata>,
    pending: Option<Pending>,
    network_queue: VecDeque<u64>,
    network_pending: HashSet<u64>,
    local_cursor: usize,
    network_probe: Option<(u64, Job)>,
    warmup: Option<Job<crate::metadata::WarmMetadata>>,
    warm_requested: bool,
    deferred_network: Vec<u64>,
    references: HashMap<u64, [u8; 32]>,
    current: Option<u64>,
    cover_attempted: bool,
    preview: Option<u64>,
    preview_attempted: bool,
    warned: bool,
}

impl MetadataRuntime {
    /// Shares storage configuration without opening files on the session thread.
    pub fn new(persistent: Option<Arc<crate::analysis_cache::CacheConfig>>) -> Self {
        Self {
            persistent,
            ..Self::default()
        }
    }

    /// Releases removed occurrences and their work; cache size never exceeds the bounded queue.
    pub fn retain(&mut self, queue: &Queue<PathBuf>, snapshot: &mut Snapshot) -> HashSet<u64> {
        let ids: HashSet<_> = queue.entries().iter().map(|entry| entry.id).collect();
        self.labels.retain(|id, _| ids.contains(id));
        self.deferred_network.retain(|id| ids.contains(id));
        self.references.retain(|id, _| ids.contains(id));
        self.warm_requested = true;
        self.publish_keys(queue, snapshot);
        self.network_queue.retain(|id| ids.contains(id));
        self.network_pending.retain(|id| ids.contains(id));
        self.local_cursor = 0;
        if let Some((id, job)) = &self.network_probe
            && !ids.contains(id)
        {
            job.cancel();
        }
        if self
            .pending
            .as_ref()
            .is_some_and(|pending| !ids.contains(&pending.id))
        {
            self.cancel_local();
        }
        self.select(queue.current_id(), snapshot);
        ids
    }

    /// Returns cached, sanitized tags or the shared filename fallback without probing synchronously.
    pub fn title(&self, id: u64, path: &Path) -> String {
        self.labels
            .get(&id)
            .and_then(|details| details.title.clone())
            .unwrap_or_else(|| super::display_title(path))
    }

    /// Includes the filename even when tags supply a different display title; no private directory is exposed.
    pub fn search_text(&self, id: u64, path: &Path) -> String {
        let filename = super::display_title(path).to_lowercase();
        match self.labels.get(&id) {
            Some(details) if !details.search_text.is_empty() => {
                format!("{filename}\n{}", details.search_text)
            }
            _ => filename,
        }
    }

    /// Include only confirmed lossless codecs, even for files with misleading extensions.
    pub fn lossless(&self, id: u64) -> bool {
        self.labels.get(&id).is_some_and(|details| details.lossless)
    }

    /// Returns source duration from the shared probe, independent of playback processing.
    pub fn duration_seconds(&self, id: u64) -> Option<u32> {
        self.labels
            .get(&id)
            .and_then(|details| details.duration_seconds)
    }

    /// Signal the single local reader without joining it on the playback control path.
    fn cancel_local(&self) {
        if let Some(pending) = &self.pending {
            pending.job.cancel();
        }
    }

    /// Clears old artwork immediately, prioritizing the newly selected track over background labels.
    pub fn select(&mut self, current: Option<u64>, snapshot: &mut Snapshot) {
        if self.current == current {
            return;
        }
        self.cancel_local();
        self.current = current;
        self.cover_attempted = current.is_some()
            && current == self.preview
            && self.preview_attempted
            && !snapshot.next_cover_pending;
        snapshot.tags = if current == self.preview {
            std::mem::take(&mut snapshot.next_tags)
        } else {
            Arc::default()
        };
        snapshot.cover = if current == self.preview {
            snapshot.next_cover.take()
        } else {
            None
        };
        snapshot.cover_pending = current.is_some() && !self.cover_attempted;
        snapshot.cover_revision += 1;
    }

    /// Preloads the retained next occurrence's cover with the same single bounded metadata job.
    pub fn preview(&mut self, next: Option<u64>, snapshot: &mut Snapshot) {
        if self.preview == next {
            return;
        }
        if self
            .pending
            .as_ref()
            .is_some_and(|pending| !pending.cover || Some(pending.id) == self.preview)
        {
            self.cancel_local();
        }
        self.preview = next;
        self.preview_attempted = false;
        snapshot.next_tags = Arc::default();
        snapshot.next_cover = None;
        snapshot.next_cover_pending = next.is_some();
        snapshot.next_cover_revision += 1;
    }

    /// Reopening an occurrence revalidates its source; repeated playback cannot reuse a replaced cover.
    pub fn reload(&mut self, snapshot: &mut Snapshot) {
        self.cancel_local();
        if let Some(id) = self.current {
            self.prioritize_network(id);
        }
        self.cover_attempted = false;
        snapshot.tags = Arc::default();
        snapshot.cover = None;
        snapshot.cover_pending = self.current.is_some();
        snapshot.cover_revision += 1;
    }

    /// Rebuild the compact session projection only on edits or login changes.
    pub fn publish_keys(&self, queue: &Queue<PathBuf>, snapshot: &mut Snapshot) {
        snapshot.saved.label_keys = if self.references.is_empty() {
            Arc::default()
        } else {
            queue
                .entries()
                .iter()
                .map(|entry| self.references.get(&entry.id).copied().unwrap_or_default())
                .collect::<Vec<_>>()
                .into()
        };
    }

    /// Bind an offline lookup to an occurrence. A changed account cannot inherit old labels.
    pub fn bind_key(&mut self, id: u64, key: [u8; 32]) -> bool {
        if key == [0; 32] {
            return false;
        }
        let previous = self.references.insert(id, key);
        if previous.is_some_and(|old| old != key) {
            self.labels.remove(&id);
            if let Some(job) = &self.warmup {
                job.cancel();
            }
            self.warm_requested = true;
            return true;
        }
        false
    }

    /// Hydrate every newly installed queue, including additions and playlist switches.
    fn restore_cached(&mut self, queue: &Queue<PathBuf>, snapshot: &mut Snapshot) -> bool {
        if self.warm_requested && self.warmup.is_none() {
            self.warm_requested = false;
            if let Some(config) = &self.persistent {
                let entries = queue
                    .entries()
                    .iter()
                    .filter(|entry| !self.labels.contains_key(&entry.id))
                    .filter_map(|entry| {
                        let reference = self.references.get(&entry.id).copied();
                        if reference.is_none() && crate::network::is_remote(&entry.source) {
                            return None;
                        }
                        Some((entry.id, entry.source.clone(), reference))
                    })
                    .collect::<Vec<_>>();
                if !entries.is_empty() {
                    self.warmup = Job::warm(entries, config.clone()).ok();
                }
            }
        }
        if let Some(warmup) = &mut self.warmup {
            let Some(result) = warmup.poll() else {
                return false;
            };
            let cancelled = warmup.is_cancelled();
            self.warmup = None;
            if !cancelled
                && let Ok(records) = result
                && !records.is_empty()
            {
                let ids: HashSet<_> = queue.entries().iter().map(|entry| entry.id).collect();
                for (id, details) in records {
                    if ids.contains(&id) && !self.labels.contains_key(&id) {
                        self.labels.insert(
                            id,
                            CachedMetadata {
                                title: details.title,
                                search_text: details.search_text,
                                duration_seconds: details.duration_seconds,
                                lossless: details.lossless == Some(true),
                                refresh_codec: details.lossless.is_none(),
                            },
                        );
                    }
                }
                for (track, entry) in Arc::make_mut(&mut snapshot.tracks)
                    .iter_mut()
                    .zip(queue.entries())
                {
                    track.title = self.title(entry.id, &entry.source);
                    track.search_text = self.search_text(entry.id, &entry.source);
                    track.duration_seconds = self.duration_seconds(entry.id);
                    track.lossless = self.lossless(entry.id);
                }
                snapshot.rebuild_playback_order();
                snapshot.queue_revision += 1;
            }
        }
        !self.warm_requested
    }

    /// A playlist switch keeps live access but defers indexing until offline labels have loaded.
    pub fn defer_network(&mut self, id: u64) {
        self.deferred_network.push(id);
    }

    /// Hand only genuine misses back to the authorized network indexer.
    pub fn take_network_misses(&mut self) -> Vec<u64> {
        if self.warm_requested || self.warmup.is_some() || self.deferred_network.is_empty() {
            return Vec::new();
        }
        let mut ids = std::mem::take(&mut self.deferred_network);
        ids.retain(|id| !self.labels.contains_key(id));
        ids
    }

    /// Reconnect retries missing tags once. No restored URI may start a probe on its own.
    pub fn queue_network(&mut self, id: u64) {
        if self.network_pending.insert(id) {
            self.network_queue.push_back(id);
        }
    }

    /// Promote only authorized, outstanding probes. Reap an interrupted reader before starting another.
    fn prioritize_network(&mut self, id: u64) {
        if !self.network_pending.contains(&id) {
            return;
        }
        if let Some((active, job)) = &self.network_probe {
            if *active == id && !job.is_cancelled() {
                return;
            }
            if !job.is_cancelled() {
                job.cancel();
                if self.network_pending.insert(*active) {
                    self.network_queue.push_front(*active);
                }
            }
        }
        self.network_queue.retain(|queued| *queued != id);
        self.network_queue.push_front(id);
    }

    /// Cancel header work without joining the reader on the control thread.
    pub fn cancel_network(&mut self) {
        self.deferred_network.clear();
        self.network_queue.clear();
        self.network_pending.clear();
        if let Some((_, job)) = &self.network_probe {
            job.cancel();
        }
    }

    /// One short header probe can index later rows while a long full analysis is running.
    pub fn tick_network(
        &mut self,
        queue: &Queue<PathBuf>,
        snapshot: &mut Snapshot,
        connections: &HashMap<u64, crate::network::Directory>,
    ) {
        if let Some((id, job)) = &mut self.network_probe {
            let Some(result) = job.poll() else { return };
            let id = *id;
            let cancelled = job.is_cancelled();
            self.network_probe = None;
            if !cancelled
                && let Ok(details) = result
                && let Some(index) = queue.index_of(id)
            {
                self.apply_details(queue, snapshot, index, false, Ok(details));
            }
        }

        let Some(id) = self.network_queue.pop_front() else {
            return;
        };
        if !self.network_pending.remove(&id) {
            return;
        }
        let Some(index) = queue.index_of(id) else {
            return;
        };
        let Some(folder) = connections.get(&id) else {
            return;
        };
        if let Ok(track) = folder.resolve(&queue.entries()[index].source)
            && let Ok(job) = Job::start_network(track, self.persistent.clone())
        {
            self.network_probe = Some((id, job));
        }
    }

    /// Discard stale results before updating the row, search index and selected artwork.
    pub fn network_details(
        &mut self,
        queue: &Queue<PathBuf>,
        snapshot: &mut Snapshot,
        id: u64,
        details: crate::metadata::Details,
    ) {
        // The complete file probe supersedes an earlier header-only request.
        if self.network_pending.remove(&id) {
            self.network_queue.retain(|queued| *queued != id);
        }
        if let Some((active, job)) = &self.network_probe
            && *active == id
        {
            job.cancel();
        }
        if let Some(index) = queue.index_of(id) {
            self.apply_details(queue, snapshot, index, true, Ok(details));
        }
    }

    /// Keep a decoded duration even if the optional tag helper could not read this container.
    pub fn network_duration(
        &mut self,
        queue: &Queue<PathBuf>,
        snapshot: &mut Snapshot,
        id: u64,
        seconds: f64,
    ) {
        let Some(index) = queue.index_of(id) else {
            return;
        };
        if !crate::network::is_remote(&queue.entries()[index].source)
            || !seconds.is_finite()
            || seconds <= 0.
        {
            return;
        }
        let seconds = seconds.floor() as u32;
        let label = self.labels.entry(id).or_default();
        if label.duration_seconds != Some(seconds) {
            label.duration_seconds = Some(seconds);
            if let Some(track) = Arc::make_mut(&mut snapshot.tracks).get_mut(index) {
                track.duration_seconds = Some(seconds);
                snapshot.queue_revision += 1;
            }
        }
    }

    /// Both probe paths publish sanitized fields through the same occurrence and revision checks.
    fn apply_details(
        &mut self,
        queue: &Queue<PathBuf>,
        snapshot: &mut Snapshot,
        index: usize,
        cover: bool,
        result: Result<crate::metadata::Details, ()>,
    ) {
        let id = queue.entries()[index].id;
        if cover && self.current == Some(id) {
            snapshot.cover_pending = false;
            snapshot.cover_revision += 1;
        }
        if cover && self.preview == Some(id) {
            snapshot.next_cover_pending = false;
            snapshot.next_cover_revision += 1;
        }
        match result {
            Ok(details) => {
                self.labels.insert(
                    id,
                    CachedMetadata {
                        title: details.title,
                        search_text: details.search_text,
                        duration_seconds: details.duration_seconds,
                        lossless: details.lossless == Some(true),
                        refresh_codec: false,
                    },
                );
                if cover && self.current == Some(id) {
                    snapshot.tags = Arc::new(details.tags.clone());
                    snapshot.cover = details.cover.clone();
                }
                if cover && self.preview == Some(id) {
                    snapshot.next_tags = Arc::new(details.tags);
                    snapshot.next_cover = details.cover;
                }
            }
            Err(()) => {
                self.labels.entry(id).or_default().refresh_codec = false;
                if !self.warned {
                    self.warned = true;
                    eprintln!("warn: some track metadata unavailable; using display fallbacks");
                }
            }
        }
        let title = self.title(id, &queue.entries()[index].source);
        let search_text = self.search_text(id, &queue.entries()[index].source);
        let duration_seconds = self.duration_seconds(id);
        let lossless = self.lossless(id);
        if let Some(track) = snapshot.tracks.get(index)
            && (track.title != title
                || track.search_text != search_text
                || track.duration_seconds != duration_seconds
                || track.lossless != lossless)
        {
            // The UI can still own the previous labels. Copy only on a visible change.
            let track = &mut Arc::make_mut(&mut snapshot.tracks)[index];
            track.title = title;
            track.search_text = search_text;
            track.duration_seconds = duration_seconds;
            track.lossless = lossless;
            snapshot.reposition_track(index);
            snapshot.queue_revision += 1;
        }
    }

    /// Polls one job and schedules current artwork before unprobed playlist rows; playback never waits.
    pub fn tick(&mut self, queue: &Queue<PathBuf>, snapshot: &mut Snapshot) {
        self.select(queue.current_id(), snapshot);
        let warmed = self.restore_cached(queue, snapshot);
        if let Some(pending) = self.pending.as_mut() {
            let Some(result) = pending.job.poll() else {
                return;
            };
            let id = pending.id;
            let cover = pending.cover;
            let cancelled = pending.job.is_cancelled();
            self.pending = None;
            if !cancelled && let Some(index) = queue.index_of(id) {
                self.apply_details(queue, snapshot, index, cover, result);
            }
        }
        let local = |index: &usize| !crate::network::is_remote(&queue.entries()[*index].source);
        let current = queue
            .current()
            .filter(local)
            .filter(|_| !self.cover_attempted);
        // A selected file need not wait for a stat of every other file in the Library.
        if !warmed && current.is_none() {
            return;
        }
        let preview = self
            .preview
            .filter(|_| !self.preview_attempted)
            .and_then(|id| queue.index_of(id))
            .filter(local);
        let index = current.or(preview).or_else(|| {
            // Do not rescan a large remote-only Library on every transport tick.
            while let Some(entry) = queue.entries().get(self.local_cursor) {
                let index = self.local_cursor;
                // Older profiles already have text. Fill missing codec facts progressively
                // through the existing single metadata worker, independent of filters.
                let missing = self
                    .labels
                    .get(&entry.id)
                    .is_none_or(|label| label.refresh_codec);
                if missing && !crate::network::is_remote(&entry.source) {
                    // Advance after publication so a cancelled probe can still be retried.
                    return Some(index);
                }
                self.local_cursor += 1;
            }
            None
        });
        let Some(index) = index else {
            return;
        };
        let entry = &queue.entries()[index];
        let cover = current.is_some() || preview == Some(index);
        if current.is_some() {
            self.cover_attempted = true;
        } else if preview == Some(index) {
            self.preview_attempted = true;
        }
        match Job::start_cached(entry.source.clone(), cover, self.persistent.clone()) {
            Ok(job) => {
                self.pending = Some(Pending {
                    id: entry.id,
                    cover,
                    job,
                })
            }
            Err(()) => {
                self.labels.entry(entry.id).or_default().refresh_codec = false;
                if cover {
                    if current.is_some() {
                        snapshot.cover_pending = false;
                        snapshot.cover_revision += 1;
                    } else {
                        snapshot.next_cover_pending = false;
                        snapshot.next_cover_revision += 1;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Navigation can overtake an in-flight header, but cannot start unauthorized or cancelled work.
    #[test]
    fn playback_promotes_only_pending_headers_and_resumes_interrupted_work() {
        let mut runtime = MetadataRuntime::default();
        let mut snapshot = Snapshot::default();
        let directory = tempfile::tempdir().unwrap();
        let job = Job::start(directory.path().join("missing.wav"), false).unwrap();
        runtime.network_probe = Some((1, job));
        for id in 2..=5 {
            runtime.queue_network(id);
        }

        runtime.prioritize_network(99);
        assert!(!runtime.network_probe.as_ref().unwrap().1.is_cancelled());
        runtime.select(Some(5), &mut snapshot);
        runtime.reload(&mut snapshot);
        assert!(runtime.network_probe.as_ref().unwrap().1.is_cancelled());
        assert_eq!(runtime.network_queue, [5, 1, 2, 3, 4]);

        runtime.prioritize_network(4);
        runtime.prioritize_network(4);
        assert_eq!(runtime.network_queue, [4, 5, 1, 2, 3]);
        assert_eq!(runtime.network_pending.len(), 5);
        runtime.cancel_network();
        runtime.prioritize_network(4);
        assert!(runtime.network_queue.is_empty());
        assert!(runtime.network_pending.is_empty());
    }

    /// The selected local row overtakes the batch and cancelled work stays unpublished.
    #[test]
    fn switching_tracks_reaps_the_old_probe_before_reading_the_selection() {
        let mut runtime = MetadataRuntime::default();
        let mut snapshot = Snapshot::default();
        let mut queue = Queue::with_seed(42);
        let directory = tempfile::tempdir().unwrap();
        queue.append(vec![
            directory.path().join("a.wav"),
            directory.path().join("b.wav"),
        ]);
        queue.select(0);
        runtime.tick(&queue, &mut snapshot);
        let old = queue.current_id().unwrap();

        queue.select(1);
        runtime.select(queue.current_id(), &mut snapshot);
        assert!(runtime.pending.as_ref().unwrap().job.is_cancelled());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while runtime.pending.as_ref().unwrap().id == old {
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
            runtime.tick(&queue, &mut snapshot);
        }
        let selected = runtime.pending.as_ref().unwrap();
        assert_eq!(Some(selected.id), queue.current_id());
        assert!(selected.cover);
        assert!(!runtime.labels.contains_key(&old));
    }

    /// A completed preview becomes the selected cover, while unfinished work remains pending.
    #[test]
    fn promotion_uses_only_completed_matching_preview() {
        let mut runtime = MetadataRuntime::default();
        let mut snapshot = Snapshot::default();
        runtime.select(Some(1), &mut snapshot);
        runtime.preview(Some(2), &mut snapshot);
        runtime.preview_attempted = true;
        let cover = Arc::new(crate::metadata::Cover {
            rgba: vec![0; 4].into(),
        });
        snapshot.next_cover = Some(Arc::clone(&cover));
        snapshot.next_cover_pending = false;

        runtime.select(Some(2), &mut snapshot);
        assert!(Arc::ptr_eq(snapshot.cover.as_ref().unwrap(), &cover));
        assert!(!snapshot.cover_pending);

        runtime.preview(Some(3), &mut snapshot);
        runtime.preview_attempted = true;
        runtime.select(Some(3), &mut snapshot);
        assert!(snapshot.cover.is_none());
        assert!(snapshot.cover_pending);

        runtime.preview(None, &mut snapshot);
        assert!(snapshot.next_cover.is_none());
        assert!(!snapshot.next_cover_pending);
    }
}
