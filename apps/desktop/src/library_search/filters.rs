//! Parse optional ranges once per Library projection, independently of audio and storage.
use super::rows::Marks;
use crate::{FilterSource, LibraryFilter};
use resolibre_audio::session::{LibraryAnalysisStatus, TrackLabel};

/// Parsed limits use minutes and measured beats per minute. Blank fields are unbounded.
pub(super) struct Filters {
    longer: Option<f64>,
    shorter: Option<f64>,
    minimum: Option<f64>,
    maximum: Option<f64>,
    source: FilterSource,
    analyzed: bool,
    lossless: bool,
}

/// Accept a decimal point or comma. Reject pasted exponents, NaN and unbounded input.
fn number(text: &str, error: &'static str) -> Result<Option<f64>, &'static str> {
    if text.is_empty() {
        return Ok(None);
    }
    if text.len() > 8
        || !text
            .bytes()
            .all(|c| c.is_ascii_digit() || matches!(c, b'.' | b','))
    {
        return Err(error);
    }
    let value = text.replace(',', ".").parse::<f64>().map_err(|_| error)?;
    Ok(Some(value))
}

impl Filters {
    /// Validate both ranges before publishing any change to the list.
    pub fn parse(input: &LibraryFilter) -> Result<Self, &'static str> {
        let over = number(&input.minutes_over, "Check minutes")?;
        let under = number(&input.minutes_under, "Check minutes")?;
        if under.is_some_and(|upper| upper <= over.unwrap_or(0.0)) {
            return Err("Check minutes");
        }
        let minimum = number(&input.min_bpm, "Check BPM")?;
        let maximum = number(&input.max_bpm, "Check BPM")?;
        if maximum.is_some_and(|upper| upper == 0.0 || upper < minimum.unwrap_or(0.0)) {
            return Err("Check BPM");
        }
        Ok(Self {
            longer: over,
            shorter: under,
            minimum,
            maximum,
            source: input.source,
            analyzed: input.analyzed,
            lossless: input.lossless,
        })
    }

    /// Missing measurements cannot satisfy an explicit limit. Source tests need no paths.
    pub fn matches(&self, label: &TrackLabel, marks: Option<&Marks>) -> bool {
        if (self.source == FilterSource::Network && !label.network)
            || (self.source == FilterSource::Local && label.network)
            || (self.lossless && !label.lossless)
        {
            return false;
        }
        if self.longer.is_some() || self.shorter.is_some() {
            let Some(seconds) = label.duration_seconds.map(f64::from) else {
                return false;
            };
            let minutes = seconds / 60.0;
            if self.longer.is_some_and(|min| minutes <= min)
                || self.shorter.is_some_and(|max| minutes >= max)
            {
                return false;
            }
        }
        let tempo_required = self.minimum.is_some() || self.maximum.is_some();
        if !self.analyzed && !tempo_required {
            return true;
        }
        let Some((status, tempo)) = marks.and_then(|rows| rows.measurement(label.id)) else {
            return false;
        };
        if status != LibraryAnalysisStatus::Complete {
            return false;
        }
        if !tempo_required {
            return true;
        }
        let Some(bpm) = tempo else {
            return false;
        };
        self.minimum.is_none_or(|min| bpm >= min) && self.maximum.is_none_or(|max| bpm <= max)
    }
}
