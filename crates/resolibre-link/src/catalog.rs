//! Bounded now-playing facts and read-only queue projection.
use super::State;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};

pub const PAGE: usize = 48;
pub const SIDE: usize = 512;
pub const RGB: usize = SIDE * SIDE * 3;

#[derive(Default, Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Row {
    pub title: String,
    pub duration: u32,
}

#[derive(Default, Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Format {
    pub codec: String,
    pub lossless: bool,
    pub rate: Option<u32>,
    pub depth: Option<u8>,
    pub channels: Option<u32>,
    pub kbps: Option<u32>,
}

/// Convert only exact-size raw RGB. No remote image decoder or filesystem is involved.
pub fn pixels(data: &str) -> Option<Vec<u8>> {
    if data.len() != RGB / 3 * 4 {
        return None;
    }
    STANDARD.decode(data).ok().filter(|p| p.len() == RGB)
}

/// Encode one full player cover for the encrypted session.
pub fn artwork(data: &[u8]) -> Option<String> {
    (data.len() == RGB).then(|| STANDARD.encode(data))
}

/// Avoid control sequences, private paths and unbounded encoded frame sizes.
pub fn label(value: &str) -> String {
    if value.contains('/') {
        for part in value.split(" / ") {
            if part.trim().is_empty() || part.contains('/') {
                return "Audio".into();
            }
        }
    }
    if value.contains('\\') {
        return "Audio".into();
    }

    // Older peers reject ASCII slashes even in medleys. Send a display-only division slash.
    value
        .chars()
        .filter(|c| !c.is_control())
        .take(80)
        .map(|c| if c == '/' { '∕' } else { c })
        .collect()
}

impl State {
    /// Reject untrusted row offsets, spoofed oversized data and invalid stream dimensions.
    pub(super) fn valid_media(&self) -> bool {
        self.queue.len() <= PAGE
            && self
                .queue
                .iter()
                .all(|row| row.title == label(&row.title) && row.duration <= i32::MAX as u32)
            && self.title == label(&self.title)
            && self.artist == label(&self.artist)
            && self.index.is_none_or(|i| i < self.total)
            && self.repeat <= 2
            && self.fade <= 3
            && self
                .bpm
                .is_none_or(|v| v.is_finite() && (1.0..=999.0).contains(&v))
            && self.format.as_ref().is_none_or(|f| {
                f.codec.len() <= 24
                    && f.codec == label(&f.codec)
                    && f.rate.is_none_or(|n| (1..=768000).contains(&n))
                    && f.depth.is_none_or(|n| (1..=64).contains(&n))
                    && f.channels.is_none_or(|n| (1..=32).contains(&n))
                    && f.kbps.is_none_or(|n| n <= 10000)
            })
            && self
                .cover
                .as_ref()
                .is_none_or(|s| s.is_empty() || s.len() == RGB / 3 * 4)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A medley stays readable even on peers that reject literal path separators.
    #[test]
    fn medley_labels_survive_validation() {
        let title = label("First / Second / Third");
        assert_eq!(title, "First ∕ Second ∕ Third");
        assert_eq!(label(&title), title);
        assert_eq!(crate::service_label("First / Second"), "First ∕ Second");
        assert_eq!(
            label(&format!("{} / Second", "ă".repeat(78)))
                .chars()
                .count(),
            80
        );
    }

    /// A display separator must never mask another slash or an absolute path.
    #[test]
    fn path_labels_stay_private() {
        for value in [
            " / private",
            "Artist / /private/song",
            "Artist / smb://host/share",
            "Artist / folder/song",
            "Artist / ",
            r"Artist / C:\private",
            "First / Second /private",
        ] {
            assert_eq!(label(value), "Audio");
        }
    }
}
