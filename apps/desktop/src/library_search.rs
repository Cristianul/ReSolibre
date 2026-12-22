//! Bounded Library filtering; presentation only, never edits the session queue.

pub(crate) mod rows;

use crate::{PlaylistWindow, TrackRow};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

/// Connects the same filter and stable-ID lookup to every Library host.
pub fn connect(window: &PlaylistWindow) {
    connect_selection(window);
    window.on_analysis_state(|states, id| {
        if let Some(marks) = states.as_any().downcast_ref::<rows::Marks>()
            && let Ok(id) = id.parse()
        {
            return marks.status(id);
        }
        states
            .iter()
            .find(|row| row.id == id)
            .map(|row| row.status)
            .unwrap_or(0)
    });
    window.on_limit_query(limit_query);
    window.on_filter_tracks(filter_tracks);
    window.on_find_track(|tracks, id| {
        if let Some(rows) = tracks.as_any().downcast_ref::<rows::Tracks>()
            && let Ok(id) = id.parse()
        {
            return rows.find(id).map_or(-1, |index| index as i32);
        }
        tracks
            .iter()
            .position(|track| track.id == id)
            .map(|index| index as i32)
            .unwrap_or(-1)
    });
}

/// Bounds typed or pasted text without splitting a Unicode character.
fn limit_query(query: slint::SharedString) -> slint::SharedString {
    query.chars().take(256).collect::<String>().into()
}

/// Matches every whitespace-separated term as a literal, case-insensitive substring across allowed fields.
fn filter_tracks(tracks: ModelRc<TrackRow>, query: slint::SharedString) -> ModelRc<TrackRow> {
    let query = limit_query(query).to_lowercase();
    let terms: Vec<_> = query.split_whitespace().collect();
    if terms.is_empty() {
        return tracks;
    }
    if let Some(rows) = tracks.as_any().downcast_ref::<rows::Tracks>() {
        return rows.filter(&terms);
    }
    let rows: Vec<_> = tracks
        .iter()
        .filter(|track| {
            let title = track.title.to_lowercase();
            terms
                .iter()
                .all(|term| track.search_text.contains(term) || title.contains(term))
        })
        .collect();
    ModelRc::new(VecModel::from(rows))
}

#[cfg(test)]
mod tests;

/// Keep the shift anchor independent of the focused row and resolve ranges in filtered order.
fn connect_selection(window: &PlaylistWindow) {
    window.on_contains_id(|ids, id| {
        let mut low = 0;
        let mut high = ids.row_count();
        while low < high {
            let middle = (low + high) / 2;
            let Some(value) = ids.row_data(middle) else {
                return false;
            };
            match value.as_str().cmp(id.as_str()) {
                std::cmp::Ordering::Equal => return true,
                std::cmp::Ordering::Less => low = middle + 1,
                std::cmp::Ordering::Greater => high = middle,
            }
        }
        false
    });
    let weak = window.as_weak();
    let anchor = std::cell::RefCell::new(SharedString::default());
    window.on_choose_row(move |id, ctrl, shift| {
        let Some(window) = weak.upgrade() else { return };
        let rows = window.get_visible_tracks();
        let end = window.invoke_find_track(rows.clone(), id.clone());
        if end < 0 {
            return;
        }
        let mut selected = std::collections::BTreeSet::new();
        if ctrl {
            selected.extend(
                window
                    .get_selected_ids()
                    .iter()
                    .map(|value| value.to_string()),
            );
        }
        let start = window.invoke_find_track(rows.clone(), anchor.borrow().clone());
        if shift && start >= 0 {
            for index in start.min(end)..=start.max(end) {
                if let Some(row) = rows.row_data(index as usize) {
                    selected.insert(row.id.to_string());
                }
            }
        } else {
            anchor.replace(id.clone());
            if !ctrl || !selected.remove(id.as_str()) {
                selected.insert(id.to_string());
            }
        }
        let ids = selected.into_iter().map(SharedString::from).collect();
        set_selection(&window, ids, id);
    });
    let weak = window.as_weak();
    window.on_prune_selection(move || {
        let Some(window) = weak.upgrade() else { return };
        let rows = window.get_visible_tracks();
        let ids = window.get_selected_ids();
        if ids.row_count() == 0 {
            return;
        }
        let visible: Vec<_> = if ids.row_count() <= 4 {
            ids.iter()
                .filter(|id| window.invoke_find_track(rows.clone(), id.clone()) >= 0)
                .collect()
        } else {
            // Search and metadata updates can replace the visible model. Intersect once,
            // without materializing titles or scanning all rows for every selected ID.
            let live = if let Some(model) = rows.as_any().downcast_ref::<rows::Tracks>() {
                model.visible_ids()
            } else {
                rows.iter()
                    .filter_map(|row| row.id.parse::<u64>().ok())
                    .collect()
            };
            ids.iter()
                .filter(|id| id.parse::<u64>().is_ok_and(|value| live.contains(&value)))
                .collect()
        };
        if visible.len() != ids.row_count() {
            set_selection(&window, visible, window.get_selected_id());
        }
    });
}

/// Publish sorted occurrence IDs and keep keyboard focus inside the selection.
fn set_selection(window: &PlaylistWindow, ids: Vec<SharedString>, focus: SharedString) {
    let focus = if ids.contains(&focus) {
        focus
    } else {
        ids.first().cloned().unwrap_or_default()
    };
    window.set_selected_id(focus);
    window.set_selected_ids(ModelRc::new(VecModel::from(ids)));
}
