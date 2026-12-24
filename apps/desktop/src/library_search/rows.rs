//! Immutable models share the latest audio snapshot. Only visible rows need UI strings.
use crate::{AnalysisRow, LibraryOrder, TrackRow, library_duration};
use resolibre_audio::session::{LibraryAnalysisStatus, TrackLabel};
use resolibre_audio::session::{LibraryOrder as PlaybackOrder, Snapshot};
use slint::{Model, ModelRc, ModelTracker};
use std::collections::BTreeMap;
use std::sync::Arc;

pub(crate) struct Tracks {
    labels: Arc<[TrackLabel]>,
    playback: Option<(PlaybackOrder, Arc<[usize]>)>,
    matches: Option<Arc<[usize]>>,
    sorted: bool,
}

impl From<LibraryOrder> for PlaybackOrder {
    /// Translate the Slint choice once for the session command and any immediate preview.
    fn from(order: LibraryOrder) -> Self {
        match order {
            LibraryOrder::Queue => Self::Queue,
            LibraryOrder::ArtistAscending => Self::ArtistAscending,
            LibraryOrder::ArtistDescending => Self::ArtistDescending,
            LibraryOrder::TitleAscending => Self::TitleAscending,
            LibraryOrder::TitleDescending => Self::TitleDescending,
        }
    }
}

impl Tracks {
    /// Preserve source indices for the main window and share playback ranks with Library.
    pub fn from_snapshot(snapshot: &Snapshot) -> ModelRc<TrackRow> {
        ModelRc::new(Self {
            labels: snapshot.tracks.clone(),
            playback: snapshot
                .playback_order
                .clone()
                .map(|indices| (snapshot.library_order, indices)),
            matches: None,
            sorted: false,
        })
    }

    /// Construct a standalone model for UI tests without a live worker.
    #[cfg(test)]
    pub fn all(labels: &Arc<[TrackLabel]>) -> ModelRc<TrackRow> {
        Self::from_snapshot(&Snapshot {
            tracks: labels.clone(),
            ..Snapshot::default()
        })
    }

    /// Use the same order during the short interval between a click and its worker reply.
    fn ordered_indices(&self, order: PlaybackOrder) -> Option<Arc<[usize]>> {
        if let Some((active, indices)) = &self.playback
            && *active == order
        {
            return Some(indices.clone());
        }
        order.indices(&self.labels)
    }

    /// Filter the full playback sequence without modifying navigation or the saved queue.
    pub(super) fn filter(
        &self,
        terms: &[String],
        order: LibraryOrder,
        filters: Option<&super::filters::Filters>,
        marks: Option<&Marks>,
    ) -> ModelRc<TrackRow> {
        let indices = self.ordered_indices(order.into());
        let matches = if terms.is_empty() && filters.is_none() {
            indices
        } else {
            let mut matches = Vec::new();
            for position in 0..self.labels.len() {
                let index = indices.as_ref().map_or(position, |rows| rows[position]);
                let label = &self.labels[index];
                if filters.is_some_and(|filter| !filter.matches(label, marks)) {
                    continue;
                }
                if terms.is_empty() || super::matches_track(&label.title, &label.search_text, terms)
                {
                    matches.push(index);
                }
            }
            Some(matches.into())
        };
        ModelRc::new(Self {
            labels: self.labels.clone(),
            playback: self.playback.clone(),
            matches,
            sorted: order != LibraryOrder::Queue,
        })
    }

    /// Intersect a large selection with filtered labels without allocating presentation strings.
    pub fn visible_ids(&self) -> std::collections::HashSet<u64> {
        match &self.matches {
            Some(indices) => indices.iter().map(|&index| self.labels[index].id).collect(),
            None => self.labels.iter().map(|label| label.id).collect(),
        }
    }

    /// Locate the selected occurrence without constructing every preceding UI row.
    pub fn find(&self, id: u64) -> Option<usize> {
        match &self.matches {
            Some(indices) => indices
                .iter()
                .position(|&index| self.labels[index].id == id),
            None => self.labels.iter().position(|label| label.id == id),
        }
    }
}

impl Model for Tracks {
    type Data = TrackRow;

    /// Report the number of visible matches.
    fn row_count(&self) -> usize {
        self.matches
            .as_deref()
            .map_or(self.labels.len(), <[usize]>::len)
    }

    /// Sorted views use sequential positions. Playback and gestures always use the source ID.
    fn row_data(&self, row: usize) -> Option<TrackRow> {
        let index = match &self.matches {
            Some(indices) => *indices.get(row)?,
            None => row,
        };
        let track = self.labels.get(index)?;
        let position = if self.sorted { row } else { index };
        Some(TrackRow {
            id: track.id.to_string().into(),
            title: track.title.as_str().into(),
            search_text: track.search_text.as_str().into(),
            duration: library_duration::track(track.duration_seconds).into(),
            number: (position + 1).to_string().into(),
        })
    }

    /// A revision replaces the complete immutable model.
    fn model_tracker(&self) -> &dyn ModelTracker {
        &()
    }

    /// Allow the shared search callbacks to use indices directly.
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

pub(crate) struct Marks(Vec<(u64, LibraryAnalysisStatus, Option<f64>)>);

impl Marks {
    /// Preserve the source map's numeric ordering for fast per-row badge lookup.
    pub fn project(
        states: &BTreeMap<u64, LibraryAnalysisStatus>,
        tempos: &BTreeMap<u64, f64>,
    ) -> ModelRc<AnalysisRow> {
        let mut rows = Vec::with_capacity(states.len());
        for (&id, state) in states {
            rows.push((id, *state, tempos.get(&id).copied()));
        }
        ModelRc::new(Self(rows))
    }

    /// Map the session status to the shared badge codes at the presentation boundary.
    fn code(status: LibraryAnalysisStatus) -> i32 {
        match status {
            LibraryAnalysisStatus::Queued => 1,
            LibraryAnalysisStatus::Running => 2,
            LibraryAnalysisStatus::Complete => 3,
            LibraryAnalysisStatus::Failed => 4,
        }
    }

    /// A missing occurrence has no badge.
    pub fn status(&self, id: u64) -> i32 {
        self.measurement(id)
            .map_or(0, |(status, _)| Self::code(status))
    }

    /// Resolve a filter measurement without allocating strings for offscreen tracks.
    pub(super) fn measurement(&self, id: u64) -> Option<(LibraryAnalysisStatus, Option<f64>)> {
        let index = self.0.binary_search_by_key(&id, |row| row.0).ok()?;
        let (_, status, bpm) = self.0[index];
        Some((status, bpm))
    }
}

impl Model for Marks {
    type Data = AnalysisRow;

    /// Count all occurrences with a badge.
    fn row_count(&self) -> usize {
        self.0.len()
    }

    /// Only materialize a string identifier on request.
    fn row_data(&self, row: usize) -> Option<AnalysisRow> {
        let &(id, status, _) = self.0.get(row)?;
        Some(AnalysisRow {
            id: id.to_string().into(),
            status: Self::code(status),
        })
    }

    /// Badge updates replace this immutable observation.
    fn model_tracker(&self) -> &dyn ModelTracker {
        &()
    }

    /// Expose the sorted lookup to the Slint callback.
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}
