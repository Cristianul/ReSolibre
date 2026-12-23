//! Read a single app-authorized local file on the analysis worker. No URI resolution here.
use resolibre_core::{
    analysis::rhythm::RhythmAnalyzer,
    playback_edges::{EdgeAnalysis, PlaybackEdges, SILENCE_AMPLITUDE},
};
use std::{
    fs::File,
    time::{Duration, Instant},
};
use symphonia::core::{
    common::Limit,
    formats::{TrackType, probe::Hint},
    io::MediaSourceStream,
    meta::MetadataOptions,
};

/// Avoid displaying a tempo from periodic sampling artifacts in a steady test tone.
#[derive(Default)]
struct Dynamics {
    frames: u32,
    power: f64,
    low: Option<f64>,
    high: f64,
}
impl Dynamics {
    /// Compare complete 100 ms energy windows across decoder packet boundaries.
    fn observe(&mut self, frame: &[f32], rate: u32) {
        self.power += frame
            .iter()
            .map(|sample| f64::from(*sample).powi(2))
            .sum::<f64>();
        self.frames += 1;
        if self.frames >= rate / 10 {
            self.low = Some(self.low.unwrap_or(self.power).min(self.power));
            self.high = self.high.max(self.power);
            self.frames = 0;
            self.power = 0.0;
        }
    }

    /// Suppress nearly constant power, including silence, without inventing beat evidence.
    fn varies(&self) -> bool {
        self.low.is_some_and(|low| low < self.high * 0.99)
    }
}

/// Measure the untouched stream before DSP. Decline partial or inconsistent evidence.
pub(super) fn measure(
    file: File,
    cancelled: impl Fn() -> bool,
) -> Option<(u64, u64, u64, Option<f64>)> {
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > 128 * 1024 * 1024 {
        return None;
    }
    let start = Instant::now();
    let source = MediaSourceStream::new(Box::new(file), Default::default());
    let limits = MetadataOptions::default()
        .limit_tag_bytes(Limit::Maximum(16384))
        .limit_visual_bytes(Limit::Maximum(0));
    let mut format = symphonia::default::get_probe()
        .probe(&Hint::new(), source, Default::default(), limits)
        .ok()?;
    let track = format.default_track(TrackType::Audio)?;
    let id = track.id;
    let params = track.codec_params.as_ref()?.audio()?;
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(params, &Default::default())
        .ok()?;
    let mut samples = Vec::new();
    let mut count = 0u64;
    let mut dimensions = None;
    let mut rhythm = None;
    let mut first = None;
    let mut last = None;
    let mut dynamics = Dynamics::default();
    while let Some(packet) = format.next_packet().ok()? {
        if cancelled() || start.elapsed() > Duration::from_secs(30) {
            return None;
        }
        if packet.track_id != id {
            continue;
        }
        let buffer = decoder.decode(&packet).ok()?;
        let rate = buffer.spec().rate();
        let channels = buffer.spec().channels().count();
        if rate > 192000 || !(1..=8).contains(&channels) || buffer.samples_interleaved() > 524288 {
            return None;
        }
        if dimensions.is_none() {
            dimensions = Some((rate, channels));
            rhythm = Some(RhythmAnalyzer::new(rate, channels).ok()?);
        }
        if dimensions != Some((rate, channels)) {
            return None;
        }
        samples.resize(buffer.samples_interleaved(), 0f32);
        buffer.copy_to_slice_interleaved(&mut samples);
        for chunk in samples.chunks(16384 * channels) {
            rhythm.as_mut()?.push(chunk).ok()?;
        }
        for frame in samples.chunks_exact(channels) {
            dynamics.observe(frame, rate);
            if frame.iter().any(|v| v.abs() > SILENCE_AMPLITUDE) {
                first.get_or_insert(count);
                last = Some(count + 1);
            }
            count += 1;
        }
        if count > 900 * u64::from(rate) {
            return None;
        }
    }
    let rate = f64::from(dimensions?.0);
    let seconds = |n: u64| n as f64 / rate;
    let analysis = EdgeAnalysis::new(seconds(count), first.map(seconds), last.map(seconds))?;
    let trimmed = analysis.region(PlaybackEdges {
        trim: true,
        ..Default::default()
    });
    let ms = |s: f64| (s * 1000.0).round() as u64;
    Some((
        ms(trimmed.start),
        ms(trimmed.end),
        ms(analysis.duration),
        if dynamics.varies() {
            rhythm?.finish().bpm
        } else {
            None
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Seek, Write};
    /// Synthesize a mono 8 kHz file with a quiet second at either edge and an interior pause.
    fn fixture() -> File {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(b"RIFF").unwrap();
        file.write_all(&80036u32.to_le_bytes()).unwrap();
        file.write_all(b"WAVEfmt \x10\0\0\0\x01\0\x01\0").unwrap();
        file.write_all(&8000u32.to_le_bytes()).unwrap();
        file.write_all(&16000u32.to_le_bytes()).unwrap();
        file.write_all(b"\x02\0\x10\0data").unwrap();
        file.write_all(&80000u32.to_le_bytes()).unwrap();
        let pcm: Vec<u8> = (0..40000)
            .flat_map(|i| {
                let value: i16 = if (8000..16000).contains(&i) || (24000..32000).contains(&i) {
                    1000
                } else {
                    0
                };
                value.to_le_bytes()
            })
            .collect();
        file.write_all(&pcm).unwrap();
        file.rewind().unwrap();
        file
    }

    /// A periodic waveform with constant power is not evidence of musical attacks.
    #[test]
    fn steady_sine_has_no_display_tempo() {
        let mut dynamics = Dynamics::default();
        for n in 0..44100 {
            let wave = (std::f64::consts::TAU * 440.0 * n as f64 / 44100.0).sin() as f32;
            dynamics.observe(&[wave], 44100);
        }
        assert!(!dynamics.varies());
        for _ in 0..4410 {
            dynamics.observe(&[0.0], 44100);
        }
        assert!(dynamics.varies());
    }

    /// Full edge coverage is required. Cancellation and malformed audio produce no measurements.
    #[test]
    fn preserve_internal_silence_and_ignore_failed_jobs() {
        let file = fixture();
        let (start, end, duration, _) = measure(file, || false).unwrap();
        assert_eq!((start, end, duration), (950, 4050, 5000));
        assert!(measure(fixture(), || true).is_none());
        assert!(measure(tempfile::tempfile().unwrap(), || false).is_none());
    }
}
