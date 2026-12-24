//! Optional persistent cache orchestration, exclusively inside owned background jobs.

pub(crate) mod status;

use crate::original_audio::SourceKey;
use resolibre_storage::{
    AnalysisCache,
    audio_identity::{self, AudioIdentity},
};
use std::{
    fs::File,
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
};

/// One explicit profile location, shared by workers; default/test sessions never discover user storage.
pub(crate) struct CacheConfig {
    directory: PathBuf,
    warned: AtomicBool,
}

impl CacheConfig {
    /// Records platform-provided storage intent without filesystem I/O on the playback thread.
    pub(crate) fn new(directory: PathBuf) -> Self {
        Self {
            directory,
            warned: AtomicBool::new(false),
        }
    }

    /// Opens profile storage only on a background worker, sharing the session's warning boundary.
    pub(crate) fn database(&self) -> Option<AnalysisCache> {
        match AnalysisCache::open(&self.directory) {
            Ok(database) => Some(database),
            Err(_) => {
                self.warn();
                None
            }
        }
    }

    /// Reuse only a validated full report. An orphaned digest must fall back to fresh work.
    pub(crate) fn report(
        &self,
        facts: &[u8],
    ) -> Option<(resolibre_core::analysis::TrackAnalysis, [u8; 32])> {
        let database = self.database()?;
        let identity = database
            .track_source(facts)
            .inspect_err(|_| self.warn())
            .ok()??;
        let report = database
            .track_snapshot(&identity.digest)
            .inspect_err(|_| self.warn())
            .ok()??;
        Some((report, identity.digest))
    }

    /// Restore bounded display fields, without granting access to a file or restoring artwork.
    pub(crate) fn labels(&self, facts: &[u8]) -> Option<crate::metadata::Details> {
        let database = self.database()?;
        let record = database
            .metadata(facts)
            .inspect_err(|_| self.warn())
            .ok()??;
        Some(record.into())
    }

    /// Only publish the offline alias after a remote file has passed its freshness check.
    pub(crate) fn link_network_hit(&self, reference: &[u8; 32], facts: &[u8; 32]) {
        if let Some(database) = self.database()
            && database.link_network_hit(reference, facts).is_err()
        {
            self.warn();
        }
    }

    /// Resolve a byte-identical local copy independently of its name and file system.
    pub(crate) fn copied_labels(&self, reference: &[u8; 32]) -> Option<crate::metadata::Details> {
        self.database()?
            .linked_metadata(reference, true)
            .inspect_err(|_| self.warn())
            .ok()?
            .map(Into::into)
    }

    /// A failed cache write never prevents displaying fresh tags.
    pub(crate) fn save_labels(
        &self,
        facts: &[u8],
        details: &crate::metadata::Details,
        reference: Option<&[u8; 32]>,
    ) {
        let Some(mut database) = self.database() else {
            return;
        };
        let record = resolibre_storage::metadata::Metadata {
            title: details.title.clone(),
            search_text: details.search_text.clone(),
            duration_seconds: details.duration_seconds,
            lossless: details.lossless,
        };
        if database
            .save_linked_metadata(facts, &record, reference)
            .is_err()
        {
            self.warn();
        }
    }

    /// Reports a recoverable cache failure once per session without private paths or tags.
    pub(crate) fn warn(&self) {
        if !self.warned.swap(true, Ordering::Relaxed) {
            eprintln!("warn: persistent media cache unavailable; using fresh measurements");
        }
    }
}

pub(crate) struct CachedInput {
    pub(crate) database: AnalysisCache,
    pub(crate) identity: AudioIdentity,
}

impl CachedInput {
    /// Computes a complete audio-only key from an independent cursor, then opens only application storage.
    /// Cancellation or changed input never grants a usable cache entry; unsupported media simply bypass it.
    pub(crate) fn open(
        config: Option<&CacheConfig>,
        file: &File,
        key: SourceKey,
        cancel: &AtomicBool,
    ) -> Option<Self> {
        let config = config?;
        if !unchanged(file, key, cancel) {
            return None;
        }
        let input = crate::platform::independent_file(file).ok()?;
        let identity = audio_identity::identify(input, cancel)?;
        if !unchanged(file, key, cancel) {
            return None;
        }
        match AnalysisCache::open(&config.directory) {
            Ok(database) => Some(Self { database, identity }),
            Err(_) => {
                config.warn();
                None
            }
        }
    }
}

/// Revalidates access to the retained original even on a cache hit; cached data is not authorization.
pub(crate) fn unchanged(file: &File, key: SourceKey, cancel: &AtomicBool) -> bool {
    !cancel.load(Ordering::Relaxed) && SourceKey::read(file, key.stream).ok() == Some(key)
}
