//! A paired controller sees only the open page and addresses rows by page-local index.
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServicePage {
    pub page: u64,
    pub heading: String,
    pub libraries: Vec<String>,
    pub library: usize,
    pub section: i32,
    pub offset: usize,
    pub total: usize,
    pub busy: bool,
    pub failed: bool,
    pub back: bool,
    pub rows: Vec<ServiceRow>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceRow {
    pub title: String,
    pub detail: String,
    pub seconds: u32,
    pub playable: bool,
    pub collection: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum Browse {
    Section(u8),
    Library(usize),
    Search(String),
    Activate(usize),
    Move(i8),
    Back,
    Reload,
    Add,
}

/// Leave space for the regular queue and artwork chunk even with four-byte characters.
pub fn service_label(value: &str) -> String {
    super::label(value).chars().take(32).collect()
}

impl ServicePage {
    /// Bound both serialized display metadata and mobile navigation arithmetic.
    pub(super) fn valid(&self) -> bool {
        (1..=9_007_199_254_740_991).contains(&self.page)
            && self.libraries.len() <= 12
            && self.library < self.libraries.len()
            && self.libraries.iter().all(|s| service_label(s) == *s)
            && service_label(&self.heading) == self.heading
            && (-1..=5).contains(&self.section)
            && self.total <= 10_000_000
            && self.offset <= 10_000_000
            && self.rows.len() <= 12
            && self.rows.iter().all(|r| {
                service_label(&r.title) == r.title
                    && service_label(&r.detail) == r.detail
                    && !(r.collection && r.playable)
            })
    }

    /// Check at send and delivery so a late tap cannot select a different track.
    pub fn accepts(&self, page: u64, intent: &Browse) -> bool {
        if self.page != page || self.busy {
            return false;
        }
        match intent {
            Browse::Section(index) => *index < 6,
            Browse::Library(index) => *index < self.libraries.len(),
            Browse::Search(term) => {
                !term.trim().is_empty() && term.len() <= 512 && !term.chars().any(char::is_control)
            }
            Browse::Activate(index) => self
                .rows
                .get(*index)
                .is_some_and(|r| r.playable || r.collection),
            Browse::Move(-1) => self.offset > 0,
            Browse::Move(1) => !self.rows.is_empty() && self.offset + self.rows.len() < self.total,
            Browse::Move(_) => false,
            Browse::Back => self.back,
            Browse::Reload => true,
            Browse::Add => self.total > 0 && !self.rows.is_empty(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// No URLs, stale selections, arbitrary offsets or control text on the device link.
    #[test]
    fn restrict_remote_navigation() {
        let mut view = ServicePage {
            page: 5,
            heading: "Albums".into(),
            libraries: vec!["Music".into()],
            library: 0,
            section: 1,
            offset: 0,
            total: 1,
            busy: false,
            failed: false,
            back: false,
            rows: vec![ServiceRow {
                title: "Test".into(),
                detail: String::new(),
                seconds: 0,
                playable: false,
                collection: true,
            }],
        };
        assert!(view.valid() && view.accepts(5, &Browse::Activate(0)));
        assert!(!view.accepts(4, &Browse::Activate(0)));
        assert!(!view.accepts(5, &Browse::Activate(1)));
        assert!(!view.accepts(5, &Browse::Search("a\nb".into())));
        assert!(!view.accepts(5, &Browse::Move(1)));
        assert!(view.accepts(5, &Browse::Add));
        assert!(!view.accepts(4, &Browse::Add));
        view.busy = true;
        assert!(!view.accepts(5, &Browse::Add));
        assert!(!view.accepts(5, &Browse::Activate(0)));
        view.heading = "http://host".into();
        assert!(!view.valid());
    }
}
