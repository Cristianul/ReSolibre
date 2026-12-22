//! Immutable models share the latest audio snapshot. Only visible rows need UI strings.
use crate::{AnalysisRow, TrackRow, library_duration};
use resolibre_audio::session::{LibraryAnalysisStatus, TrackLabel};
use slint::{Model, ModelRc, ModelTracker};
use std::collections::BTreeMap;
use std::sync::Arc;

pub(crate) struct Tracks {
    labels: Arc<[TrackLabel]>,
    matches: Option<Vec<usize>>,
}

impl Tracks {
    /// Share all labels without duplicating text on every metadata update.
    pub fn all(labels: &Arc<[TrackLabel]>) -> ModelRc<TrackRow> {
        ModelRc::new(Self {
            labels: labels.clone(),
            matches: None,
        })
    }

    /// Keep original numbering and IDs while storing only matching indices.
    pub fn filter(&self, terms: &[&str]) -> ModelRc<TrackRow> {
        let mut matches = Vec::new();
        for (index, label) in self.labels.iter().enumerate() {
            if terms.iter().all(|term| {
                label.search_text.contains(term) || label.title.to_lowercase().contains(term)
            }) {
                matches.push(index);
            }
        }
        ModelRc::new(Self {
            labels: self.labels.clone(),
            matches: Some(matches),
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
        self.matches.as_ref().map_or(self.labels.len(), Vec::len)
    }

    /// Format one requested row using the original queue position.
    fn row_data(&self, row: usize) -> Option<TrackRow> {
        let index = match &self.matches {
            Some(indices) => *indices.get(row)?,
            None => row,
        };
        let track = self.labels.get(index)?;
        Some(TrackRow {
            id: track.id.to_string().into(),
            title: track.title.as_str().into(),
            search_text: track.search_text.as_str().into(),
            duration: library_duration::track(track.duration_seconds).into(),
            number: (index + 1).to_string().into(),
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

pub(crate) struct Marks(Vec<(u64, i32)>);

impl Marks {
    /// Preserve the source map's numeric ordering for fast per-row badge lookup.
    pub fn project(states: &BTreeMap<u64, LibraryAnalysisStatus>) -> ModelRc<AnalysisRow> {
        use LibraryAnalysisStatus as Status;
        let mut rows = Vec::with_capacity(states.len());
        for (&id, state) in states {
            let code = match state {
                Status::Queued => 1,
                Status::Running => 2,
                Status::Complete => 3,
                Status::Failed => 4,
            };
            rows.push((id, code));
        }
        ModelRc::new(Self(rows))
    }

    /// A missing occurrence has no badge.
    pub fn status(&self, id: u64) -> i32 {
        match self.0.binary_search_by_key(&id, |(key, _)| *key) {
            Ok(index) => self.0[index].1,
            Err(_) => 0,
        }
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
        let &(id, status) = self.0.get(row)?;
        Some(AnalysisRow {
            id: id.to_string().into(),
            status,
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
