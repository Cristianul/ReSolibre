//! Small file-fact hints for Library badges; playback still verifies the complete audio hash.

use crate::{AnalysisCache, CacheError, audio_identity::AudioIdentity};
use rusqlite::{OptionalExtension, params};

/// Only the tempo is needed alongside a validated complete Library badge.
#[derive(Clone, Copy, Debug, Default)]
pub struct TrackBadge {
    pub bpm: Option<f64>,
}

impl AnalysisCache {
    /// Avoids reading audio during startup when this profile has no full reports to restore.
    pub fn has_tracks(&self) -> Result<bool, CacheError> {
        self.connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM analyses WHERE kind=2)",
                [],
                |row| row.get(0),
            )
            .map_err(|_| CacheError)
    }

    /// Resolves unchanged file facts after the caller has independently confirmed source access.
    pub fn track_source(&self, identity: &[u8]) -> Result<Option<AudioIdentity>, CacheError> {
        if !matches!(identity.len(), 32 | 56) {
            return Err(CacheError);
        }
        let digest: Option<Vec<u8>> = self
            .connection
            .query_row(
                "SELECT hash FROM media_v2 WHERE identity=?1 AND length(hash)=32",
                [identity],
                |row| row.get(0),
            )
            .optional()
            .map_err(|_| CacheError)?;
        let Some(digest) = digest else {
            return Ok(None);
        };
        Ok(Some(AudioIdentity {
            digest: digest.try_into().map_err(|_| CacheError)?,
            artist: String::new(),
            title: String::new(),
        }))
    }

    /// Remembers verified content identity, including misses, so unchanged files need no startup rehash.
    pub fn save_track_source(
        &mut self,
        identity: &[u8],
        audio: &AudioIdentity,
    ) -> Result<(), CacheError> {
        if !matches!(identity.len(), 32 | 56) {
            return Err(CacheError);
        }
        let transaction = self.connection.transaction().map_err(|_| CacheError)?;
        transaction
            .execute(
                "INSERT INTO media_v2(identity,hash,accessed) VALUES (?1,?2,unixepoch('subsec')*1000)
                 ON CONFLICT(identity) DO UPDATE SET hash=excluded.hash,accessed=excluded.accessed",
                params![identity, audio.digest.as_slice()],
            )
            .map_err(|_| CacheError)?;
        crate::metadata::trim(&transaction)?;
        transaction.commit().map_err(|_| CacheError)
    }

    /// Report whether a complete, validated analysis is available.
    pub fn has_track(&self, identity: &AudioIdentity) -> Result<bool, CacheError> {
        Ok(self.track_badge(identity)?.is_some())
    }

    /// Extract only filter data during the existing validation pass, without retaining plots.
    pub fn track_badge(&self, identity: &AudioIdentity) -> Result<Option<TrackBadge>, CacheError> {
        let bytes: Option<Vec<u8>> = self
            .connection
            .query_row(
                "SELECT payload FROM analyses WHERE hash=?1 AND kind=2 AND length(payload)<=?2",
                params![identity.digest.as_slice(), crate::MAX_RESULT_BYTES as i64],
                |row| row.get(0),
            )
            .optional()
            .map_err(|_| CacheError)?;
        let Some(bytes) = bytes else {
            return Ok(None);
        };
        let report = serde_json::from_slice(&bytes)
            .ok()
            .filter(crate::validation::track);
        let Some(report) = report else {
            self.remove(identity, 2)?;
            return Ok(None);
        };
        Ok(Some(TrackBadge {
            bpm: report.tempo.bpm,
        }))
    }
}
