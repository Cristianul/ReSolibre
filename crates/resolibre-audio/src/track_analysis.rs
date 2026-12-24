//! One cancellable original-stream analysis job; no source path or native diagnostic is published.

mod provenance;

use crate::original_audio::{self, SourceKey};
use resolibre_core::analysis::{TrackAnalysis, TrackAnalyzer};
use std::fs::File;
use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    mpsc::{self, Receiver},
};
use std::thread::{self, JoinHandle};
use std::time::Duration;

const DEADLINE: Duration = Duration::from_secs(300);
const UNAVAILABLE: &str = "Track analysis unavailable or resource limit reached";

/// Actual worker stages; decoding completion is not overall analysis completion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnalysisPhase {
    Opening,
    LoadingSpectrogram,
    Decoding,
    ResolvingTempo,
    DetectingSource { completed: usize, total: usize },
    Saving,
}

pub(crate) enum TrackInput {
    Retained(File, SourceKey),
    Path(std::path::PathBuf),
    Network {
        track: crate::network::NetworkTrack,
        cover: bool,
        playback: Option<Arc<crate::network::PlaybackBuffer>>,
    },
}

type CompletedTrack = (TrackAnalysis, Option<[u8; 32]>);

enum Prepared {
    Hit(TrackAnalysis, [u8; 32]),
    Opened {
        file: File,
        key: SourceKey,
        facts: Option<Vec<u8>>,
        origin: Option<EdgeOrigin>,
    },
}

impl TrackInput {
    /// Off-track imports can use a validated file hint. Live playback and manual retries
    /// retain the full audio identity check even when a hint exists.
    fn prepare(
        self,
        config: Option<&crate::analysis_cache::CacheConfig>,
        force: bool,
        cancel: &AtomicBool,
        metadata: &mpsc::SyncSender<crate::metadata::Details>,
        network_key: &OnceLock<[u8; 32]>,
    ) -> Result<Prepared, &'static str> {
        match self {
            Self::Retained(file, key) => Ok(Prepared::Opened {
                file,
                key,
                facts: Some(key.metadata_key()),
                origin: None,
            }),
            Self::Path(path) => {
                let file = crate::platform::open_media(&path, false).map_err(|_| UNAVAILABLE)?;
                let key = SourceKey::read(&file, u32::MAX).map_err(|_| UNAVAILABLE)?;
                let facts = key.metadata_key();
                if !force
                    && let Some((report, digest)) = config.and_then(|cache| cache.report(&facts))
                {
                    if !crate::analysis_cache::unchanged(&file, key, cancel) {
                        return Err(UNAVAILABLE);
                    }
                    return Ok(Prepared::Hit(report, digest));
                }
                Ok(Prepared::Opened {
                    file,
                    key,
                    facts: Some(facts),
                    origin: None,
                })
            }
            Self::Network {
                track,
                cover,
                playback,
            } => {
                let reference = track.label_key;
                if let Some(buffer) = playback
                    && let Some(file) = buffer.snapshot(cancel).map_err(|_| UNAVAILABLE)?
                {
                    if let Some(key) = buffer.facts {
                        let _ = network_key.set(key);
                    }
                    let recording = Recording {
                        reference,
                        facts: buffer.facts,
                        origin: Some(EdgeOrigin::Playback(Arc::downgrade(&buffer))),
                    };
                    return recording.prepare(file, cover, config, cancel, metadata);
                }
                let need_key = cover || config.is_some() || track.has_open_facts();
                let source = crate::network::Source::start(track).map_err(|_| UNAVAILABLE)?;
                let facts = source
                    .prepare_index(cancel, need_key)
                    .map_err(|_| UNAVAILABLE)?;
                if let Some(key) = facts {
                    let _ = network_key.set(key);
                }
                if !force
                    && !cover
                    && let (Some(cache), Some(facts)) = (config, facts)
                    && let Some((report, digest)) = cache.report(&facts)
                {
                    source.verify_hit(cancel).map_err(|_| UNAVAILABLE)?;
                    if let Some(labels) = cache.labels(&facts) {
                        cache.link_network_hit(&reference, &facts);
                        let _ = metadata.try_send(labels);
                    }
                    return Ok(Prepared::Hit(report, digest));
                }

                let file = source.analysis_file(cancel).map_err(|_| UNAVAILABLE)?;
                let recording = Recording {
                    reference,
                    facts,
                    origin: facts.filter(|_| cover).map(EdgeOrigin::Verified),
                };
                recording.prepare(file, cover, config, cancel, metadata)
            }
        }
    }
}

struct Recording {
    reference: [u8; 32],
    facts: Option<[u8; 32]>,
    origin: Option<EdgeOrigin>,
}

impl Recording {
    /// Probe the same private snapshot for both playback-buffer and independent transfers.
    fn prepare(
        self,
        file: File,
        cover: bool,
        config: Option<&crate::analysis_cache::CacheConfig>,
        cancel: &AtomicBool,
        metadata: &mpsc::SyncSender<crate::metadata::Details>,
    ) -> Result<Prepared, &'static str> {
        let key = SourceKey::read(&file, u32::MAX).map_err(|_| UNAVAILABLE)?;
        if let Ok(details) =
            crate::metadata::probe_file(&file, cover, cancel, std::time::Instant::now())
        {
            if let Some(cache) = config
                && !cancel.load(Ordering::Acquire)
            {
                cache.save_labels(
                    &self.facts.unwrap_or(self.reference),
                    &details,
                    Some(&self.reference),
                );
            }
            let _ = metadata.try_send(details);
        }
        // Never index the ephemeral copy's inode or timestamps.
        Ok(Prepared::Opened {
            file,
            key,
            facts: self.facts.map(Vec::from),
            origin: self.origin,
        })
    }
}

/// A weak reference identifies the exact playback bytes without extending their lifetime.
enum EdgeOrigin {
    Verified([u8; 32]),
    Playback(std::sync::Weak<crate::network::PlaybackBuffer>),
}

/// A complete measurement is usable only for this account, original file and selected stream.
pub(crate) struct NetworkEdges {
    origin: EdgeOrigin,
    pub stream: u32,
    pub analysis: resolibre_core::playback_edges::EdgeAnalysis,
}

impl NetworkEdges {
    /// Never match an unstamped independent download by URL, length or title.
    pub(crate) fn matches(&self, source: &crate::network::Source) -> bool {
        match &self.origin {
            EdgeOrigin::Verified(key) => source.edge_key() == Some(*key),
            EdgeOrigin::Playback(origin) => source
                .playback_buffer()
                .is_some_and(|buffer| origin.ptr_eq(&Arc::downgrade(&buffer))),
        }
    }
}

/// Reuse the current track's verified temporary copy, including on a spectrum cache hit.
/// Finish the cheap bounds pass before starting expensive spectral analysis.
fn network_edges(
    file: &File,
    key: SourceKey,
    origin: EdgeOrigin,
    cancel: &AtomicBool,
) -> Option<NetworkEdges> {
    let deadline = Duration::from_secs(15);
    original_audio::native::decode(
        file.try_clone().ok()?,
        key,
        cancel,
        deadline,
        |reader, started| {
            let stream = reader.selected_stream();
            let analysis = original_audio::pcm::decode(reader, cancel, started, deadline)?;
            Ok(NetworkEdges {
                origin,
                stream,
                analysis,
            })
        },
    )
    .ok()
}

pub(crate) struct TrackJob {
    pub(crate) bounds: Receiver<Option<NetworkEdges>>,
    cancel: Arc<AtomicBool>,
    progress: Arc<AtomicU64>,
    phase: Arc<AtomicUsize>,
    digest: Option<[u8; 32]>,
    network_key: Arc<OnceLock<[u8; 32]>>,
    metadata: Receiver<crate::metadata::Details>,
    preview_receiver: Receiver<Arc<TrackAnalysis>>,
    preview: Option<Arc<TrackAnalysis>>,
    thread: Option<JoinHandle<Result<CompletedTrack, &'static str>>>,
}

impl TrackJob {
    /// Starts one retained-file decoder; source identity is revalidated before returning results.
    pub(crate) fn start(
        file: File,
        key: SourceKey,
        cache_config: Option<Arc<crate::analysis_cache::CacheConfig>>,
    ) -> Result<Self, &'static str> {
        Self::start_input(TrackInput::Retained(file, key), cache_config, false)
    }

    /// Opens library sources on the background thread; explicit retries bypass stored measurements.
    pub(crate) fn start_input(
        input: TrackInput,
        cache_config: Option<Arc<crate::analysis_cache::CacheConfig>>,
        force: bool,
    ) -> Result<Self, &'static str> {
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(AtomicU64::new(0));
        let phase = Arc::new(AtomicUsize::new(0));
        let network_key = Arc::new(OnceLock::new());
        let worker_key = Arc::clone(&network_key);
        let worker_phase = Arc::clone(&phase);
        let worker_cancel = Arc::clone(&cancel);
        let worker_progress = Arc::clone(&progress);
        let current_network = matches!(&input, TrackInput::Network { cover: true, .. });
        let (bounds_sender, bounds) = mpsc::sync_channel(1);
        let (metadata_sender, metadata) = mpsc::sync_channel(1);
        let (preview_sender, preview_receiver) = mpsc::sync_channel(1);
        let thread = thread::Builder::new()
            .name("resolibre-analysis".into())
            .spawn(move || {
                let prepared = input.prepare(cache_config.as_deref(), force, &worker_cancel, &metadata_sender, &worker_key)?;
                let (file, key, facts, origin) = match prepared {
                    Prepared::Hit(report, digest) => return Ok((report, Some(digest))),
                    Prepared::Opened { file, key, facts, origin } => (file, key, facts, origin),
                };
                if current_network {
                    let measured = origin.and_then(|source| network_edges(&file, key, source, &worker_cancel));
                    let _ = bounds_sender.try_send(measured);
                }
                let retained = file.try_clone().map_err(|_| UNAVAILABLE)?;
                let mut cached = crate::analysis_cache::CachedInput::open(
                    cache_config.as_deref(),
                    &file,
                    key,
                    &worker_cancel,
                );
                if let (Some(facts), Some(cached)) = (&facts, &mut cached)
                    && crate::analysis_cache::unchanged(&file, key, &worker_cancel)
                    && cached
                        .database
                        .save_track_source(facts, &cached.identity)
                        .is_err()
                    && let Some(config) = &cache_config
                {
                    config.warn();
                }
                if !force && let Some(cached) = &cached {
                    match cached.database.track(&cached.identity) {
                        Ok(Some(report)) => {
                            if crate::analysis_cache::unchanged(&file, key, &worker_cancel) {
                                return Ok((report, Some(cached.identity.digest)));
                            }
                            return Err(UNAVAILABLE);
                        }
                        Ok(None) => {}
                        Err(_) => {
                            if let Some(config) = &cache_config {
                                config.warn();
                            }
                        }
                    }
                }
                if !crate::analysis_cache::unchanged(&file, key, &worker_cancel) {
                    return Err(UNAVAILABLE);
                }
                worker_phase.store(1, Ordering::Relaxed);
                let mut analyzer = None;
                original_audio::native::decode(
                    file,
                    key,
                    &worker_cancel,
                    DEADLINE,
                    |reader, started| {
                        let expected = reader.expected_format();
                        original_audio::pcm::stream(
                            reader,
                            &worker_cancel,
                            started,
                            DEADLINE,
                            |rate, channels, samples| {
                                if (rate, channels) != expected {
                                    return Err(());
                                }
                                if analyzer.is_none() {
                                    analyzer =
                                        Some(TrackAnalyzer::new(rate, channels).map_err(|_| ())?);
                                }
                                let analyzer = analyzer.as_mut().ok_or(())?;
                                let work_started = std::time::Instant::now();
                                analyzer.push(samples).map_err(|_| ())?;
                                worker_progress.store(
                                    (analyzer.decoded_seconds() * 1000.0) as u64,
                                    Ordering::Relaxed,
                                );
                                // Give playback/control threads regular scheduling opportunities during a full decode.
                                thread::sleep(
                                    (work_started.elapsed() * 3).clamp(
                                        Duration::from_micros(200),
                                        Duration::from_millis(25),
                                    ),
                                );
                                Ok(())
                            },
                        )?;
                        Ok(())
                    },
                )
                .map_err(|_| UNAVAILABLE)?;
                if worker_cancel.load(Ordering::Relaxed) {
                    return Err(UNAVAILABLE);
                }
                worker_phase.store(2, Ordering::Relaxed);
                let mut report = analyzer
                    .ok_or(UNAVAILABLE)?
                    .finish()
                    .map_err(|_| UNAVAILABLE)?;
                if !crate::analysis_cache::unchanged(&retained, key, &worker_cancel) {
                    return Err(UNAVAILABLE);
                }
                // Publish one immutable, source-checked plot before the slower detector runs.
                // Its bounded matrix is copied once so the final verdict can be written independently.
                let _ = preview_sender.try_send(Arc::new(report.clone()));
                report.provenance = provenance::analyze(&retained, key, &report, &worker_cancel, &worker_phase);
                if !crate::analysis_cache::unchanged(&retained, key, &worker_cancel) {
                    return Err(UNAVAILABLE);
                }
                if report.provenance == resolibre_core::analysis::provenance::ProvenanceReport::Unavailable {
                    eprintln!("warn: lossy-source detection unavailable; retaining spectral and tempo analysis");
                }
                worker_phase.store(3, Ordering::Relaxed);
                if let Some(cached) = &mut cached
                    && cached
                        .database
                        .save_track(&cached.identity, &report)
                        .is_err()
                    && let Some(config) = &cache_config
                {
                    config.warn();
                }
                if !crate::analysis_cache::unchanged(&retained, key, &worker_cancel) {
                    return Err(UNAVAILABLE);
                }
                let digest = cached.as_ref().map(|cached| cached.identity.digest);
                Ok((report, digest))
            })
            .map_err(|_| UNAVAILABLE)?;
        Ok(Self {
            cancel,
            progress,
            phase,
            digest: None,
            network_key,
            bounds,
            metadata,
            preview_receiver,
            preview: None,
            thread: Some(thread),
        })
    }

    /// Deliver tags and timing before the expensive spectrum and tempo pass finishes.
    pub(crate) fn take_metadata(&self) -> Option<crate::metadata::Details> {
        self.metadata.try_recv().ok()
    }

    /// Receives at most one complete spectral/tempo preview without waiting on the detector or transport.
    pub(crate) fn preview(&mut self) -> Option<Arc<TrackAnalysis>> {
        if let Ok(report) = self.preview_receiver.try_recv() {
            self.preview = Some(report);
        }
        self.preview.as_ref().map(Arc::clone)
    }

    /// Returns only a completed worker's validated original-audio key for historical report inspection.
    pub(crate) fn digest(&self) -> Option<[u8; 32]> {
        self.digest
    }

    /// Identifies the remote original even when analysis used a temporary local file.
    pub(crate) fn network_key(&self) -> Option<[u8; 32]> {
        self.network_key.get().copied()
    }

    /// Signals cancellation without joining on the playback/control thread.
    pub(crate) fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    /// Returns decoded source seconds, independent of inaccurate container duration estimates.
    pub(crate) fn progress(&self) -> f64 {
        self.progress.load(Ordering::Relaxed) as f64 / 1000.0
    }

    /// Reads one atomic stage/counter snapshot, avoiding inconsistent excerpt totals during polling.
    pub(crate) fn phase(&self) -> AnalysisPhase {
        match self.phase.load(Ordering::Relaxed) {
            0 => AnalysisPhase::Opening,
            1 => AnalysisPhase::Decoding,
            2 => AnalysisPhase::ResolvingTempo,
            3 => AnalysisPhase::Saving,
            value => AnalysisPhase::DetectingSource {
                completed: (value >> 8) & 0xff,
                total: value & 0xff,
            },
        }
    }

    /// Joins only an already-finished worker; cancellation/replacement remains responsive.
    pub(crate) fn poll(&mut self) -> Option<Result<TrackAnalysis, &'static str>> {
        if !self.thread.as_ref()?.is_finished() {
            return None;
        }
        let result = self.thread.take()?.join().unwrap_or(Err(UNAVAILABLE));
        Some(result.map(|(report, digest)| {
            self.digest = digest;
            report
        }))
    }
}

impl Drop for TrackJob {
    /// Final shutdown reaps owned work; ordinary cancellation polls completion before dropping the job.
    fn drop(&mut self) {
        self.cancel();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests;
