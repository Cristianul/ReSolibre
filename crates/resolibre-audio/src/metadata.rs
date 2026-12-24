//! Read-only tag and embedded-cover probing, isolated from playback and UI threads.

mod network;
mod process;
#[cfg(all(test, unix))]
mod tests;

use crate::edge_analysis::SourceKey;
use serde_json::Value;
use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread::{self, JoinHandle};
use std::time::Instant;

pub const COVER_SIDE: u32 = 512;
const COVER_BYTES: usize = COVER_SIDE as usize * COVER_SIDE as usize * 4;

/// Validated square RGBA thumbnail; no path, encoded image or native handle reaches the UI.
#[derive(Clone, Debug)]
pub struct Cover {
    pub rgba: Arc<[u8]>,
}

/// Sanitized display fields from the same probe as the current or incoming cover.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MediaTags {
    pub title: String,
    pub artist: String,
    pub album: String,
}

pub(crate) struct Details {
    pub tags: MediaTags,
    pub title: Option<String>,
    pub search_text: String,
    pub duration_seconds: Option<u32>,
    pub lossless: Option<bool>,
    pub cover: Option<Arc<Cover>>,
}

impl From<resolibre_storage::metadata::Metadata> for Details {
    /// Cached rows serve the Library. The current track still requests artwork and full tags.
    fn from(record: resolibre_storage::metadata::Metadata) -> Self {
        Self {
            tags: MediaTags::default(),
            title: record.title,
            search_text: record.search_text,
            duration_seconds: record.duration_seconds,
            lossless: record.lossless,
            cover: None,
        }
    }
}

pub(crate) struct Job<T = Details> {
    cancel: Arc<AtomicBool>,
    thread: Option<JoinHandle<Result<T, ()>>>,
}

impl Job {
    /// Probes one local source; one session owns at most one job, with no detached work.
    #[cfg(test)]
    pub(crate) fn start(path: PathBuf, cover: bool) -> Result<Self, ()> {
        Self::start_cached(path, cover, None)
    }

    /// Reuses unchanged metadata in a background job; only a current cover requires image probing.
    pub(crate) fn start_cached(
        path: PathBuf,
        cover: bool,
        cache: Option<Arc<crate::analysis_cache::CacheConfig>>,
    ) -> Result<Self, ()> {
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let thread = thread::Builder::new()
            .name("resolibre-metadata".into())
            .spawn(move || inspect_cached(path, cover, &worker_cancel, cache.as_deref()))
            .map_err(|_| ())?;
        Ok(Self {
            cancel,
            thread: Some(thread),
        })
    }
}

impl<T> Job<T> {
    /// Signal cancellation without waiting for a network reader on the playback thread.
    pub(crate) fn cancel(&self) {
        self.cancel.store(true, Ordering::Release);
    }

    /// A completed probe can still be superseded before the session polls its result.
    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }

    /// Returns a completed result once; callers never wait for decoding here.
    pub(crate) fn poll(&mut self) -> Option<Result<T, ()>> {
        if !self.thread.as_ref()?.is_finished() {
            return None;
        }
        Some(self.thread.take()?.join().unwrap_or(Err(())))
    }
}

impl<T> Drop for Job<T> {
    /// Cancels bounded subprocess I/O and reaps the owned worker before releasing it.
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Revalidates regular-file facts on cache hits and after probes; storage failure falls back safely.
fn inspect_cached(
    path: PathBuf,
    want_cover: bool,
    cancel: &AtomicBool,
    config: Option<&crate::analysis_cache::CacheConfig>,
) -> Result<Details, ()> {
    let file = crate::platform::open_media(&path, false).map_err(|_| ())?;
    let key = SourceKey::read(&file, 0).map_err(|_| ())?;
    let facts = key.metadata_key();
    let known = config.and_then(|cache| cache.labels(&facts));
    if !want_cover
        && known
            .as_ref()
            .is_some_and(|details| details.lossless.is_some())
        && let Some(details) = known
    {
        return crate::analysis_cache::unchanged(&file, key, cancel)
            .then_some(details)
            .ok_or(());
    }

    let reference = if config.is_some() && known.is_none() {
        crate::platform::independent_file(&file)
            .ok()
            .and_then(|input| resolibre_storage::metadata::file_reference(input, cancel))
    } else {
        None
    };
    let copied = if !want_cover && let (Some(cache), Some(reference)) = (config, reference) {
        cache
            .copied_labels(&reference)
            .filter(|label| label.lossless.is_some())
    } else {
        None
    };
    let details = match copied {
        Some(labels) => labels,
        None => probe_file(&file, want_cover, cancel, Instant::now())?,
    };
    if !crate::analysis_cache::unchanged(&file, key, cancel) {
        return Err(());
    }
    if let Some(cache) = config {
        cache.save_labels(&facts, &details, reference.as_ref());
    }
    Ok(details)
}

/// Reuse the restricted descriptor probe for local media and private network snapshots.
/// The temporary file identity must never become a persistent metadata key.
pub(crate) fn probe_file(
    file: &std::fs::File,
    want_cover: bool,
    cancel: &AtomicBool,
    started: Instant,
) -> Result<Details, ()> {
    let key = SourceKey::read(file, 0).map_err(|_| ())?;
    let bytes = process::probe(file, cancel, started)?;
    let json: Value = serde_json::from_slice(&bytes).map_err(|_| ())?;
    let title = track_title(&json);
    let search_text = search_tags(&json);
    let cover = if want_cover {
        cover_stream(&json).and_then(|stream| {
            let rgba = process::cover(file, stream, cancel, started).ok()?;
            if rgba.len() != COVER_BYTES {
                return None;
            }
            Some(Arc::new(Cover { rgba: rgba.into() }))
        })
    } else {
        None
    };
    if cancel.load(Ordering::Relaxed) || SourceKey::read(file, 0).map_err(|_| ())? != key {
        return Err(());
    }
    Ok(Details {
        tags: media_tags(&json),
        title,
        search_text,
        duration_seconds: track_duration(&json),
        lossless: track_lossless(&json),
        cover,
    })
}

/// Use the same codec allowlist as Track Info. Extensions and provenance are not codec evidence.
fn track_lossless(json: &Value) -> Option<bool> {
    let audio = json["streams"]
        .as_array()?
        .iter()
        .find(|stream| stream["codec_type"] == "audio")?;
    let codec = crate::formats::audio_codec(audio["codec_name"].as_str()?.as_bytes());
    Some(codec.compression() == resolibre_core::track_info::CompressionKind::Lossless)
}

/// Prefers first-audio-stream timing, then container timing; ignores individual video streams.
fn track_duration(json: &Value) -> Option<u32> {
    let audio = json["streams"]
        .as_array()?
        .iter()
        .find(|stream| stream["codec_type"] == "audio")?;
    duration_seconds(&audio["duration"]).or_else(|| duration_seconds(&json["format"]["duration"]))
}

/// Accepts finite nonnegative seconds within u32 bounds; display precision is whole seconds.
fn duration_seconds(value: &Value) -> Option<u32> {
    let seconds = match value.as_str() {
        Some(text) => text.parse::<f64>().ok()?,
        None => value.as_f64()?,
    };
    if !seconds.is_finite() || seconds < 0.0 || seconds > f64::from(u32::MAX) {
        return None;
    }
    Some(seconds.floor() as u32)
}

/// Prefers container tags and never infers artist or album from paths or display separators.
fn media_tags(json: &Value) -> MediaTags {
    let Some(audio) = json["streams"].as_array().and_then(|streams| {
        streams
            .iter()
            .find(|stream| stream["codec_type"] == "audio")
    }) else {
        return MediaTags::default();
    };
    let field = |key| {
        tag(&json["format"]["tags"], key)
            .or_else(|| tag(&audio["tags"], key))
            .unwrap_or_default()
    };
    MediaTags {
        title: field("title"),
        artist: field("artist"),
        album: field("album"),
    }
}

/// Keeps the existing combined label and filename fallback for the queue.
fn track_title(json: &Value) -> Option<String> {
    let tags = media_tags(json);
    if tags.title.is_empty() {
        return None;
    }
    if tags.artist.is_empty() {
        return Some(tags.title);
    }
    Some(format!("{} – {}", tags.artist, tags.title))
}

const SEARCH_FIELDS: [&str; 8] = [
    "artist",
    "title",
    "album",
    "album_artist",
    "date",
    "year",
    "disc",
    "discnumber",
];

/// Collects only searchable music tags, with container precedence and the existing per-field bounds.
fn search_tags(json: &Value) -> String {
    let audio = json["streams"].as_array().and_then(|streams| {
        streams
            .iter()
            .find(|stream| stream["codec_type"] == "audio")
    });
    let Some(audio) = audio else {
        return String::new();
    };
    // Keep empty slots so an album cannot become the artist when tags are missing.
    let fields = SEARCH_FIELDS.map(|name| {
        tag(&json["format"]["tags"], name)
            .or_else(|| tag(&audio["tags"], name))
            .unwrap_or_default()
    });
    fields.join("\n").to_lowercase()
}

/// Borrow lowercase artist and song keys from a Library label, including its filename fallback.
pub fn library_sort_fields<'a>(display: &str, search: &'a str) -> (&'a str, &'a str) {
    let mut fields = search.split('\n');
    let filename = fields.next().unwrap_or_default();
    let Some(artist) = fields.next() else {
        return ("", filename);
    };
    let title = fields.next().unwrap_or_default();

    if fields.count() == SEARCH_FIELDS.len() - 2 {
        let song = if title.is_empty() { filename } else { title };
        return (artist, song);
    }

    // Older cache records omitted empty slots. Only accept keys confirmed by the
    // complete display label, since a dash may also be part of either tag.
    let label = display.to_lowercase();
    if label == artist {
        return ("", artist);
    }
    if !title.is_empty() && label == format!("{artist} – {title}") {
        return (artist, title);
    }
    ("", filename)
}

/// Bounds Unicode text and neutralizes control/bidi characters before plain-text presentation.
fn tag(tags: &Value, name: &str) -> Option<String> {
    let value = tags
        .as_object()?
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))?
        .1
        .as_str()?;
    let value: String = value
        .chars()
        .take(160)
        .map(|character| {
            if character.is_control()
                || matches!(character, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            {
                ' '
            } else {
                character
            }
        })
        .collect();
    let value = value.trim();
    if value.is_empty() {
        None
    } else {
        Some(value.to_owned())
    }
}

/// Selects an actual attached picture, never a video frame; reject oversized source dimensions.
fn cover_stream(json: &Value) -> Option<u32> {
    json["streams"].as_array()?.iter().find_map(|stream| {
        if stream["disposition"]["attached_pic"].as_u64()? != 1 {
            return None;
        }
        let width = stream["width"].as_u64()?;
        let height = stream["height"].as_u64()?;
        if width == 0 || height == 0 || width > 4096 || height > 4096 || width * height > 4_194_304
        {
            return None;
        }
        u32::try_from(stream["index"].as_u64()?).ok()
    })
}

/// Small startup records, loaded together so cached rows do not wait one transport tick each.
pub(crate) type WarmMetadata = Vec<(u64, Details)>;

impl Job<WarmMetadata> {
    /// Restores only unchanged metadata; never hashes, probes or decodes music during warmup.
    pub(crate) fn warm(
        entries: Vec<(u64, PathBuf, Option<[u8; 32]>)>,
        config: Arc<crate::analysis_cache::CacheConfig>,
    ) -> Result<Self, ()> {
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let thread = thread::Builder::new()
            .name("resolibre-metadata-load".into())
            .spawn(move || {
                let Some(database) = config.database() else {
                    return Ok(Vec::new());
                };
                let mut records = Vec::new();
                for (id, path, reference) in entries {
                    if worker_cancel.load(Ordering::Relaxed) {
                        return Err(());
                    }
                    if crate::network::is_remote(&path) {
                        if let Some(reference) = reference {
                            match database.linked_metadata(&reference, false) {
                                Ok(Some(record)) => records.push((id, Details::from(record))),
                                Ok(None) => {}
                                Err(_) => config.warn(),
                            }
                        }
                        continue;
                    }
                    let Ok(file) = crate::platform::open_media(&path, false) else {
                        continue;
                    };
                    let Ok(key) = SourceKey::read(&file, 0) else {
                        continue;
                    };
                    match database.metadata(&key.metadata_key()) {
                        Ok(Some(record))
                            if crate::analysis_cache::unchanged(&file, key, &worker_cancel) =>
                        {
                            records.push((id, Details::from(record)));
                        }
                        Err(_) => {
                            config.warn();
                        }
                        _ => {}
                    }
                }
                Ok(records)
            })
            .map_err(|_| ())?;
        Ok(Self {
            cancel,
            thread: Some(thread),
        })
    }
}
