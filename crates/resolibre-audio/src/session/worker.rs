//! Single-owner playback loop; the portable core decides queue navigation.

use super::{Command, MAX_SELECTION_BYTES, Request, Shared, Snapshot, TrackLabel};
use crate::{AudioOutput, LocalPlayer, PlaybackError};
use resolibre_core::queue::{Advance, Queue, QueueAction};
use resolibre_core::session::{SessionState, Volume};
use resolibre_core::volume_glide::VolumeGlide;
use resolibre_core::{PlaybackEvent, SeekPosition};
use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

mod mixing;
mod playlists;

struct Worker {
    shared: Arc<Shared>,
    output: AudioOutput,
    queue: Queue<PathBuf>,
    // Occurrence IDs survive reordering. No login is ever looked up by a filename alone.
    library_logins: Vec<Option<crate::network::Directory>>,
    connections: std::collections::HashMap<u64, crate::network::Directory>,
    player: Option<LocalPlayer>,
    edges: super::edges::EdgeRuntime,
    analysis: super::analysis::AnalysisRuntime,
    rhythm: super::rhythm::RhythmRuntime,
    mixing: mixing::MixRuntime,
    metadata: super::metadata::MetadataRuntime,
    snapshot: Snapshot,
    paused: bool,
    loaded: bool,
    previous_restart_requested: Option<Instant>,
    amplitude: f64,
    volume_glide: Option<VolumeGlide>,
    muted_volume: Option<Volume>,
    volume_tick: Instant,
    audio_wait_started: Option<Instant>,
    last_tick: Instant,
    info_refresh: Option<Instant>,
    info_warning_logged: bool,
    spectrum_failed: bool,
}

/// Runs until cancellation, then drops native state before publishing completion.
pub(super) fn run(
    shared: Arc<Shared>,
    output: AudioOutput,
    cache: Option<Arc<crate::analysis_cache::CacheConfig>>,
) {
    let mut worker = Worker {
        shared,
        output,
        library_logins: Vec::new(),
        connections: Default::default(),
        queue: Queue::with_seed(RandomState::new().hash_one("ReSolibre playback order")),
        player: None,
        edges: super::edges::EdgeRuntime::default(),
        analysis: super::analysis::AnalysisRuntime::new(cache.clone()),
        rhythm: super::rhythm::RhythmRuntime::new(cache.clone()),
        mixing: mixing::MixRuntime::default(),
        metadata: super::metadata::MetadataRuntime::new(cache),
        snapshot: Snapshot::default(),
        paused: false,
        loaded: false,
        previous_restart_requested: None,
        amplitude: 0.25,
        volume_glide: None,
        muted_volume: None,
        volume_tick: Instant::now(),
        audio_wait_started: Some(Instant::now()),
        last_tick: Instant::now(),
        info_refresh: None,
        info_warning_logged: false,
        spectrum_failed: false,
    };
    loop {
        let request = {
            let mut mailbox = worker
                .shared
                .mailbox
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if mailbox.shutdown {
                break;
            }
            mailbox.requests.pop_front()
        };
        if let Some(request) = request {
            worker.handle(request);
        }
        // A stream of pointer commands must not starve native EOF/error events.
        if let Err(error) = worker.tick() {
            worker.fail(error.to_string());
        }
        if !worker.previewing_network() {
            worker.tick_analysis();
            worker.tick_mix();
        }
        worker.publish();
        let mailbox = worker
            .shared
            .mailbox
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if mailbox.shutdown {
            break;
        }
        if mailbox.requests.is_empty() {
            // The condvar wakes immediately for controls; no 100 ms native event wait.
            let _wait = worker
                .shared
                .wake
                .wait_timeout(mailbox, Duration::from_millis(10));
        }
    }
    worker.analysis.reset(&mut worker.snapshot);
    worker.analysis = super::analysis::AnalysisRuntime::default();
    worker.rhythm = super::rhythm::RhythmRuntime::default();
    worker.edges.reset();
    worker.metadata = super::metadata::MetadataRuntime::default();
    worker.mixing = mixing::MixRuntime::default();
    worker.player = None;
    worker.snapshot.scanning = None;
    worker.snapshot.finished = true;
    worker.publish();
}

impl Worker {
    /// A temporary stream has no queue occurrence to authorize metadata or analysis.
    fn previewing_network(&self) -> bool {
        self.snapshot.network && self.snapshot.current.is_none()
    }

    /// Makes one observation available without accumulating a stream of stale updates.
    fn publish(&mut self) {
        if self.player.is_none() {
            self.snapshot.stream_info = None;
            self.snapshot.live_spectrum = None;
        }
        self.snapshot.mix_region = if self.snapshot.mix_enabled {
            self.mixing.region()
        } else {
            None
        };
        self.snapshot.mix_beat_ratio = if self.snapshot.mix_enabled {
            self.mixing.beat_ratio()
        } else {
            None
        };
        self.snapshot.audible_next = if self.snapshot.mix_enabled {
            self.mixing.audible_next(&self.queue)
        } else {
            None
        };
        self.metadata
            .preview(self.mixing.incoming_id(), &mut self.snapshot);
        if self.snapshot.audible_next.is_some() {
            self.snapshot.next_rhythm = self.mixing.incoming_rhythm();
        } else {
            self.snapshot.display_next = false;
        }
        self.snapshot.trim_start = self.edges.region.map_or(0.0, |region| region.start);
        self.snapshot.trim_end = self.edges.region.map(|region| region.end);
        self.snapshot.saved.current = self.queue.current();
        self.snapshot.saved.volume = self
            .volume_glide
            .as_ref()
            .map_or(self.snapshot.volume, VolumeGlide::target);
        self.snapshot.saved.equalizer = self.snapshot.equalizer;
        self.snapshot.saved.edges = self.snapshot.edges;
        self.snapshot.saved.mix_enabled = self.snapshot.mix_enabled;
        self.snapshot.saved.shuffle = self.queue.shuffle();
        self.snapshot.saved.repeat = self.queue.repeat();
        self.snapshot.shuffle = self.queue.shuffle();
        self.snapshot.repeat = self.queue.repeat();
        self.snapshot.can_next = self.snapshot.audible_next.is_some()
            && !self.snapshot.display_next
            || (self.snapshot.audible_next.is_none() && self.queue.can_advance(Advance::Next));
        let restarts = self.can_restart_previous();
        let has_previous = self.queue.can_advance(Advance::Previous);
        self.snapshot.can_previous = self.snapshot.display_next || restarts || has_previous;
        self.snapshot.previous_navigates =
            self.snapshot.display_next || (!restarts && has_previous);
        if self.snapshot.network && self.snapshot.current.is_none() {
            self.snapshot.can_previous = false;
            self.snapshot.can_next = false;
            self.snapshot.previous_navigates = false;
        }
        *self
            .shared
            .snapshot
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = self.snapshot.clone();
    }

    /// Detects urgent stop/shutdown that arrived while a native operation was running.
    fn cancelled(&self) -> bool {
        let mailbox = self
            .shared
            .mailbox
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        mailbox.shutdown || mailbox.stop_barrier > self.snapshot.revision
    }

    /// Applies one ordered command, discarding controls superseded by Stop.
    fn handle(&mut self, request: Request) {
        self.snapshot.revision = request.revision;
        if self.cancelled() {
            return;
        }
        // A late login must not override Stop, navigation or a different selection.
        // Adjusting volume while the vault opens does not change playback intent.
        match &request.command {
            Command::ResumeNetwork {
                request: expected, ..
            } if self.snapshot.reconnect != Some(*expected) => return,
            Command::AdjustVolume(_)
            | Command::ToggleMute
            | Command::Volume(_)
            | Command::GlideVolume(_)
            | Command::SetLibraryOrder(_)
            | Command::Equalizer(_) => {}
            _ => self.snapshot.reconnect = None,
        }
        self.snapshot.error = None;
        let stopping = matches!(request.command, Command::Stop);
        let result = self.apply(request.command);
        if stopping {
            self.set_library_order(request.library_order);
        }
        if let Err(error) = result {
            self.fail(error);
        }
    }

    /// Rechecks the displayed timeline before seeking. MPRIS relative overshoot advances once.
    fn media_seek(
        &mut self,
        generation: u64,
        id: u64,
        seconds: f64,
        relative: bool,
    ) -> Result<(), String> {
        let view = &self.snapshot;
        if generation != view.generation || !seconds.is_finite() {
            return Ok(());
        }
        let (position, duration, seekable) =
            if let Some(next) = view.audible_next.filter(|_| view.display_next) {
                (Some(next.position), Some(next.duration), next.seekable)
            } else {
                (view.position, view.duration, view.seekable)
            };
        let current_id = view.media_track_id();
        if !seekable || current_id != Some(id) {
            return Ok(());
        }
        let target = if relative {
            let Some(position) = position else {
                return Ok(());
            };
            (position + seconds).max(0.0)
        } else {
            seconds
        };
        if duration.is_some_and(|end| target > end) && relative {
            return self.apply(Command::Next);
        }
        if target < 0.0 || duration.is_none_or(|end| target > end) {
            return Ok(());
        }
        self.apply(Command::Seek {
            generation,
            seconds: target,
        })
    }

    /// Routes typed operations; rejected queue additions preserve current playback.
    fn apply(&mut self, command: Command) -> Result<(), String> {
        // Resolve absolute intents here so two queued Play or Pause requests are idempotent.
        if let Command::SetPlaying(playing) = command {
            if playing != (self.player.is_some() && !self.paused) {
                return self.apply(Command::TogglePause);
            }
            return Ok(());
        }
        if let Command::MediaSeek {
            generation,
            id,
            seconds,
            relative,
        } = command
        {
            return self.media_seek(generation, id, seconds, relative);
        }
        // Resolve relative input against worker-owned state, never a delayed UI snapshot.
        if let Command::SeekRelative {
            generation,
            seconds,
        } = command
        {
            let position = if self.snapshot.display_next {
                self.snapshot.audible_next.map(|next| next.position)
            } else {
                self.snapshot.position
            };
            if let Some(position) = position {
                return self.apply(Command::Seek {
                    generation,
                    seconds: (position + f64::from(seconds)).max(0.0),
                });
            }
            return Ok(());
        }
        let preview_only = self.previewing_network()
            && matches!(
                command,
                Command::Next
                    | Command::SetMix(_)
                    | Command::Previous
                    | Command::Analyze { .. }
                    | Command::ViewAnalysis { .. }
                    | Command::AnalyzeAll
                    | Command::AnalyzeTracks(_)
                    | Command::AnalyzeTrack { .. }
                    | Command::InspectTrack { .. }
            );
        if preview_only || (self.snapshot.network && matches!(command, Command::Scan { .. })) {
            self.snapshot.error = Some("Stop network playback to use this control".into());
            return Ok(());
        }
        self.prepare_mix_command(&command)
            .map_err(|error| error.to_string())?;
        // Imports always belong to Library, never to the temporary playlist queue.
        if self.snapshot.library.is_some()
            && matches!(
                command,
                Command::Open(_)
                    | Command::Add(_)
                    | Command::ImportFolder { .. }
                    | Command::ImportNetwork { .. }
                    | Command::Replace(_)
            )
        {
            self.prepare_mix_command(&Command::Stop)
                .map_err(|error| error.to_string())?;
            self.switch_playlists(None);
        }
        match command {
            Command::Playlists(paths) => self.switch_playlists(paths),
            Command::SetLibraryOrder(order) => self.set_library_order(order),
            Command::SetMix(enabled) => {
                self.snapshot.mix_enabled = enabled;
            }
            Command::Analyze { generation } => {
                if generation == self.snapshot.generation {
                    self.analysis.request(&self.queue, &mut self.snapshot, true);
                }
            }
            Command::ViewAnalysis { generation } => {
                if generation == self.snapshot.generation {
                    self.analysis
                        .request(&self.queue, &mut self.snapshot, false);
                }
            }
            Command::AnalyzeTrack { id } => {
                self.analysis
                    .request_track(&self.queue, &mut self.snapshot, id)
            }
            Command::InspectTrack { id, force } => {
                self.analysis
                    .inspect(&self.queue, &mut self.snapshot, id, force);
            }
            Command::CancelInspection { id } => {
                if self
                    .snapshot
                    .inspection
                    .as_ref()
                    .is_some_and(|view| view.id == id)
                {
                    self.analysis.cancel_view(&mut self.snapshot);
                }
            }
            Command::AnalyzeAll => self.analysis.request_batch(
                &self.queue,
                &mut self.snapshot,
                None,
                &self.connections,
            ),
            Command::AnalyzeTracks(ids) => self.analysis.request_batch(
                &self.queue,
                &mut self.snapshot,
                Some(ids),
                &self.connections,
            ),
            Command::RemoveTracks(ids) => self.remove_tracks(ids),
            Command::CancelAllAnalysis => {
                self.metadata.cancel_network();
                self.analysis.cancel(&mut self.snapshot);
            }
            Command::CancelAnalysis { generation } => {
                if generation == self.snapshot.generation {
                    self.analysis.cancel_view(&mut self.snapshot);
                }
            }
            Command::Restore(saved) => {
                // Validated before submission; restoration never probes or opens media.
                self.queue.append(saved.paths.to_vec());
                for (entry, key) in self.queue.entries().iter().zip(saved.label_keys.iter()) {
                    self.metadata.bind_key(entry.id, *key);
                }
                if let Some(index) = saved.current {
                    self.queue.select(index);
                }
                self.queue.set_shuffle(saved.shuffle);
                self.queue.set_repeat(saved.repeat);
                self.snapshot.volume = saved.volume;
                self.snapshot.equalizer = saved.equalizer;
                self.snapshot.edges = saved.edges;
                self.snapshot.mix_enabled = saved.mix_enabled;
                self.snapshot.state = if saved.paths.is_empty() {
                    SessionState::Idle
                } else {
                    SessionState::Stopped
                };
                self.snapshot.position = Some(0.0);
                self.refresh_queue();
            }
            Command::OpenNetwork(track) => self.open_network(track, None, false)?,
            Command::ImportNetwork { batch, replace } => {
                if crate::network::is_jellyfin(batch.folder.address()) {
                    return self.import_jellyfin(batch, replace);
                }
                if replace {
                    self.replace_paths(batch.paths);
                } else {
                    self.add_paths(batch.paths, false)?;
                }
                if self.snapshot.error.is_none() {
                    self.bind_folder(batch.folder, false);
                }
            }
            Command::Reconnect(folder) => self.bind_folder(folder, true),
            Command::ResumeNetwork {
                request: (_, id),
                folder,
            } => {
                let Some(index) = self.queue.current() else {
                    return Ok(());
                };
                let entry = &self.queue.entries()[index];
                if entry.id == id
                    && folder.contains(&entry.source)
                    && !self.connections.contains_key(&id)
                {
                    self.bind_folder(folder, false);
                    self.open_current(false)?;
                }
            }
            Command::ImportFolder { paths, replace } => {
                let first = if replace {
                    0
                } else {
                    self.queue.entries().len()
                };
                if replace {
                    self.replace_paths(paths);
                } else {
                    self.add_paths(paths, false)?;
                }
                if self.snapshot.error.is_some() {
                    return Ok(());
                }
                for entry in &self.queue.entries()[first..] {
                    self.analysis.defer_import(entry.id, &self.snapshot);
                }
            }
            Command::Open(paths) => self.add_paths(paths, true)?,
            Command::Add(paths) => self.add_paths(paths, false)?,
            Command::Replace(paths) => self.replace_paths(paths),
            Command::Queue(action) => self.edit_queue(action)?,
            Command::TogglePause => {
                self.end_scan().map_err(|error| error.to_string())?;
                if self.player.is_some() {
                    self.paused = !self.paused;
                    if self.loaded
                        && matches!(
                            self.snapshot.state,
                            SessionState::Playing | SessionState::Paused
                        )
                        && let Some(player) = self.player.as_mut()
                    {
                        player.set_paused(self.paused).map_err(|e| e.to_string())?;
                    }
                } else if self.queue.current().is_some() {
                    self.open_current(false)?;
                } else {
                    self.navigate(Advance::Next)?;
                }
            }
            Command::Edges(action) => {
                self.previous_restart_requested = None;
                self.end_scan().map_err(|error| error.to_string())?;
                self.snapshot.edges.apply(action);
            }
            Command::Equalizer(action) => {
                self.snapshot
                    .equalizer
                    .apply(action)
                    .map_err(str::to_owned)?;
            }
            Command::Stop => {
                self.stop_transport();
                self.analysis.cancel(&mut self.snapshot);
            }
            Command::Next => {
                if self.snapshot.audible_next.is_some() {
                    self.snapshot.display_next = true;
                } else {
                    self.navigate(Advance::Next)?;
                }
            }
            Command::Previous => {
                if self.snapshot.display_next && self.snapshot.audible_next.is_some() {
                    self.snapshot.display_next = false;
                } else {
                    self.previous()?;
                }
            }
            Command::Seek {
                generation,
                seconds,
            } => {
                if generation == self.snapshot.generation && self.loaded {
                    let target =
                        SeekPosition::from_seconds(seconds).ok_or("Invalid seek position")?;
                    if self.snapshot.display_next {
                        if !self.snapshot.audible_next.is_some_and(|next| next.seekable) {
                            return Ok(());
                        }
                        if !self
                            .promote_mix_for_seek()
                            .map_err(|error| error.to_string())?
                        {
                            return Ok(());
                        }
                    } else if !self.snapshot.seekable {
                        return Ok(());
                    }
                    self.previous_restart_requested = None;
                    self.end_scan().map_err(|error| error.to_string())?;
                    let Some(player) = self.player.as_mut() else {
                        return Ok(());
                    };
                    // duration may be a growing demuxer estimate (stream-encoded FLAC).
                    // Clamping here would turn a 103 s seek into a seek near the start.
                    // The UI bounds its slider; the native engine resolves absolute EOF.
                    player
                        .seek_with_equalizer(target, self.snapshot.equalizer)
                        .map_err(|e| e.to_string())?;
                }
            }
            Command::Scan {
                generation,
                direction,
            } => {
                if generation == self.snapshot.generation && !self.snapshot.display_next {
                    self.previous_restart_requested = None;
                    // A release remains valid when format reconfiguration hides seek capability.
                    if direction.is_none() {
                        self.end_scan().map_err(|error| error.to_string())?;
                    } else if self.loaded
                        && self.snapshot.seekable
                        && let Some(player) = self.player.as_mut()
                    {
                        player
                            .set_scan(direction, self.snapshot.equalizer, self.paused)
                            .map_err(|error| error.to_string())?;
                        self.snapshot.scanning = direction;
                    }
                }
            }
            // Relative requests resolve above; retain an error if future dispatch changes miss that step.
            Command::SeekRelative { .. } | Command::SetPlaying(_) | Command::MediaSeek { .. } => {
                return Err("Media command was not resolved".into());
            }
            Command::AdjustVolume(delta) => {
                let percent = (self.snapshot.volume.percent() + f64::from(delta)).clamp(0.0, 100.0);
                let volume = Volume::from_percent(percent).ok_or("Invalid volume adjustment")?;
                self.volume_glide = None;
                self.muted_volume = None;
                self.snapshot.volume = volume;
            }
            Command::ToggleMute => {
                self.volume_glide = None;
                if let Some(volume) = self.muted_volume.take() {
                    self.snapshot.volume = volume;
                } else {
                    self.muted_volume = Some(self.snapshot.volume);
                    self.snapshot.volume =
                        Volume::from_percent(0.0).ok_or("Invalid mute volume")?;
                }
            }
            Command::Volume(volume) => {
                self.muted_volume = None;
                self.volume_glide = None;
                self.snapshot.volume = volume;
            }
            Command::GlideVolume(volume) => {
                self.muted_volume = None;
                self.volume_glide = Some(VolumeGlide::new(self.snapshot.volume, volume));
                self.volume_tick = Instant::now();
            }
        }
        Ok(())
    }

    /// Restores ordinary forward playback without changing the user's pause intent.
    fn end_scan(&mut self) -> Result<(), PlaybackError> {
        if self.snapshot.scanning.take().is_some()
            && let Some(player) = self.player.as_mut()
        {
            player.set_scan(None, self.snapshot.equalizer, self.paused)?;
        }
        Ok(())
    }

    /// Executes the core traversal policy, preserving pause for explicit navigation.
    fn navigate(&mut self, reason: Advance) -> Result<(), String> {
        if self.queue.advance(reason).is_some() {
            let paused = self.player.is_some() && self.paused;
            self.open_current(paused)?;
        }
        Ok(())
    }

    /// Exposes the same Back policy to commands and all UI consumers, including a lone track.
    fn can_restart_previous(&self) -> bool {
        let start = self.edges.region.map_or(0.0, |region| region.start);
        self.loaded
            && self.snapshot.seekable
            && self.previous_restart_requested.is_none()
            && resolibre_core::session::previous_restarts(self.snapshot.position, start)
    }

    /// Restarts the current occurrence without changing history, EQ or pause; early Back navigates.
    fn previous(&mut self) -> Result<(), String> {
        if !self.can_restart_previous() {
            return self.navigate(Advance::Previous);
        }
        self.end_scan().map_err(|error| error.to_string())?;
        let start = self.edges.region.map_or(0.0, |region| region.start);
        let target = SeekPosition::from_seconds(start).ok_or("Invalid playback start")?;
        if let Some(player) = self.player.as_mut() {
            player
                .seek_with_equalizer(target, self.snapshot.equalizer)
                .map_err(|error| error.to_string())?;
            // Native seek completion is asynchronous. A second Back must use the
            // accepted restart intent until timing catches up, for at most one second.
            self.previous_restart_requested = Some(Instant::now());
        }
        Ok(())
    }

    /// Atomically extends the bounded queue; failed additions do not stop music.
    fn add_paths(&mut self, paths: Vec<PathBuf>, start: bool) -> Result<(), String> {
        let existing: usize = self
            .queue
            .entries()
            .iter()
            .map(|entry| entry.source.as_os_str().len())
            .sum();
        let incoming: usize = paths.iter().map(|path| path.as_os_str().len()).sum();
        let first = self.queue.entries().len();
        if existing.saturating_add(incoming) > MAX_SELECTION_BYTES {
            self.snapshot.error = Some(super::PATH_LIMIT.into());
            return Ok(());
        }
        if !self.queue.append(paths) {
            self.snapshot.error = Some(super::TRACK_LIMIT.into());
            return Ok(());
        }
        self.refresh_queue();
        if start {
            self.select(first, false)?;
        }
        Ok(())
    }

    /// Commits validated replacement before releasing audio; rejected input preserves playback.
    fn replace_paths(&mut self, paths: Vec<PathBuf>) {
        self.replace_selection(paths, Some(0));
    }

    /// Playlist switches can restore an empty or unselected Library.
    fn replace_selection(&mut self, paths: Vec<PathBuf>, current: Option<usize>) {
        let empty = paths.is_empty();
        if !self.queue.replace_selection(paths, current) {
            self.snapshot.error = Some("Cannot replace the track list with this selection".into());
            return;
        }

        self.leave_network();
        self.edges.reset();
        self.snapshot.edge_status = super::EdgeStatus::Off;
        self.previous_restart_requested = None;
        self.player = None;
        self.snapshot.scanning = None;
        self.loaded = false;
        self.paused = false;
        self.snapshot.generation += 1;
        self.snapshot.eq_sample_rate = 0;
        self.snapshot.position = Some(0.0);
        self.snapshot.duration = None;
        self.snapshot.seekable = false;
        self.snapshot.state = if empty {
            SessionState::Idle
        } else {
            SessionState::Stopped
        };
        self.refresh_queue();
    }

    /// Rebuilds labels only after edits; all consumers observe the same core-owned order.
    fn refresh_queue(&mut self) {
        let retained = self.metadata.retain(&self.queue, &mut self.snapshot);
        self.connections.retain(|id, _| retained.contains(id));
        self.snapshot.saved.paths = self
            .queue
            .entries()
            .iter()
            .map(|entry| entry.source.clone())
            .collect::<Vec<_>>()
            .into();
        self.snapshot.queue_revision += 1;
        self.snapshot.tracks = self
            .queue
            .entries()
            .iter()
            .map(|entry| TrackLabel {
                network: crate::network::is_remote(&entry.source),
                lossless: self.metadata.lossless(entry.id),
                id: entry.id,
                title: self.metadata.title(entry.id, &entry.source),
                search_text: self.metadata.search_text(entry.id, &entry.source),
                duration_seconds: self.metadata.duration_seconds(entry.id),
            })
            .collect::<Vec<_>>()
            .into();
        self.snapshot.rebuild_playback_order();
        self.sync_playback_order();
        self.snapshot.current = if self.snapshot.network && self.snapshot.current.is_none() {
            None
        } else {
            self.queue.current()
        };
    }

    /// Executes shared queue actions; moving/removing another row never reloads audio.
    fn edit_queue(&mut self, action: QueueAction) -> Result<(), String> {
        match action {
            QueueAction::SetShuffle(enabled) => self.queue.set_shuffle(enabled),
            QueueAction::SetRepeat(mode) => self.queue.set_repeat(mode),
            QueueAction::ToggleShuffle => self.queue.set_shuffle(!self.queue.shuffle()),
            QueueAction::CycleRepeat => self.queue.set_repeat(self.queue.repeat().cycle()),
            QueueAction::Select(id) => {
                if let Some(index) = self.queue.index_of(id) {
                    self.select(index, false)?;
                }
            }
            QueueAction::Move { id, forward } => {
                if self.queue.move_adjacent(id, forward) {
                    self.refresh_queue();
                }
            }
            QueueAction::MoveTo { id, target, after } => {
                if self.queue.move_to(id, target, after) {
                    self.refresh_queue();
                }
            }
            QueueAction::Remove(id) => self.remove_tracks(vec![id]),
        }
        Ok(())
    }

    /// Commit one Library edit and release transport only if it owned a removed occurrence.
    fn remove_tracks(&mut self, selection: Vec<u64>) {
        let ids = selection.into_iter().collect();
        let current = self.queue.current_id();
        if !self.queue.remove_many(&ids) {
            return;
        }
        let removed_current = self.snapshot.current.is_some() && current != self.queue.current_id();
        if removed_current {
            self.leave_network();
            self.edges.reset();
            self.snapshot.edge_status = super::EdgeStatus::Off;
            self.previous_restart_requested = None;
            self.player = None;
            self.snapshot.scanning = None;
            self.loaded = false;
            self.paused = false;
            self.snapshot.eq_sample_rate = 0;
            self.snapshot.generation += 1;
            self.snapshot.position = Some(0.0);
            self.snapshot.duration = None;
            self.snapshot.seekable = false;
            self.snapshot.state = if self.queue.current().is_some() {
                SessionState::Stopped
            } else {
                SessionState::Idle
            };
        }
        self.refresh_queue();
    }

    /// Replaces the engine only after cleanup; new audio starts paused to avoid races.
    fn select(&mut self, index: usize, paused: bool) -> Result<(), String> {
        if !self.queue.select(index) {
            return Ok(());
        }
        self.open_current(paused)
    }

    /// Release playback resources without clearing queued Library analysis on navigation.
    fn stop_transport(&mut self) {
        self.leave_network();
        self.rhythm.cancel();
        self.edges.reset();
        self.snapshot.edge_status = super::EdgeStatus::Off;
        self.previous_restart_requested = None;
        self.player = None;
        self.snapshot.scanning = None;
        self.loaded = false;
        self.snapshot.state = SessionState::Stopped;
        self.snapshot.position = Some(0.0);
        self.snapshot.seekable = false;
    }

    /// Keep temporary previews separate from imported queue occurrences.
    fn open_network(
        &mut self,
        track: crate::network::NetworkTrack,
        index: Option<usize>,
        paused: bool,
    ) -> Result<(), String> {
        self.mixing = mixing::MixRuntime::default();
        self.stop_transport();
        self.analysis.reset(&mut self.snapshot);
        let id = index.map(|i| self.queue.entries()[i].id);
        self.metadata.select(id, &mut self.snapshot);
        self.metadata.reload(&mut self.snapshot);
        self.snapshot.catalog_preview = track.preview.clone();
        self.snapshot.network = true;
        self.snapshot.current = index;
        self.snapshot.generation += 1;
        self.snapshot.duration = None;
        self.snapshot.stream_info = None;
        self.snapshot.live_spectrum = None;
        self.snapshot.rhythm = super::RhythmStatus::Unavailable;
        self.snapshot.next_rhythm = None;
        self.snapshot.mix_status = super::MixStatus::Off;
        self.snapshot.state = SessionState::Loading;
        self.paused = paused;
        self.spectrum_failed = false;
        self.info_refresh = None;
        self.info_warning_logged = false;
        self.publish();
        self.player = Some(
            LocalPlayer::open_network(
                track,
                self.output,
                self.snapshot.volume,
                self.snapshot.equalizer,
            )
            .map_err(|e| e.to_string())?,
        );
        self.amplitude = self.snapshot.volume.amplitude();
        self.audio_wait_started = Some(Instant::now());
        Ok(())
    }

    /// Return to the queue selection. Temporary access ends with its player.
    fn leave_network(&mut self) {
        if !self.snapshot.network {
            return;
        }
        if self.snapshot.catalog_preview.take().is_some() {
            self.snapshot.cover_revision += 1;
        }
        self.snapshot.network = false;
        self.snapshot.generation += 1;
        self.snapshot.current = self.queue.current();
        self.snapshot.duration = None;
        self.snapshot.position = Some(0.0);
        self.snapshot.stream_info = None;
        self.snapshot.eq_sample_rate = 0;
        self.metadata
            .select(self.queue.current_id(), &mut self.snapshot);
    }

    /// Match at commit time, so concurrent imports and partial page overlap cannot add duplicates.
    fn import_jellyfin(
        &mut self,
        batch: crate::network::NetworkImport,
        replace: bool,
    ) -> Result<(), String> {
        let folder = batch.folder;
        let mut positions = std::collections::HashMap::new();
        let mut renew = false;
        // Replacement deduplicates within the batch only. Old positions will disappear.
        let existing = if replace {
            &[][..]
        } else {
            self.queue.entries()
        };
        for (index, entry) in existing.iter().enumerate() {
            let Some(id) = folder.song_id(&entry.source) else {
                continue;
            };
            if let Some(active) = self.connections.get(&entry.id) {
                if !active.same_user(&folder) {
                    continue;
                }
                renew |= !active.same_session(&folder) && folder.contains(&entry.source);
            }
            positions.entry(id).or_insert(index);
        }

        let first = existing.len();
        let mut additions = Vec::new();
        let mut selected = None;
        for path in batch.paths {
            let id = folder.song_id(&path).ok_or("Invalid Jellyfin song")?;
            let position = positions.entry(id).or_insert_with(|| {
                additions.push(path);
                first + additions.len() - 1
            });
            if batch.start.is_some() {
                selected = Some(*position);
            }
        }

        if replace {
            self.replace_paths(additions);
        } else if !additions.is_empty() {
            self.add_paths(additions, false)?;
        }
        if self.snapshot.error.is_some() {
            return Ok(());
        }
        self.bind_folder(folder, renew);
        if let (Some(preview), Some(index)) = (batch.start, selected) {
            self.select(index, false)?;
            self.snapshot.catalog_preview = Some(preview);
            self.snapshot.cover_revision += 1;
        }
        Ok(())
    }

    /// Reuse a confirmed folder for offline descendants, preserving every live account.
    fn bind_folder(&mut self, folder: crate::network::Directory, renew: bool) {
        let mut changed_account = false;
        for entry in self.queue.entries() {
            if !folder.contains(&entry.source) {
                continue;
            }
            if let Some(active) = self.connections.get(&entry.id)
                && (!renew || !active.same_user(&folder))
            {
                continue;
            }
            changed_account |= self
                .metadata
                .bind_key(entry.id, folder.label_key(&entry.source));
            self.connections.insert(entry.id, folder.clone());
            self.metadata.queue_network(entry.id);
            self.analysis.defer_import(entry.id, &self.snapshot);
        }
        if changed_account {
            self.refresh_queue();
        } else {
            self.metadata.publish_keys(&self.queue, &mut self.snapshot);
        }
        self.share_library_keys();
    }

    /// Loads the core's already-selected target without recording navigation twice.
    fn open_current(&mut self, paused: bool) -> Result<(), String> {
        self.leave_network();
        self.analysis.reset(&mut self.snapshot);
        self.snapshot.rhythm = super::RhythmStatus::Detecting;
        self.snapshot.next_rhythm = None;
        let Some(index) = self.queue.current() else {
            return Ok(());
        };
        let entry = &self.queue.entries()[index];
        if crate::network::is_remote(&entry.source) {
            self.snapshot.current = Some(index);
            let Some(folder) = self.connections.get(&entry.id) else {
                let id = entry.id;
                self.stop_transport();
                self.snapshot.generation += 1;
                self.snapshot.duration = None;
                self.snapshot.eq_sample_rate = 0;
                self.metadata.select(Some(id), &mut self.snapshot);
                self.snapshot.reconnect = Some((self.snapshot.revision, id));
                return Ok(());
            };
            let track = folder.resolve(&entry.source)?;
            return self.open_network(track, Some(index), paused);
        }
        self.metadata
            .select(self.queue.current_id(), &mut self.snapshot);
        self.metadata.reload(&mut self.snapshot);
        self.edges.reset();
        self.snapshot.edge_status = super::EdgeStatus::Off;
        self.previous_restart_requested = None;
        self.player = None;
        self.snapshot.scanning = None;
        self.loaded = false;
        self.paused = paused;
        self.snapshot.generation += 1;
        self.snapshot.current = Some(index);
        self.snapshot.state = SessionState::Loading;
        self.info_refresh = None;
        self.info_warning_logged = false;
        self.spectrum_failed = false;
        self.snapshot.live_spectrum = None;
        self.snapshot.position = None;
        self.snapshot.duration = None;
        self.snapshot.seekable = false;
        self.publish();
        if self.cancelled() {
            return Ok(());
        }
        let path = &self.queue.entries()[index].source;
        let player = LocalPlayer::open_with_equalizer(
            path,
            self.output,
            true,
            self.snapshot.volume,
            self.snapshot.equalizer,
        )
        .map_err(|e| e.to_string())?;
        if self.cancelled() {
            drop(player);
            return Ok(());
        }
        self.amplitude = self.snapshot.volume.amplitude();
        self.audio_wait_started = Some(Instant::now());
        self.player = Some(player);
        Ok(())
    }

    /// Starts optional decoding only after this tick has confirmed native playback or pause.
    fn tick_analysis(&mut self) {
        let ready = self.loaded
            && matches!(
                self.snapshot.state,
                SessionState::Playing | SessionState::Paused
            );
        if ready {
            let next = self
                .rhythm
                .mix_target(&self.queue, &mut self.snapshot)
                .map(|index| &self.queue.entries()[index])
                .filter(|entry| {
                    !crate::network::is_remote(&entry.source)
                        || self.connections.contains_key(&entry.id)
                })
                .map(|entry| entry.id);
            self.analysis
                .request_automatic(&self.queue, &mut self.snapshot, next);
            self.analysis
                .prioritize_current(&self.queue, &mut self.snapshot);
        }
        let mixing_audibly = self.mixing.controls_gain();
        if mixing_audibly {
            // The two live streams own the decoder budget until handover.
            self.analysis.yield_to_current(&mut self.snapshot);
        }
        let local_ready = ready && !self.snapshot.network;
        let current_priority = local_ready
            && !mixing_audibly
            && self
                .rhythm
                .current_priority(&self.queue, &mut self.snapshot);
        let lookahead_priority = ready
            && !mixing_audibly
            && self
                .rhythm
                .lookahead_priority(&self.queue, &mut self.snapshot);
        let rhythm_priority = current_priority || lookahead_priority;
        if rhythm_priority {
            self.analysis.yield_to_current(&mut self.snapshot);
        }
        let full_analysis_waiting = if rhythm_priority {
            self.analysis.has_worker()
        } else {
            self.analysis.wants_worker()
        };
        let rhythm_player = if local_ready && !mixing_audibly {
            self.player.as_mut()
        } else {
            None
        };
        self.rhythm.tick(
            rhythm_player,
            &self.queue,
            &mut self.snapshot,
            full_analysis_waiting,
            lookahead_priority,
        );
        // Do not restart a preempted batch while the selected stream is still opening.
        let available = self.snapshot.state != SessionState::Loading
            && !self.rhythm.busy()
            && !rhythm_priority
            && !mixing_audibly;
        if ready && available {
            self.analysis
                .prioritize_next(&self.queue, &mut self.snapshot);
        }
        let analysis_player = if ready && available {
            self.player.as_mut()
        } else {
            None
        };
        self.analysis.tick(
            analysis_player,
            &self.queue,
            &mut self.snapshot,
            available,
            &self.connections,
        );
        if let Some((id, details)) = self.analysis.take_metadata() {
            self.metadata
                .network_details(&self.queue, &mut self.snapshot, id, details);
            self.sync_playback_order();
        }
        if let Some((id, duration)) = self.analysis.take_completed() {
            self.metadata
                .network_duration(&self.queue, &mut self.snapshot, id, duration);
            self.rhythm.invalidate(id, &mut self.snapshot);
        }
        if self.snapshot.network {
            self.update_network_analysis();
        }
        if self.snapshot.cover_pending
            && let Some(index) = self.snapshot.current
            && let Some(entry) = self.queue.entries().get(index)
            && crate::network::is_remote(&entry.source)
            && !matches!(
                self.snapshot.library_analysis.get(&entry.id),
                Some(super::LibraryAnalysisStatus::Queued | super::LibraryAnalysisStatus::Running)
            )
        {
            // No local cover job will finish for an offline, cancelled or failed remote row.
            self.snapshot.cover_pending = false;
            self.snapshot.cover_revision += 1;
        }
    }

    /// Change traversal without reopening audio or altering the saved source sequence.
    fn set_library_order(&mut self, order: super::LibraryOrder) {
        if self.snapshot.library_order == order {
            return;
        }
        self.snapshot.library_order = order;
        self.snapshot.rebuild_playback_order();
        self.snapshot.queue_revision += 1;
        self.sync_playback_order();
    }

    /// Apply label changes before natural EOF, lookahead and navigation use the queue.
    fn sync_playback_order(&mut self) {
        if !self
            .queue
            .set_playback_order(self.snapshot.playback_order.clone())
        {
            eprintln!("warn: invalid Library order, using manual playback order");
            self.snapshot.playback_order = None;
            self.queue.set_playback_order(None);
        }
    }

    /// Imported audio takes its tempo from the full report, never a local player cursor.
    fn update_network_analysis(&mut self) {
        use super::{AnalysisStatus, RhythmStatus};
        match &self.snapshot.analysis {
            AnalysisStatus::Complete(report)
            | AnalysisStatus::Running {
                preview: Some(report),
                ..
            } => {
                if !matches!(self.snapshot.rhythm, RhythmStatus::Ready(_)) {
                    self.snapshot.rhythm = RhythmStatus::Ready(Arc::new(report.tempo.clone()));
                }
            }
            AnalysisStatus::Unavailable | AnalysisStatus::Cancelled => {
                self.snapshot.rhythm = RhythmStatus::Unavailable;
            }
            _ => self.snapshot.rhythm = RhythmStatus::Detecting,
        }
    }

    /// Drains native lifecycle events, ramps gain and observes confirmed timing.
    fn tick(&mut self) -> Result<(), PlaybackError> {
        let elapsed = self.last_tick.elapsed().as_secs_f64().min(0.05);
        self.last_tick = Instant::now();
        if self.cancelled() {
            return Ok(());
        }
        if !self.previewing_network() {
            self.metadata
                .tick_network(&self.queue, &mut self.snapshot, &self.connections);
            self.metadata.tick(&self.queue, &mut self.snapshot);
            self.sync_playback_order();
            for id in self.metadata.take_network_misses() {
                if self.connections.contains_key(&id) {
                    self.metadata.queue_network(id);
                    self.analysis.defer_import(id, &self.snapshot);
                }
            }
        }
        // Continue gain intent while idle/paused/loading; no UI timer or command flood.
        let volume_elapsed = self.volume_tick.elapsed();
        self.volume_tick = Instant::now();
        if let Some(glide) = self.volume_glide.as_mut() {
            let (volume, complete) = glide.advance(volume_elapsed);
            self.snapshot.volume = volume;
            if complete {
                self.volume_glide = None;
            }
        }
        let Some(player) = self.player.as_mut() else {
            return Ok(());
        };
        match player.try_event()? {
            Some(PlaybackEvent::Loaded) => {
                self.loaded = true;
            }
            Some(PlaybackEvent::Ended) => {
                if self.snapshot.network && self.snapshot.current.is_none() {
                    self.stop_transport();
                    return Ok(());
                }
                if self.promote_mix()? {
                    return Ok(());
                }
                self.leave_network();
                self.edges.reset();
                self.snapshot.edge_status = super::EdgeStatus::Off;
                self.previous_restart_requested = None;
                self.player = None;
                self.snapshot.scanning = None;
                self.loaded = false;
                self.snapshot.state = SessionState::Ended;
                self.snapshot.position = self.snapshot.duration;
                self.snapshot.seekable = false;
                if self.queue.advance(Advance::Ended).is_some()
                    && let Err(error) = self.open_current(false)
                {
                    self.fail(error);
                }
                return Ok(());
            }
            None => {}
        }
        if !self.loaded {
            self.check_audio_wait();
            return Ok(());
        }
        if !self.spectrum_failed {
            match player.live_spectrum() {
                Ok(levels) => self.snapshot.live_spectrum = levels,
                Err(message) => {
                    eprintln!("warn: {message}");
                    self.snapshot.live_spectrum = None;
                    self.spectrum_failed = true;
                }
            }
        }
        // Optional presentation reads are bounded in cadence and never fail playback.
        if self
            .info_refresh
            .is_none_or(|last| last.elapsed() >= Duration::from_millis(500))
        {
            self.info_refresh = Some(Instant::now());
            match player.stream_info() {
                Ok(info) => self.snapshot.stream_info = info,
                Err(_) => {
                    self.snapshot.stream_info = None;
                    if !self.info_warning_logged {
                        eprintln!("warn: current audio information unavailable");
                        self.info_warning_logged = true;
                    }
                }
            }
        }
        let negotiated = player.equalizer_rate() == 0;
        if negotiated && !player.prepare_equalizer(self.snapshot.equalizer)? {
            // Seek/EOF can temporarily remove formats before the end event arrives.
            // Bound this pending interval, not time elapsed since the track was opened.
            self.check_audio_wait();
            return Ok(());
        }
        self.audio_wait_started = None;
        if !self.snapshot.network || self.snapshot.current.is_none() {
            self.edges.prepare(player, &mut self.snapshot)?;
        } else {
            self.edges.prepare_network(
                player,
                &mut self.snapshot,
                self.analysis.network_edges.as_ref(),
            )?;
        }
        if player.equalizer_rate() == 0 {
            // Initial TRIM or an excluded live edge sought; wait for its replacement graph.
            self.check_audio_wait();
            return Ok(());
        }
        let resume_needed = self.edges.take_resume_needed();
        if negotiated || resume_needed {
            player.set_paused(self.snapshot.scanning.is_none() && self.paused)?;
        }
        player.ramp_equalizer(self.snapshot.equalizer, elapsed)?;
        self.snapshot.eq_sample_rate = player.equalizer_rate();
        let target = self.snapshot.volume.amplitude();
        let difference = target - self.amplitude;
        let step = elapsed / 0.12;
        if difference.abs() > f64::EPSILON {
            self.amplitude += difference.clamp(-step, step);
            if !self.mixing.controls_gain() {
                player.set_amplitude(self.amplitude.clamp(0.0, 1.0))?;
            }
        }
        let timing = player.timing()?;
        self.snapshot.position = timing.position.map(|position| {
            self.edges
                .region
                .map_or(position, |region| position.clamp(region.start, region.end))
        });
        let start = self.edges.region.map_or(0.0, |region| region.start);
        let restart_observed = self
            .snapshot
            .position
            .is_some_and(|position| position >= start && position - start < 1.0);
        if self.previous_restart_requested.is_some_and(|requested| {
            restart_observed || requested.elapsed() >= Duration::from_secs(1)
        }) {
            self.previous_restart_requested = None;
        }
        self.snapshot.duration = self.edges.source_duration().or(timing.duration);
        if self.snapshot.network
            && let Some(index) = self.snapshot.current
            && let Some(duration) = timing.duration
            && let Some(track) = self.snapshot.tracks.get(index)
            && track.duration_seconds.is_none()
        {
            self.metadata.network_duration(
                &self.queue,
                &mut self.snapshot,
                self.queue.entries()[index].id,
                duration,
            );
        }
        self.snapshot.seekable = timing.seekable;
        self.snapshot.state = if timing.paused {
            SessionState::Paused
        } else {
            SessionState::Playing
        };
        Ok(())
    }

    /// Bounds each continuous initialization/reconfiguration wait while events keep draining.
    fn check_audio_wait(&mut self) {
        let started = self.audio_wait_started.get_or_insert_with(Instant::now);
        if started.elapsed() > Duration::from_secs(10) {
            self.fail("Audio initialization timed out; retry or open another file".into());
        }
    }

    /// Logs one safe failure where handled and retains the selected queue occurrence.
    fn fail(&mut self, message: String) {
        self.leave_network();
        eprintln!("error: {message}");
        self.rhythm.cancel();
        self.analysis.cancel(&mut self.snapshot);
        self.edges.reset();
        self.snapshot.edge_status = super::EdgeStatus::Off;
        self.previous_restart_requested = None;
        self.player = None;
        self.snapshot.scanning = None;
        self.loaded = false;
        self.snapshot.state = SessionState::Failed;
        self.snapshot.seekable = false;
        self.snapshot.error = Some(message);
    }
}
