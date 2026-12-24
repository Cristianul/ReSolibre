//! Map the local session to approved labels. Never export private search text or provider IDs.
use resolibre_audio::{
    metadata::COVER_SIDE,
    session::{AnalysisStatus, RhythmStatus, Snapshot},
};
use resolibre_core::{
    playback_edges::FadeMode, queue::RepeatMode, session::SessionState, track_info::CompressionKind,
};
use resolibre_link::{Format, PAGE, Row, SIDE, State, label};

use std::{
    path::PathBuf,
    sync::{Arc, Weak},
    time::{Duration, Instant},
};

/// A metadata update does not invalidate queue offsets. Wait for the first transfer to
/// complete and the labels to settle before refreshing them as one new edition.
#[derive(Default)]
pub(super) struct Catalog {
    paths: Option<Weak<[PathBuf]>>,
    pub structure: u64,
    published: u64,
    observed: u64,
    refresh_after: Option<Instant>,
}

impl Catalog {
    /// Structural edits invalidate pages and stale commands immediately.
    pub fn observe(&mut self, s: &Snapshot, offset: usize, now: Instant) -> u64 {
        let paths = Arc::downgrade(&s.saved.paths);
        if self.paths.as_ref().is_none_or(|old| !old.ptr_eq(&paths)) {
            self.paths = Some(paths);
            self.structure += 1;
            self.observed = s.queue_revision;
            self.published = self.observed;
            self.refresh_after = None;
        } else if self.observed != s.queue_revision {
            self.observed = s.queue_revision;
            self.refresh_after = Some(now + Duration::from_secs(2));
        } else if offset >= s.tracks.len()
            && self.refresh_after.is_some_and(|deadline| now >= deadline)
        {
            self.published = self.observed;
            self.refresh_after = None;
        }
        self.published
    }
}

/// Copy the full player cover once per image revision into fixed raw pixels.
pub(super) fn cover_pixels(s: &Snapshot) -> String {
    if s.network
        && s.cover.is_none()
        && let Some(preview) = &s.catalog_preview
    {
        let Some(art) = &preview.art else {
            return String::new();
        };
        let (width, height) = (art.width as usize, art.height as usize);
        if !(1..=160).contains(&width)
            || !(1..=160).contains(&height)
            || art.rgba.len() != width * height * 4
        {
            return String::new();
        }
        // Reuse the paired player's fixed RGB transfer, never the source image or URL.
        let mut rgb = Vec::with_capacity(resolibre_link::RGB);
        for y in 0..SIDE {
            let start = (y * height / SIDE) * width;
            for x in 0..SIDE {
                let offset = (start + x * width / SIDE) * 4;
                rgb.extend_from_slice(&art.rgba[offset..offset + 3]);
            }
        }
        return resolibre_link::artwork(&rgb).unwrap_or_default();
    }
    let Some(cover) = s.cover.as_ref().filter(|_| !s.cover_pending) else {
        return String::new();
    };
    const { assert!(SIDE == COVER_SIDE as usize) };
    if cover.rgba.len() != SIDE * SIDE * 4 {
        return String::new();
    }
    let mut rgb = Vec::with_capacity(resolibre_link::RGB);
    for pixel in cover.rgba.as_chunks::<4>().0 {
        rgb.extend_from_slice(&pixel[..3]);
    }
    resolibre_link::artwork(&rgb).unwrap_or_default()
}

/// Send position-matched tempo and one bounded page from the queue the commands address.
pub(super) fn state(
    s: &Snapshot,
    revision: u64,
    offset: usize,
    cover: std::sync::Arc<str>,
) -> State {
    let first = offset.min(s.tracks.len());
    let queue = s
        .tracks
        .iter()
        .skip(first)
        .take(PAGE)
        .map(|t| Row {
            title: label(&t.title),
            duration: t.duration_seconds.unwrap_or_default().min(i32::MAX as u32),
        })
        .collect();
    let tempo = match &s.analysis {
        AnalysisStatus::Complete(report) => Some(&report.tempo),
        _ => match &s.rhythm {
            RhythmStatus::Ready(report) => Some(report.as_ref()),
            _ => None,
        },
    };
    let format = s.stream_info.map(|info| Format {
        codec: info.codec.label().into(),
        lossless: info.codec.compression() == CompressionKind::Lossless,
        rate: info.sample_rate_hz,
        depth: info.bits_per_sample,
        channels: info.channels,
        kbps: None,
    });
    State {
        revision,
        catalog: s.queue_revision,
        index: s.current.map(|i| i as u32),
        title: if s.network
            && let Some(preview) = &s.catalog_preview
        {
            label(&preview.title)
        } else if !s.tags.title.is_empty() {
            label(&s.tags.title)
        } else {
            s.current
                .and_then(|i| s.tracks.get(i))
                .map(|t| label(&t.title))
                .unwrap_or_default()
        },
        artist: label(&s.tags.artist),
        format,
        cover: Some(cover),
        bpm: tempo.and_then(|t| t.bpm_at(s.position.unwrap_or_default())),
        playing: s.state == SessionState::Playing,
        position: s.position.unwrap_or_default() as u32,
        duration: if s.seekable {
            s.duration.unwrap_or_default() as u32
        } else {
            0
        },
        volume: s.volume.percent().round() as u8,
        enabled: s.equalizer.enabled(),
        bands: s.equalizer.bands(),
        preamp: s.equalizer.preamp(),
        shuffle: s.shuffle,
        repeat: match s.repeat {
            RepeatMode::Off => 0,
            RepeatMode::One => 1,
            RepeatMode::All => 2,
        },
        trim: s.edges.trim,
        mix: s.mix_enabled,
        fade: match s.edges.fade {
            FadeMode::Off => 0,
            FadeMode::In => 1,
            FadeMode::Out => 2,
            FadeMode::Both => 3,
        },
        first: first as u32,
        queue,
        total: s.tracks.len() as u32,
        service: None,
    }
}

/// Keep received facts separate from desktop DSP and technical measurements.
pub(super) fn facts(peer: &State) -> String {
    let mut fields = Vec::new();
    if let Some(f) = &peer.format {
        fields.push(f.codec.clone());
        if let Some(depth) = f.depth {
            fields.push(format!("{depth}-bit"));
        }
        if let Some(rate) = f.rate {
            fields.push(format!("{} kHz", rate as f64 / 1000.0));
        }
        if let Some(rate) = f.kbps {
            fields.push(format!("{rate} kbps"));
        }
        if let Some(n) = f.channels {
            fields.push(match n {
                1 => "Mono".into(),
                2 => "Stereo".into(),
                _ => format!("{n} ch"),
            });
        }
    }
    if let Some(bpm) = peer.bpm {
        fields.push(format!("{bpm:.0} BPM"));
    }
    fields.join(" · ")
}

/// The main transport and EQ follow the same confirmed state, never the controller's local decoder.
pub(super) fn render(w: &crate::PlayerWindow, peer: &State) {
    use crate::{RepeatState, presentation::clock_label};
    let text = if peer.title.is_empty() {
        "No track selected".into()
    } else if peer.artist.is_empty() {
        peer.title.clone()
    } else {
        format!("{} · {}", peer.artist, peer.title)
    };
    w.set_track_title(text.into());
    w.set_state_label(w.get_device_name());
    w.set_current(peer.index.map_or(-1, |i| i as i32));
    w.set_other_current(-1);
    w.set_incoming_title("".into());
    w.set_title_mix_progress(0.);
    w.set_position(peer.position as f32);
    w.set_duration(peer.duration.max(1) as f32);
    w.set_time_label(clock_label(peer.index.map(|_| peer.position as f64)).into());
    w.set_duration_label(clock_label((peer.duration > 0).then_some(peer.duration as f64)).into());
    w.set_volume(peer.volume.into());
    w.set_playing(peer.playing);
    w.set_can_play(peer.total > 0);
    w.set_can_seek(peer.duration > 0);
    w.set_can_previous(peer.total > 0);
    w.set_previous_navigates(true);
    w.set_can_next(peer.total > 1);
    w.set_shuffle(peer.shuffle);
    w.set_repeat_mode(match peer.repeat {
        1 => RepeatState::One,
        2 => RepeatState::All,
        _ => RepeatState::Off,
    });
    w.set_trim_enabled(peer.trim);
    w.set_trim_regions(false);
    w.set_fade_mode(peer.fade.into());
    w.set_mix_enabled(peer.mix);
    w.set_mix_caption("".into());
    w.set_mix_start(0.);
    w.set_mix_end(0.);
    w.set_mix_remaining_label("".into());
    w.set_technical_info(facts(peer).into());
    w.set_lossless(peer.format.as_ref().is_some_and(|f| f.lossless));
    w.set_live_available(false);
    w.set_analysis_enabled(false);
    w.set_analysis_pending(0);
    w.set_analysis_states(Default::default());
    w.set_cover_loading(false);
    if let Ok(eq) = resolibre_core::equalizer::Equalizer::new(peer.enabled, peer.bands, peer.preamp)
    {
        crate::equalizer::show_settings(w, eq, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use resolibre_audio::session::TrackLabel;

    /// Single-pixel detail at both ends survives the conversion, but pending artwork is withheld.
    #[test]
    fn encrypted_cover_keeps_player_resolution() {
        let mut rgba = vec![0; SIDE * SIDE * 4];
        rgba[4..8].copy_from_slice(&[21, 42, 63, 255]);
        rgba[SIDE * SIDE * 4 - 4..].copy_from_slice(&[5, 6, 7, 255]);
        let mut snapshot = Snapshot {
            cover: Some(resolibre_audio::metadata::Cover { rgba: rgba.into() }.into()),
            ..Default::default()
        };
        let pixels = resolibre_link::pixels(&cover_pixels(&snapshot)).unwrap();
        assert_eq!(pixels.len(), 512 * 512 * 3);
        assert_eq!(&pixels[3..6], &[21, 42, 63]);
        assert_eq!(&pixels[pixels.len() - 3..], &[5, 6, 7]);
        snapshot.cover_pending = true;
        assert!(cover_pixels(&snapshot).is_empty());
    }

    /// A network preview needs neither a local queue entry nor a server address.
    #[test]
    fn paired_catalog_preview() {
        use resolibre_audio::network::catalog::{Preview, Thumbnail};
        let snapshot = Snapshot {
            network: true,
            catalog_preview: Some(Arc::new(Preview {
                title: "Test song".into(),
                art: Some(Thumbnail {
                    width: 1,
                    height: 1,
                    rgba: vec![1, 2, 3, 255],
                }),
            })),
            ..Default::default()
        };
        let art = cover_pixels(&snapshot);
        assert_eq!(&resolibre_link::pixels(&art).unwrap()[..3], &[1, 2, 3]);
        assert_eq!(state(&snapshot, 1, 0, art.into()).title, "Test song");
    }

    /// The same medley must be identifiable in the paired player and Library.
    #[test]
    fn paired_medley_titles() {
        let mut snapshot = Snapshot {
            network: true,
            current: Some(0),
            tracks: vec![TrackLabel {
                network: false,
                lossless: false,
                id: 117,
                title: "Artist – First / Second".into(),
                search_text: "private".into(),
                duration_seconds: Some(387),
            }]
            .into(),
            ..Default::default()
        };
        Arc::make_mut(&mut snapshot.tags).title = "First / Second".into();

        let projected = state(&snapshot, 1, 0, "".into());
        assert_eq!(projected.title, "First ∕ Second");
        assert_eq!(projected.queue[0].title, "Artist – First ∕ Second");
        assert_eq!(projected.index, Some(0));
    }

    /// A rescan changing labels cannot reset partial pages or redirect a selection.
    #[test]
    fn labels_wait_for_transfer_but_replacements_are_immediate() {
        let mut catalog = Catalog::default();
        let now = Instant::now();
        let mut s = Snapshot {
            queue_revision: 1,
            tracks: vec![TrackLabel {
                network: false,
                lossless: false,
                id: 42,
                title: "Name".into(),
                search_text: "private".into(),
                duration_seconds: Some(42),
            }]
            .into(),
            ..Default::default()
        };
        assert_eq!(catalog.observe(&s, 0, now), 1);
        let first = catalog.structure;
        s.queue_revision = 2;
        assert_eq!(catalog.observe(&s, 0, now), 1);
        let later = now + Duration::from_secs(3);
        assert_eq!(catalog.observe(&s, 0, later), 1);
        assert_eq!(catalog.observe(&s, 1, later), 2);
        assert_eq!(catalog.structure, first);
        s.queue_revision = 3;
        s.saved.paths = vec![PathBuf::from("new")].into();
        assert_eq!(catalog.observe(&s, 0, later), 3);
        assert_ne!(catalog.structure, first);
        let projected = state(&s, 1, 0, "".into());
        assert_eq!(projected.queue[0].title, "Name");
        assert!(state(&s, 1, 1, "".into()).queue.is_empty());
    }

    /// A remote snapshot must replace the regular player, including after a lost connection.
    #[test]
    fn the_main_window_projects_only_the_selected_player() {
        use slint::Model;
        i_slint_backend_testing::init_no_event_loop();
        let window = crate::PlayerWindow::new().unwrap();
        let mut phone = State {
            title: "Morning Light".into(),
            artist: "Test artist".into(),
            bpm: Some(100.0),
            index: Some(7),
            total: 8,
            duration: 185,
            position: 23,
            playing: true,
            volume: 33,
            shuffle: true,
            mix: true,
            enabled: true,
            format: Some(Format {
                codec: "FLAC".into(),
                lossless: true,
                rate: Some(44100),
                depth: Some(24),
                channels: Some(2),
                kbps: None,
            }),
            ..Default::default()
        };
        phone.bands[3] = 3.0;
        render(&window, &phone);
        assert_eq!(window.get_track_title(), "Test artist · Morning Light");
        assert!(window.get_lossless() && window.get_playing() && window.get_shuffle());
        assert_eq!(window.get_current(), 7);
        assert_eq!(window.get_position(), 23.);
        assert_eq!(window.get_eq_bands().row_data(3).unwrap().gain, 3.);
        assert!(window.get_technical_info().contains("100 BPM"));
        render(&window, &State::default());
        assert!(!window.get_lossless() && !window.get_can_play() && !window.get_can_seek());
        assert!(window.get_technical_info().is_empty());
        assert_eq!(window.get_current(), -1);
    }
}
