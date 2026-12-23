//! Translate Android source formats into the same encoding facts as desktop.
use resolibre_core::track_info::{AudioCodec, StreamInfo, flac_stream_info};

/// Recognize source MIME identifiers only. Container names and arbitrary tags are ambiguous.
pub(super) fn describe(mime: &str, rate: i32, channels: i32, prefix: &[u8]) -> StreamInfo {
    let codec = match mime {
        "audio/flac" => AudioCodec::Flac,
        "audio/alac" => AudioCodec::Alac,
        "audio/raw" => AudioCodec::Pcm,
        "audio/mpeg" => AudioCodec::Mp3,
        "audio/mpeg-L2" => AudioCodec::Mp2,
        "audio/mp4a-latm" => AudioCodec::Aac,
        "audio/vorbis" => AudioCodec::Vorbis,
        "audio/opus" => AudioCodec::Opus,
        "audio/ac3" => AudioCodec::Ac3,
        "audio/eac3" => AudioCodec::Eac3,
        "audio/vnd.dts" => AudioCodec::Dts,
        "audio/true-hd" => AudioCodec::TrueHd,
        _ => AudioCodec::Unknown,
    };
    let mut info = StreamInfo {
        codec,
        sample_rate_hz: (1..=768000).contains(&rate).then_some(rate as u32),
        channels: (1..=32).contains(&channels).then_some(channels as u32),
        bits_per_sample: None,
    };
    if codec == AudioCodec::Flac
        && let Some(header) = flac_stream_info(prefix)
        && header.sample_rate_hz == info.sample_rate_hz
        && header.channels == info.channels
    {
        info.bits_per_sample = header.bits_per_sample;
    }
    info
}

#[cfg(test)]
mod tests {
    use super::*;
    use resolibre_core::track_info::CompressionKind;

    /// A valid native FLAC needs agreement with the observed stream before exposing depth.
    #[test]
    fn checks_source_dimensions() {
        let mut bytes = [0; 42];
        bytes[..12].copy_from_slice(b"fLaC\x80\0\0\x22\x10\0\x10\0");
        bytes[18..26].copy_from_slice(&((44100u64 << 44) | (1 << 41) | (23 << 36)).to_be_bytes());
        let info = describe("audio/flac", 44100, 2, &bytes);
        assert_eq!(info.bits_per_sample, Some(24));
        assert_eq!(info.codec.compression(), CompressionKind::Lossless);
        for (rate, channels) in [(48000, 2), (44100, 1)] {
            assert_eq!(
                describe("audio/flac", rate, channels, &bytes).bits_per_sample,
                None
            );
        }
        assert_eq!(
            describe("audio/flac", 44100, 2, &bytes[..20]).bits_per_sample,
            None
        );
        let mp3 = describe("audio/mpeg", 44100, 2, &bytes);
        assert_eq!(mp3.bits_per_sample, None);
        assert_eq!(mp3.codec.compression(), CompressionKind::Lossy);
    }

    /// Neither a generic container nor a spoofed codec string earns a lossless badge.
    #[test]
    fn rejects_ambiguous_information() {
        for name in ["audio/mp4", "audio/flac;extra", "track.flac", ""] {
            assert_eq!(describe(name, -1, 200, &[]), StreamInfo::default());
        }
    }
}
