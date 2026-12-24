//! Low-cost queue indexing, independent of the full spectrum and tempo decoder.

use super::{Details, Job, SEARCH_FIELDS};
use crate::analysis_cache::CacheConfig;
use crate::{
    AudioOutput, Input, LocalPlayer,
    network::{NetworkTrack, Source},
};
use resolibre_core::PlaybackEvent;
use std::ffi::CString;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

impl Job {
    /// Read one remote header on a bounded worker without ever opening an audio device.
    pub(crate) fn start_network(
        track: NetworkTrack,
        cache: Option<Arc<CacheConfig>>,
    ) -> Result<Self, ()> {
        let cancel = Arc::new(AtomicBool::new(false));
        let observed = cancel.clone();
        let thread = std::thread::Builder::new()
            .name("network-metadata".into())
            .spawn(move || probe(track, &observed, cache.as_deref()))
            .map_err(|_| ())?;
        Ok(Self {
            cancel,
            thread: Some(thread),
        })
    }
}

/// A paused, private demuxer can seek to container headers without copying the entire file.
fn probe(
    track: NetworkTrack,
    cancel: &AtomicBool,
    cache: Option<&CacheConfig>,
) -> Result<Details, ()> {
    let end = Instant::now() + Duration::from_secs(8);
    let reference = track.label_key;
    let source = Source::probe(track).map_err(|_| ())?;
    let facts = source
        .prepare_index(cancel, cache.is_some())
        .map_err(|_| ())?;
    if let (Some(cache), Some(facts)) = (cache, facts)
        && let Some(labels) = cache.labels(&facts)
        && labels.lossless.is_some()
    {
        source.verify_hit(cancel).map_err(|_| ())?;
        cache.link_network_hit(&reference, &facts);
        return Ok(labels);
    }
    let mut player =
        LocalPlayer::open_input(Input::Network(source), AudioOutput::Silent, None, None)
            .map_err(|_| ())?;
    while Instant::now() < end && !cancel.load(Ordering::Acquire) {
        match player.poll_event_timeout(0.025).map_err(|_| ())? {
            Some(PlaybackEvent::Loaded) => {
                let labels = details(&mut player)?;
                if let Some(cache) = cache
                    && !cancel.load(Ordering::Acquire)
                {
                    cache.save_labels(&facts.unwrap_or(reference), &labels, Some(&reference));
                }
                return Ok(labels);
            }
            Some(PlaybackEvent::Ended) => break,
            None => {}
        }
    }
    Err(())
}

/// Never retain an arbitrarily large native string. The normal tag sanitizer limits display text.
fn bounded_text(bytes: &[u8]) -> String {
    let length = bytes.len().min(1024);
    String::from_utf8_lossy(&bytes[..length]).into_owned()
}

/// Feed the shared tag, search and duration parsers the same fields as the full file probe.
fn details(player: &mut LocalPlayer) -> Result<Details, ()> {
    let mut tags = serde_json::Map::new();
    for field in SEARCH_FIELDS {
        let property = CString::new(format!("metadata/by-key/{field}")).map_err(|_| ())?;
        if let Ok(Some(value)) = player.read_identifier(&property, bounded_text) {
            tags.insert(field.to_owned(), value.into());
        }
    }
    let duration = player.timing().map_err(|_| ())?.duration;
    let json = serde_json::json!({
        "streams": [{"codec_type": "audio", "duration": duration, "tags": tags}]
    });
    Ok(Details {
        tags: super::media_tags(&json),
        title: super::track_title(&json),
        search_text: super::search_tags(&json),
        duration_seconds: super::track_duration(&json),
        lossless: player.stream_info().ok().flatten().map(|info| {
            info.codec.compression() == resolibre_core::track_info::CompressionKind::Lossless
        }),
        cover: None,
    })
}
