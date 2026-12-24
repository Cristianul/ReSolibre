//! A shared Library traversal for navigation, analysis, MIX and the desktop list.
use super::{Snapshot, TrackLabel};
use crate::metadata::library_sort_fields;
use std::cmp::Reverse;
use std::sync::Arc;

/// Search is a view filter and never participates in playback order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LibraryOrder {
    #[default]
    Queue,
    ArtistAscending,
    ArtistDescending,
    TitleAscending,
    TitleDescending,
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Key<'a> {
    Queue,
    Artist(bool, &'a str, &'a str),
    ArtistDescending(bool, Reverse<&'a str>, &'a str),
    Title(&'a str),
    TitleDescending(Reverse<&'a str>),
}

impl LibraryOrder {
    /// Resolve ties by manual position, including when a late tag makes two labels equal.
    fn key(self, labels: &[TrackLabel], index: usize) -> (Key<'_>, usize) {
        let label = &labels[index];
        let (artist, title) = library_sort_fields(&label.title, &label.search_text);
        let key = match self {
            Self::Queue => Key::Queue,
            Self::ArtistAscending => Key::Artist(artist.is_empty(), artist, title),
            Self::ArtistDescending => {
                Key::ArtistDescending(artist.is_empty(), Reverse(artist), title)
            }
            Self::TitleAscending => Key::Title(title),
            Self::TitleDescending => Key::TitleDescending(Reverse(title)),
        };
        (key, index)
    }

    /// Build the complete order once per edit. Manual order needs no extra storage.
    pub fn indices(self, labels: &[TrackLabel]) -> Option<Arc<[usize]>> {
        if self == Self::Queue {
            return None;
        }
        let mut indices: Vec<_> = (0..labels.len()).collect();
        indices.sort_by_cached_key(|&index| self.key(labels, index));
        Some(indices.into())
    }
}

impl Snapshot {
    /// Named playlists retain their own sequence while the Library preference stays saved.
    pub(super) fn rebuild_playback_order(&mut self) {
        self.playback_order = if self.library.is_some() {
            None
        } else {
            self.library_order.indices(&self.tracks)
        };
    }

    /// Reinsert one changed label in its sorted run. Keep the shared indices if it stays put.
    pub(super) fn reposition_track(&mut self, index: usize) {
        let Some(indices) = &mut self.playback_order else {
            return;
        };
        let Some(old) = indices.iter().position(|&i| i == index) else {
            return;
        };
        let key = |i| self.library_order.key(&self.tracks, i);
        let updated = key(index);
        if old > 0 && key(indices[old - 1]) > updated {
            let start = indices[..old].partition_point(|&i| key(i) < updated);
            Arc::make_mut(indices)[start..=old].rotate_right(1);
        } else if old + 1 < indices.len() && key(indices[old + 1]) < updated {
            let offset = indices[old + 1..].partition_point(|&i| key(i) < updated);
            Arc::make_mut(indices)[old..=old + offset].rotate_left(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tag arriving later must give exactly the same order as a fresh sort.
    #[test]
    fn incremental_order_handles_both_directions_and_ties() {
        let mut snapshot = Snapshot {
            library_order: LibraryOrder::TitleAscending,
            tracks: (0..4)
                .map(|id| TrackLabel {
                    network: false,
                    lossless: false,
                    id,
                    title: String::new(),
                    search_text: format!("song{id}"),
                    duration_seconds: None,
                })
                .collect::<Vec<_>>()
                .into(),
            ..Snapshot::default()
        };
        snapshot.rebuild_playback_order();
        for (index, label) in [(0, "z"), (3, "a"), (2, "a"), (1, "z"), (3, "z")] {
            Arc::make_mut(&mut snapshot.tracks)[index].search_text = label.into();
            snapshot.reposition_track(index);
            assert_eq!(
                snapshot.playback_order,
                snapshot.library_order.indices(&snapshot.tracks)
            );
        }
    }
}
