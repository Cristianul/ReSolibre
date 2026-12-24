//! Bounded full-analysis scheduling; stable queue IDs isolate library work from playback navigation.

mod reports;

use super::Snapshot;
pub use crate::track_analysis::AnalysisPhase;
use crate::{
    LocalPlayer,
    original_audio::SourceKey,
    track_analysis::{TrackInput, TrackJob},
};
use resolibre_core::queue::Queue;
use resolibre_storage::TrackBadge;
use std::{
    collections::{BTreeSet, VecDeque},
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

const IMPORT_PAUSE: Duration = Duration::from_millis(250);

#[derive(Clone, Debug, Default)]
pub enum AnalysisStatus {
    #[default]
    Idle,
    Running {
        decoded_seconds: f64,
        phase: AnalysisPhase,
        /// Source-checked full spectrum/tempo; provenance is pending until Complete.
        preview: Option<Arc<resolibre_core::analysis::TrackAnalysis>>,
    },
    Complete(Arc<resolibre_core::analysis::TrackAnalysis>),
    Cancelled,
    Unavailable,
}

/// One explicitly inspected library occurrence, independent of the current playback generation.
#[derive(Clone, Debug)]
pub struct AnalysisInspection {
    pub id: u64,
    pub status: AnalysisStatus,
}

/// Restored full result or latest session attempt; BPM uncertainty is not a failed analysis.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LibraryAnalysisStatus {
    Queued,
    Running,
    Complete,
    Failed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RequestKind {
    Automatic,
    Batch,
    Foreground,
}

#[derive(Clone, Copy)]
struct Request {
    id: u64,
    kind: RequestKind,
    force: bool,
}

struct Active {
    request: Request,
    generation: Option<u64>,
    cancelled: bool,
    job: TrackJob,
}

#[derive(Default)]
pub(super) struct AnalysisRuntime {
    pub(super) network_edges: Option<Option<crate::track_analysis::NetworkEdges>>,
    persistent: Option<Arc<crate::analysis_cache::CacheConfig>>,
    active: Option<Active>,
    pending: VecDeque<Request>,
    // IDs increase in import order. Waiting entries have no decoder job or queued badge.
    imports: BTreeSet<u64>,
    resume_imports: Option<Instant>,
    completed: Option<(u64, f64)>,
    metadata: Option<(u64, crate::metadata::Details)>,
    reports: reports::Reports,
    queue_paths: Option<std::sync::Weak<[PathBuf]>>,
    cache_status: Option<crate::analysis_cache::status::StatusJob>,
    cache_checked: std::collections::HashSet<u64>,
    requested: std::collections::HashSet<u64>,
    automatic_current: Option<(u64, u64)>,
    automatic_next: Option<(u64, u64)>,
}

impl AnalysisRuntime {
    /// Shares profile configuration without opening storage on the transport thread.
    pub(super) fn new(persistent: Option<Arc<crate::analysis_cache::CacheConfig>>) -> Self {
        Self {
            persistent,
            ..Self::default()
        }
    }

    /// Transfers one successful completion so automatic rhythm can discard older in-memory estimates.
    pub(super) fn take_completed(&mut self) -> Option<(u64, f64)> {
        self.completed.take()
    }

    /// Transfer the single active network probe to the queue's metadata owner.
    pub(super) fn take_metadata(&mut self) -> Option<(u64, crate::metadata::Details)> {
        self.metadata.take()
    }

    /// Remember authorized occurrences without creating a full batch or duplicating live work.
    pub(super) fn defer_import(&mut self, id: u64, snapshot: &Snapshot) {
        if !matches!(
            snapshot.library_analysis.get(&id),
            Some(LibraryAnalysisStatus::Queued | LibraryAnalysisStatus::Running)
        ) {
            self.imports.insert(id);
        }
    }

    /// Admit just one import after playback work. Keep cancellation available during the pause.
    fn admit_import(&mut self, snapshot: &mut Snapshot) {
        if self.active.is_none()
            && self.pending.is_empty()
            && let Some(id) = self.imports.pop_first()
        {
            self.enqueue(id, RequestKind::Automatic, false, snapshot);
        }
    }

    /// Return interrupted automatic work to the slow pass when the playback targets change.
    fn defer_unrelated(&mut self, current: u64, next: Option<u64>, snapshot: &mut Snapshot) {
        let unrelated = |request: &Request| {
            request.kind == RequestKind::Automatic
                && request.id != current
                && Some(request.id) != next
        };
        if self
            .active
            .as_ref()
            .is_some_and(|active| unrelated(&active.request))
        {
            self.yield_to_current(snapshot);
        }
        self.pending.retain(|request| {
            if !unrelated(request) {
                return true;
            }
            self.imports.insert(request.id);
            Arc::make_mut(&mut snapshot.library_analysis).remove(&request.id);
            false
        });
    }

    /// Library jobs yield between tracks to automatic current/next rhythm preparation.
    pub(super) fn wants_worker(&self) -> bool {
        self.active.is_some()
            || self
                .pending
                .front()
                .is_some_and(|request| request.kind == RequestKind::Foreground)
    }

    /// Releases the decoder for current-track rhythm and retains the exact request for later resumption.
    pub(super) fn yield_to_current(&mut self, snapshot: &mut Snapshot) {
        if let Some(active) = &mut self.active
            && !active.cancelled
        {
            active.job.cancel();
            active.cancelled = true;
            self.pending.push_front(active.request);
            mark(snapshot, active.request.id, LibraryAnalysisStatus::Queued);
        }
    }

    /// Includes cancelled work until its native decoder has actually exited.
    pub(super) fn has_worker(&self) -> bool {
        self.active.is_some()
    }

    /// Avoid scanning a large pending queue every playback tick for already running or finished tracks.
    fn is_pending(&self, id: u64, snapshot: &Snapshot) -> bool {
        snapshot.library_analysis.get(&id) == Some(&LibraryAnalysisStatus::Queued)
            && self.pending.iter().any(|request| request.id == id)
    }

    /// Promotes a requested current-track plot ahead of other library work, including an in-flight background job.
    pub(super) fn prioritize_current(&mut self, queue: &Queue<PathBuf>, snapshot: &mut Snapshot) {
        let Some(current) = queue.current_id() else {
            return;
        };
        if !self.is_pending(current, snapshot) {
            return;
        }
        if self
            .active
            .as_ref()
            .is_some_and(|active| active.request.id != current)
        {
            self.yield_to_current(snapshot);
        }
        if let Some(index) = self
            .pending
            .iter()
            .position(|request| request.id == current)
            && let Some(request) = self.pending.remove(index)
        {
            self.pending.push_front(request);
        }
    }

    /// Rechecks cached full reports once per playback generation, decoding only missing or changed audio.
    pub(super) fn request_automatic(
        &mut self,
        queue: &Queue<PathBuf>,
        snapshot: &mut Snapshot,
        next: Option<u64>,
    ) {
        let Some(current) = queue.current_id() else {
            return;
        };
        let current_target = (snapshot.generation, current);
        let next = next.filter(|id| *id != current);
        let next_target = next.map(|id| (snapshot.generation, id));
        if self.automatic_current == Some(current_target) && self.automatic_next == next_target {
            return;
        }

        self.defer_unrelated(current, next, snapshot);
        if self.automatic_current != Some(current_target) {
            self.enqueue(current, RequestKind::Automatic, false, snapshot);
        }
        if self.automatic_next != next_target
            && let Some(id) = next
        {
            self.enqueue(id, RequestKind::Automatic, false, snapshot);
        }
        self.automatic_current = Some(current_target);
        self.automatic_next = next_target;
    }

    /// Starts the predicted successor’s full report after current work and before unrelated library jobs.
    pub(super) fn prioritize_next(&mut self, queue: &Queue<PathBuf>, snapshot: &mut Snapshot) {
        let Some(current) = queue.current_id() else {
            return;
        };
        if self.is_pending(current, snapshot)
            || self
                .active
                .as_ref()
                .is_some_and(|active| active.request.id == current)
        {
            return;
        }
        let Some((generation, next)) = self.automatic_next else {
            return;
        };
        if generation != snapshot.generation || next == current || !self.is_pending(next, snapshot)
        {
            return;
        }
        if self
            .active
            .as_ref()
            .is_some_and(|active| active.request.id != next)
        {
            self.yield_to_current(snapshot);
        }
        if let Some(index) = self.pending.iter().position(|request| request.id == next)
            && let Some(request) = self.pending.remove(index)
        {
            self.pending.push_front(request);
        }
    }

    /// Navigation releases the decoder for rhythm preparation, then resumes library work.
    pub(super) fn reset(&mut self, snapshot: &mut Snapshot) {
        self.network_edges = None;
        let inspected = snapshot.inspection.as_ref().map(|view| view.id);
        if let Some(active) = &mut self.active
            && !active.cancelled
        {
            active.job.cancel();
            active.cancelled = true;
            if active.request.kind != RequestKind::Foreground
                || inspected == Some(active.request.id)
            {
                self.pending.push_front(active.request);
                mark(snapshot, active.request.id, LibraryAnalysisStatus::Queued);
            } else {
                Arc::make_mut(&mut snapshot.library_analysis).remove(&active.request.id);
            }
        }
        self.pending.retain(|request| {
            if request.kind == RequestKind::Foreground && inspected != Some(request.id) {
                Arc::make_mut(&mut snapshot.library_analysis).remove(&request.id);
            }
            request.kind != RequestKind::Foreground || inspected == Some(request.id)
        });
        snapshot.analysis = AnalysisStatus::Idle;
    }

    /// Stop and explicit batch cancellation remove pending work without waiting for the decoder.
    pub(super) fn cancel(&mut self, snapshot: &mut Snapshot) {
        self.reports.cancel_view();
        if let Some(active) = &mut self.active {
            active.job.cancel();
            active.cancelled = true;
        }
        self.pending.clear();
        self.imports.clear();
        self.resume_imports = None;
        Arc::make_mut(&mut snapshot.library_analysis).retain(|_, status| {
            matches!(
                status,
                LibraryAnalysisStatus::Complete | LibraryAnalysisStatus::Failed
            )
        });
        if !matches!(snapshot.analysis, AnalysisStatus::Complete(_)) {
            snapshot.analysis = AnalysisStatus::Cancelled;
        }
        cancel_inspection(snapshot);
    }

    /// Closing the diagnostics view cancels only its explicit request, leaving a library batch running.
    pub(super) fn cancel_view(&mut self, snapshot: &mut Snapshot) {
        self.reports.cancel_view();
        self.pending.retain(|request| {
            if request.kind == RequestKind::Foreground {
                Arc::make_mut(&mut snapshot.library_analysis).remove(&request.id);
            }
            request.kind != RequestKind::Foreground
        });
        if let Some(active) = &mut self.active
            && active.request.kind == RequestKind::Foreground
        {
            active.job.cancel();
            active.cancelled = true;
            Arc::make_mut(&mut snapshot.library_analysis).remove(&active.request.id);
        }
        if !matches!(snapshot.analysis, AnalysisStatus::Complete(_)) {
            snapshot.analysis = AnalysisStatus::Cancelled;
        }
        cancel_inspection(snapshot);
    }

    /// Promotes a current-track request; explicit Analyze replaces even a completed stored report.
    pub(super) fn request(&mut self, queue: &Queue<PathBuf>, snapshot: &mut Snapshot, force: bool) {
        let Some(id) = queue.current_id() else {
            return;
        };
        if snapshot
            .inspection
            .as_ref()
            .is_some_and(|view| view.id != id)
        {
            self.cancel_view(snapshot);
        }
        snapshot.inspection = None;
        if !force && matches!(snapshot.analysis, AnalysisStatus::Complete(_)) {
            return;
        }
        self.enqueue(id, RequestKind::Foreground, force, snapshot);
        snapshot.analysis = AnalysisStatus::Running {
            decoded_seconds: 0.0,
            phase: AnalysisPhase::Opening,
            preview: None,
        };
    }

    /// Opens a concrete library result without selecting or playing it; explicit retries bypass the cache.
    pub(super) fn inspect(
        &mut self,
        queue: &Queue<PathBuf>,
        snapshot: &mut Snapshot,
        id: u64,
        force: bool,
    ) {
        if queue.index_of(id).is_none() {
            return;
        }
        if !force
            && snapshot.inspection.as_ref().is_some_and(|view| {
                view.id == id && matches!(view.status, AnalysisStatus::Complete(_))
            })
        {
            return;
        }
        let same_target = match &snapshot.inspection {
            Some(view) => view.id == id,
            None => queue.current_id() == Some(id),
        };
        if !same_target {
            self.cancel_view(snapshot);
        }
        let retained = if force {
            None
        } else {
            self.retained_report(id)
        };
        let status = if let Some(report) = retained {
            AnalysisStatus::Complete(report)
        } else if !force
            && queue.current_id() == Some(id)
            && matches!(snapshot.analysis, AnalysisStatus::Complete(_))
        {
            snapshot.analysis.clone()
        } else {
            let loading_plot = !force && self.reports.request(id);
            if !loading_plot {
                self.enqueue(id, RequestKind::Foreground, force, snapshot);
            }
            AnalysisStatus::Running {
                decoded_seconds: 0.0,
                phase: if loading_plot {
                    AnalysisPhase::LoadingSpectrogram
                } else {
                    AnalysisPhase::Opening
                },
                preview: None,
            }
        };
        snapshot.inspection = Some(AnalysisInspection { id, status });
    }

    /// Captures one existing occurrence, independent of the current playback selection.
    pub(super) fn request_track(
        &mut self,
        queue: &Queue<PathBuf>,
        snapshot: &mut Snapshot,
        id: u64,
    ) {
        if queue.index_of(id).is_some() {
            self.enqueue(id, RequestKind::Batch, true, snapshot);
        }
    }

    /// Recheck selected occurrences as one batch. Offline restored rows are not decoder failures.
    pub(super) fn request_batch(
        &mut self,
        queue: &Queue<PathBuf>,
        snapshot: &mut Snapshot,
        selection: Option<Vec<u64>>,
        connections: &std::collections::HashMap<u64, crate::network::Directory>,
    ) {
        let selected =
            selection.map(|ids| ids.into_iter().collect::<std::collections::HashSet<_>>());
        let mut offline = false;
        for entry in queue.entries() {
            if selected
                .as_ref()
                .is_some_and(|ids| !ids.contains(&entry.id))
            {
                continue;
            }
            if crate::network::is_remote(&entry.source) && !connections.contains_key(&entry.id) {
                offline = true;
                continue;
            }
            self.enqueue(entry.id, RequestKind::Batch, selected.is_some(), snapshot);
        }
        if offline {
            snapshot.error =
                Some("Offline tracks skipped. Reconnect in Library → Open → Network".into());
        }
        if let Some(selected) = selected {
            let mut priority = VecDeque::new();
            self.pending.retain(|request| {
                if !selected.contains(&request.id) {
                    return true;
                }
                priority.push_back(Request {
                    kind: RequestKind::Batch,
                    force: true,
                    ..*request
                });
                false
            });
            priority.append(&mut self.pending);
            self.pending = priority;
        }
    }

    /// Coalesces repeated clicks; stable IDs bound pending work to the library's maximum size.
    fn enqueue(&mut self, id: u64, kind: RequestKind, force: bool, snapshot: &mut Snapshot) {
        self.imports.remove(&id);
        let foreground = kind == RequestKind::Foreground;
        if force {
            self.reports.remove(id);
        }
        self.requested.insert(id);
        let mut force = force;
        if let Some(active) = &mut self.active
            && active.request.id == id
            && !active.cancelled
        {
            if !force || active.request.force {
                return;
            }
            // A forced retry must not accidentally reuse a cache lookup already in flight.
            active.job.cancel();
            active.cancelled = true;
        }
        // Queued badges already index every pending ID. Only promotions need its position.
        if !foreground
            && matches!(
                snapshot.library_analysis.get(&id),
                Some(LibraryAnalysisStatus::Queued)
            )
        {
            return;
        }
        if foreground
            && let Some(index) = self.pending.iter().position(|request| request.id == id)
            && let Some(previous) = self.pending.remove(index)
        {
            // Opening the same badge must not downgrade an explicit fresh retry to a cache read.
            force |= previous.force;
        }
        let request = Request { id, kind, force };
        if foreground {
            self.pending.push_front(request);
        } else {
            self.pending.push_back(request);
        }
        mark(snapshot, id, LibraryAnalysisStatus::Queued);
    }

    /// Reaps one job and starts the next only after automatic rhythm has released its decoder.
    pub(super) fn tick(
        &mut self,
        player: Option<&mut LocalPlayer>,
        queue: &Queue<PathBuf>,
        snapshot: &mut Snapshot,
        available: bool,
        connections: &std::collections::HashMap<u64, crate::network::Directory>,
    ) {
        self.reconcile_queue(queue, snapshot);
        self.restore_cached(queue, snapshot);
        if let Some((id, report)) = self.reports.poll(self.persistent.as_ref()) {
            if let Some(report) = report {
                update_inspection(snapshot, id, AnalysisStatus::Complete(report));
            } else {
                self.enqueue(id, RequestKind::Foreground, false, snapshot);
            }
        }
        let was_active = self.active.is_some();
        self.poll(snapshot);
        if was_active && self.active.is_none() {
            self.resume_imports = Some(Instant::now() + IMPORT_PAUSE);
        }
        self.admit_import(snapshot);
        // Leave one scheduling turn between files for current/next rhythm and playback changes.
        if available && self.active.is_none() && !was_active {
            self.start_next(player, queue, snapshot, connections);
        }
        snapshot.analysis_pending = self.pending.len()
            + usize::from(self.active.as_ref().is_some_and(|active| !active.cancelled));
    }

    /// Prunes removed occurrences only on queue changes, avoiding quadratic work on every playback tick.
    fn reconcile_queue(&mut self, queue: &Queue<PathBuf>, snapshot: &mut Snapshot) {
        // Metadata also changes queue_revision. Only a structural edit replaces the path slice.
        let paths = Arc::downgrade(&snapshot.saved.paths);
        if self
            .queue_paths
            .as_ref()
            .is_some_and(|previous| previous.ptr_eq(&paths))
        {
            return;
        }
        self.queue_paths = Some(paths);
        let ids: std::collections::BTreeSet<_> =
            queue.entries().iter().map(|entry| entry.id).collect();
        self.pending.retain(|request| ids.contains(&request.id));
        self.imports.retain(|id| ids.contains(id));
        self.cache_checked.retain(|id| ids.contains(id));
        self.reports.retain(&ids);
        self.requested.retain(|id| ids.contains(id));
        if snapshot.library_analysis.keys().any(|id| !ids.contains(id)) {
            Arc::make_mut(&mut snapshot.library_analysis).retain(|id, _| ids.contains(id));
            Arc::make_mut(&mut snapshot.library_bpm).retain(|id, _| ids.contains(id));
        }
        if let Some(view) = &mut snapshot.inspection
            && !ids.contains(&view.id)
        {
            view.status = AnalysisStatus::Unavailable;
        }
        if let Some(active) = &mut self.active
            && !ids.contains(&active.request.id)
        {
            active.job.cancel();
            active.cancelled = true;
        }
    }

    /// Restores cached badges independently of decoding; fresh attempts and removed IDs always win.
    fn restore_cached(&mut self, queue: &Queue<PathBuf>, snapshot: &mut Snapshot) {
        if let Some(job) = &mut self.cache_status {
            let restored = job.poll();
            if job.finished() {
                self.cache_status = None;
            }
            self.restore_marks(restored, queue, snapshot);
        }
        let Some(config) = &self.persistent else {
            return;
        };
        if self.cache_status.is_some() || self.cache_checked.len() == queue.entries().len() {
            return;
        }
        let entries = queue
            .entries()
            .iter()
            .filter(|entry| {
                self.cache_checked.insert(entry.id)
                    && !self.requested.contains(&entry.id)
                    && !self.imports.contains(&entry.id)
                    && !crate::network::is_remote(&entry.source)
            })
            .map(|entry| (entry.id, entry.source.clone()))
            .collect::<Vec<_>>();
        if entries.is_empty() {
            return;
        }
        match crate::analysis_cache::status::StatusJob::start(entries, config.clone()) {
            Ok(job) => self.cache_status = Some(job),
            Err(()) => config.warn(),
        }
    }

    /// Merges observations without reviving removed rows or replacing newer attempts, including cancellations.
    fn restore_marks(
        &self,
        restored: Vec<(u64, TrackBadge)>,
        queue: &Queue<PathBuf>,
        snapshot: &mut Snapshot,
    ) {
        for (id, badge) in restored {
            if queue.index_of(id).is_some()
                && !self.requested.contains(&id)
                && !snapshot.library_analysis.contains_key(&id)
            {
                mark_complete(snapshot, id, badge.bpm);
            }
        }
    }

    /// Reuses measured beats only when the playing source agrees with the completed analysis.
    pub(super) fn remote_tempo(
        &self,
        id: u64,
        key: [u8; 32],
    ) -> Option<Arc<resolibre_core::analysis::tempo::TempoReport>> {
        let tempo = self.reports.remote_tempo(id, key)?;
        Some(Arc::new(tempo.clone()))
    }

    /// Shares a recent full plot without disk I/O or waiting for analysis work.
    fn retained_report(&mut self, id: u64) -> Option<Arc<resolibre_core::analysis::TrackAnalysis>> {
        self.reports.plot(id)
    }

    /// Publishes completed reports and retains every Library occurrence for immediate inspection.
    fn poll(&mut self, snapshot: &mut Snapshot) {
        let Some(active) = &mut self.active else {
            return;
        };
        let current = active.generation == Some(snapshot.generation);
        let result = active.job.poll();
        if current
            && !active.cancelled
            && let Ok(bounds) = active.job.bounds.try_recv()
        {
            self.network_edges = Some(bounds);
        }
        if !active.cancelled
            && let Some(details) = active.job.take_metadata()
        {
            self.metadata = Some((active.request.id, details));
        }
        let Some(result) = result else {
            if !active.cancelled {
                let status = AnalysisStatus::Running {
                    decoded_seconds: active.job.progress(),
                    phase: active.job.phase(),
                    preview: active.job.preview(),
                };
                if current {
                    snapshot.analysis = status.clone();
                }
                update_inspection(snapshot, active.request.id, status);
            }
            return;
        };
        let Some(active) = self.active.take() else {
            return;
        };
        if active.cancelled {
            return;
        }
        match result {
            Ok(report) => {
                self.completed = Some((active.request.id, report.duration_seconds));
                mark_complete(snapshot, active.request.id, report.tempo.bpm);
                let report = Arc::new(report);
                self.reports.remember(
                    active.request.id,
                    Arc::clone(&report),
                    active.job.digest(),
                    active.job.network_key(),
                );
                let status = AnalysisStatus::Complete(report);
                if current {
                    snapshot.analysis = status.clone();
                }
                update_inspection(snapshot, active.request.id, status);
            }
            Err(_) => {
                mark(snapshot, active.request.id, LibraryAnalysisStatus::Failed);
                if current {
                    snapshot.analysis = AnalysisStatus::Unavailable;
                }
                update_inspection(snapshot, active.request.id, AnalysisStatus::Unavailable);
                eprintln!("warn: track analysis unavailable");
            }
        }
    }

    /// Uses the retained selected stream when available; off-track files open inside the worker.
    fn start_next(
        &mut self,
        player: Option<&mut LocalPlayer>,
        queue: &Queue<PathBuf>,
        snapshot: &mut Snapshot,
        connections: &std::collections::HashMap<u64, crate::network::Directory>,
    ) {
        let Some(request) = self.pending.front().copied() else {
            return;
        };
        let playback_target = (snapshot.generation, request.id);
        if request.kind == RequestKind::Automatic
            && self.automatic_current != Some(playback_target)
            && self.automatic_next != Some(playback_target)
            && self.resume_imports.is_some_and(|at| Instant::now() < at)
        {
            return;
        }
        self.pending.pop_front();
        let Some(index) = queue.index_of(request.id) else {
            return;
        };
        let selected = queue.current_id() == Some(request.id) && player.is_some();
        let generation = if queue.current_id() == Some(request.id) {
            Some(snapshot.generation)
        } else {
            None
        };
        let path = &queue.entries()[index].source;
        let result = if crate::network::is_remote(path) {
            connections
                .get(&request.id)
                .and_then(|folder| folder.resolve(path).ok())
                .ok_or(())
                .and_then(|track| {
                    // File protocols require their own final handle/freshness checks.
                    // Jellyfin validates every byte range on the playback response itself.
                    let service = path.to_str().is_some_and(crate::network::is_jellyfin);
                    let playback = match player.as_ref().map(|player| &player.input) {
                        Some(crate::Input::Network(source)) if selected && service => {
                            source.playback_buffer()
                        }
                        _ => None,
                    };
                    let input = TrackInput::Network {
                        playback,
                        track,
                        cover: generation.is_some(),
                    };
                    TrackJob::start_input(input, self.persistent.clone(), request.force)
                        .map_err(|_| ())
                })
        } else if selected {
            player
                .ok_or(())
                .and_then(|player| start_selected(player, self.persistent.clone(), request.force))
        } else {
            TrackJob::start_input(
                TrackInput::Path(path.clone()),
                self.persistent.clone(),
                request.force,
            )
            .map_err(|_| ())
        };
        match result {
            Ok(job) => {
                mark(snapshot, request.id, LibraryAnalysisStatus::Running);
                self.active = Some(Active {
                    request,
                    generation,
                    cancelled: false,
                    job,
                });
            }
            Err(()) => {
                mark(snapshot, request.id, LibraryAnalysisStatus::Failed);
                if generation.is_some() {
                    snapshot.analysis = AnalysisStatus::Unavailable;
                }
                update_inspection(snapshot, request.id, AnalysisStatus::Unavailable);
                eprintln!("warn: track analysis unavailable");
            }
        }
    }
}

/// Only the requested occurrence may update the inspected plot; shared reports keep memory bounded.
fn update_inspection(snapshot: &mut Snapshot, id: u64, status: AnalysisStatus) {
    if let Some(view) = &mut snapshot.inspection
        && view.id == id
        && matches!(view.status, AnalysisStatus::Running { .. })
    {
        view.status = status;
    }
}

/// Cancels unfinished inspection while preserving a completed result for review.
fn cancel_inspection(snapshot: &mut Snapshot) {
    if let Some(view) = &mut snapshot.inspection
        && !matches!(view.status, AnalysisStatus::Complete(_))
    {
        view.status = AnalysisStatus::Cancelled;
    }
}

/// Retain a measured tempo only for the current completed report, independently of plot eviction.
fn mark_complete(snapshot: &mut Snapshot, id: u64, bpm: Option<f64>) {
    mark(snapshot, id, LibraryAnalysisStatus::Complete);
    if let Some(bpm) = bpm.filter(|value| value.is_finite() && *value > 0.0) {
        Arc::make_mut(&mut snapshot.library_bpm).insert(id, bpm);
    }
}

/// Mutates small row observations only on lifecycle changes, independently of queue ordering.
fn mark(snapshot: &mut Snapshot, id: u64, status: LibraryAnalysisStatus) {
    if snapshot.library_bpm.contains_key(&id) {
        Arc::make_mut(&mut snapshot.library_bpm).remove(&id);
    }
    Arc::make_mut(&mut snapshot.library_analysis).insert(id, status);
}

/// Borrows the retained selected stream without reopening its source path.
fn start_selected(
    player: &mut LocalPlayer,
    persistent: Option<Arc<crate::analysis_cache::CacheConfig>>,
    force: bool,
) -> Result<TrackJob, ()> {
    let file = player.analysis_input().map_err(|_| ())?;
    let stream = player.audio_stream_index().map_err(|_| ())?;
    let key = SourceKey::read(&file, stream).map_err(|_| ())?;
    if force {
        TrackJob::start_input(TrackInput::Retained(file, key), persistent, true).map_err(|_| ())
    } else {
        TrackJob::start(file, key, persistent).map_err(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reopening a badge coalesces fresh retries, and only that inspection survives navigation.
    #[test]
    fn inspection_keeps_retry_intent_and_survives_navigation() {
        let mut queue = Queue::with_seed(42);
        queue.append(vec![
            PathBuf::from("first.wav"),
            PathBuf::from("second.wav"),
        ]);
        queue.select(0);
        let id = queue.entries()[1].id;
        let mut snapshot = Snapshot::default();
        let mut runtime = AnalysisRuntime::default();
        runtime.request_batch(&queue, &mut snapshot, None, &Default::default());
        runtime.inspect(&queue, &mut snapshot, id, true);
        runtime.inspect(&queue, &mut snapshot, id, false);
        assert_eq!(runtime.pending.len(), 2);
        let pending = runtime.pending.front().unwrap();
        assert_eq!(pending.id, id);
        assert!(pending.kind == RequestKind::Foreground && pending.force);

        runtime.reset(&mut snapshot);
        assert_eq!(runtime.pending.len(), 2);
        assert!(matches!(
            snapshot.inspection.as_ref().unwrap().status,
            AnalysisStatus::Running { .. }
        ));

        runtime.request(&queue, &mut snapshot, false);
        assert!(snapshot.inspection.is_none());
        assert_eq!(runtime.pending.len(), 1);
        assert_eq!(
            runtime.pending.front().unwrap().id,
            queue.current_id().unwrap()
        );
    }

    /// Late cached observations cannot overwrite attempts or reintroduce removed/cancelled occurrences.
    #[test]
    fn cached_marks_respect_newer_attempts_and_removed_rows() {
        let mut queue = Queue::with_seed(42);
        queue.append(
            (0..4)
                .map(|index| PathBuf::from(format!("track-{index}.wav")))
                .collect(),
        );
        let ids: Vec<_> = queue.entries().iter().map(|entry| entry.id).collect();
        let mut snapshot = Snapshot::default();
        let mut runtime = AnalysisRuntime::default();
        runtime.request_track(&queue, &mut snapshot, ids[0]);
        let badge = TrackBadge { bpm: Some(126.5) };
        let restored = vec![(ids[0], badge), (ids[1], badge), (u64::MAX, badge)];
        runtime.restore_marks(restored, &queue, &mut snapshot);
        assert_eq!(snapshot.library_bpm.get(&ids[1]), Some(&126.5));
        assert_eq!(snapshot.library_bpm.len(), 1);
        assert_eq!(
            snapshot.library_analysis[&ids[0]],
            LibraryAnalysisStatus::Queued
        );
        assert_eq!(
            snapshot.library_analysis[&ids[1]],
            LibraryAnalysisStatus::Complete
        );
        assert!(!snapshot.library_analysis.contains_key(&u64::MAX));
        runtime.cancel(&mut snapshot);
        runtime.restore_marks(vec![(ids[0], badge)], &queue, &mut snapshot);
        assert!(!snapshot.library_analysis.contains_key(&ids[0]));
        mark(&mut snapshot, ids[2], LibraryAnalysisStatus::Failed);
        mark(&mut snapshot, ids[3], LibraryAnalysisStatus::Running);
        runtime.restore_marks(
            ids.iter().map(|&id| (id, badge)).collect(),
            &queue,
            &mut snapshot,
        );
        assert_eq!(
            snapshot.library_analysis[&ids[2]],
            LibraryAnalysisStatus::Failed
        );
        assert_eq!(
            snapshot.library_analysis[&ids[3]],
            LibraryAnalysisStatus::Running
        );
    }

    /// Library scheduling is bounded by stable IDs, while view promotion/cancellation leaves unrelated work intact.
    #[test]
    fn batch_coalesces_and_yields_to_rhythm() {
        let mut queue = Queue::with_seed(42);
        assert!(
            queue.append(
                (0..resolibre_core::queue::MAX_QUEUE_ITEMS)
                    .map(|index| PathBuf::from(format!("track-{index}.wav")))
                    .collect()
            )
        );
        queue.select(0);
        let mut snapshot = Snapshot::default();
        let mut runtime = AnalysisRuntime::default();
        runtime.request_batch(&queue, &mut snapshot, None, &Default::default());
        runtime.request_batch(&queue, &mut snapshot, None, &Default::default());
        assert!(runtime.pending.iter().all(|request| !request.force));
        assert_eq!(
            runtime.pending.len(),
            resolibre_core::queue::MAX_QUEUE_ITEMS
        );
        assert!(
            !runtime.wants_worker(),
            "background requests must yield to automatic rhythm"
        );
        runtime.request(&queue, &mut snapshot, true);
        assert!(
            runtime.wants_worker(),
            "explicit current analysis can interrupt automatic rhythm"
        );
        assert_eq!(
            runtime.pending.len(),
            resolibre_core::queue::MAX_QUEUE_ITEMS
        );
        runtime.cancel_view(&mut snapshot);
        assert_eq!(
            runtime.pending.len(),
            resolibre_core::queue::MAX_QUEUE_ITEMS - 1
        );
        assert!(
            !snapshot
                .library_analysis
                .contains_key(&queue.current_id().unwrap())
        );
        assert!(!runtime.wants_worker());
        runtime.cancel(&mut snapshot);
        assert!(runtime.pending.is_empty());
        assert!(snapshot.library_analysis.is_empty());
        queue.select(10);
        runtime.request_batch(&queue, &mut snapshot, None, &Default::default());
        runtime.prioritize_current(&queue, &mut snapshot);
        assert_eq!(
            runtime.pending.front().unwrap().id,
            queue.current_id().unwrap()
        );
        assert_eq!(
            runtime.pending.len(),
            resolibre_core::queue::MAX_QUEUE_ITEMS
        );
    }

    /// Automatic work follows real queue order and elevates current, then MIX next, above batch rows.
    #[test]
    fn automatic_analysis_prioritizes_current_then_next_even_without_mix() {
        let mut queue = Queue::with_seed(42);
        queue.append(vec![
            PathBuf::from("first.wav"),
            PathBuf::from("second.wav"),
            PathBuf::from("third.wav"),
        ]);
        queue.select(0);
        let ids: Vec<_> = queue.entries().iter().map(|entry| entry.id).collect();
        let mut snapshot = Snapshot::default();
        let mut runtime = AnalysisRuntime::default();
        runtime.request_track(&queue, &mut snapshot, ids[2]);
        let mut rhythm = crate::session::rhythm::RhythmRuntime::default();
        let next = rhythm
            .mix_target(&queue, &mut snapshot)
            .map(|index| queue.entries()[index].id);
        runtime.request_automatic(&queue, &mut snapshot, next);
        assert!(snapshot.library_analysis.contains_key(&ids[0]));
        assert!(snapshot.library_analysis.contains_key(&ids[1]));
        runtime.prioritize_current(&queue, &mut snapshot);
        assert_eq!(runtime.pending.front().unwrap().id, ids[0]);

        snapshot.mix_enabled = true;
        let next = rhythm
            .mix_target(&queue, &mut snapshot)
            .map(|index| queue.entries()[index].id);
        runtime.request_automatic(&queue, &mut snapshot, next);
        assert_eq!(runtime.pending.len(), 3);
        runtime.pending.pop_front();
        runtime.prioritize_next(&queue, &mut snapshot);
        assert_eq!(runtime.pending.front().unwrap().id, ids[1]);
        assert_eq!(runtime.pending.back().unwrap().id, ids[2]);

        assert!(queue.move_adjacent(ids[1], true));
        snapshot.queue_revision += 1;
        snapshot.saved.paths = queue
            .entries()
            .iter()
            .map(|entry| entry.source.clone())
            .collect::<Vec<_>>()
            .into();
        let next = rhythm
            .mix_target(&queue, &mut snapshot)
            .map(|index| queue.entries()[index].id);
        runtime.request_automatic(&queue, &mut snapshot, next);
        runtime.prioritize_next(&queue, &mut snapshot);
        assert_eq!(runtime.pending.front().unwrap().id, ids[2]);

        runtime.cancel(&mut snapshot);
        mark(&mut snapshot, ids[0], LibraryAnalysisStatus::Complete);
        let mut fresh = AnalysisRuntime::default();
        snapshot.mix_enabled = false;
        fresh.request_automatic(&queue, &mut snapshot, None);
        fresh.request_automatic(&queue, &mut snapshot, None);
        assert_eq!(fresh.pending.len(), 1);
        assert_eq!(fresh.pending.front().unwrap().id, ids[0]);
        assert!(!fresh.pending.front().unwrap().force);
    }

    /// Rapid skips replace automatic requests instead of adding them to a growing work queue.
    #[test]
    fn large_import_only_admits_one_or_the_playing_pair() {
        let mut queue = Queue::with_seed(42);
        queue.append(vec![PathBuf::from("track.wav"); 1900]);
        let mut runtime = AnalysisRuntime::default();
        let mut snapshot = Snapshot::default();
        for entry in queue.entries() {
            runtime.defer_import(entry.id, &snapshot);
            runtime.defer_import(entry.id, &snapshot);
        }
        runtime.admit_import(&mut snapshot);
        assert_eq!(runtime.pending.len(), 1);
        assert_eq!(runtime.imports.len(), 1899);
        for index in [1500, 1100, 10, 1898] {
            queue.select(index);
            snapshot.generation += 1;
            runtime.reset(&mut snapshot);
            let current = queue.entries()[index].id;
            let next = queue.entries()[index + 1].id;
            runtime.request_automatic(&queue, &mut snapshot, Some(next));
            runtime.prioritize_current(&queue, &mut snapshot);
            runtime.admit_import(&mut snapshot);
            assert_eq!(runtime.pending.len(), 2);
            assert_eq!(runtime.pending[0].id, current);
            assert_eq!(runtime.pending[1].id, next);
            assert_eq!(snapshot.library_analysis.len(), 2);
            assert_eq!(runtime.imports.len(), 1898);
        }
        let removed = queue.entries()[0].id;
        assert!(queue.remove(removed));
        runtime.reconcile_queue(&queue, &mut snapshot);
        assert!(!runtime.imports.contains(&removed));
        runtime.cancel(&mut snapshot);
        runtime.admit_import(&mut snapshot);
        assert!(snapshot.library_analysis.is_empty());
        assert!(runtime.pending.is_empty());
        assert!(runtime.imports.is_empty());
    }
}
