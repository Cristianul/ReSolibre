//! Restores Library badges progressively without starting decoders or retaining spectrograms.

use super::{CacheConfig, unchanged};
use crate::original_audio::SourceKey;
use resolibre_storage::{AnalysisCache, TrackBadge, audio_identity};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver},
    },
    thread::{self, JoinHandle},
};

pub(crate) struct StatusJob {
    cancel: Arc<AtomicBool>,
    completed: Receiver<(u64, TrackBadge)>,
    thread: Option<JoinHandle<()>>,
}

impl StatusJob {
    /// Takes at most one bounded queue snapshot; all file/hash/database work stays on this owned worker.
    pub(crate) fn start(
        entries: Vec<(u64, PathBuf)>,
        config: Arc<CacheConfig>,
    ) -> Result<Self, ()> {
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        // At most one small message per occurrence; the queue's own size bounds channel memory.
        let (sender, completed) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("resolibre-analysis-status".into())
            .spawn(move || {
                let Some(mut database) = config.database() else {
                    return;
                };
                match database.has_tracks() {
                    Ok(false) => return,
                    Ok(true) => {}
                    Err(_) => {
                        config.warn();
                        return;
                    }
                }
                for (id, path) in entries {
                    if worker_cancel.load(Ordering::Relaxed) {
                        return;
                    }
                    if let Some(badge) = cached_track(&path, &mut database, &config, &worker_cancel)
                        && sender.send((id, badge)).is_err()
                    {
                        return;
                    }
                }
            })
            .map_err(|_| ())?;
        Ok(Self {
            cancel,
            completed,
            thread: Some(thread),
        })
    }

    /// Reaps only finished work, then drains small observations without blocking the transport owner.
    pub(crate) fn poll(&mut self) -> Vec<(u64, TrackBadge)> {
        if self
            .thread
            .as_ref()
            .is_some_and(|thread| thread.is_finished())
            && let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            eprintln!("warn: cached analysis status unavailable");
        }
        self.completed.try_iter().collect()
    }

    /// Reports completion only after the last observations can be drained by poll.
    pub(crate) fn finished(&self) -> bool {
        self.thread.is_none()
    }
}

impl Drop for StatusJob {
    /// Shutdown cancels and reaps hashing; normal polling never joins an active worker.
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Revalidates read access and file facts; legacy caches are indexed once with their original audio hash.
fn cached_track(
    path: &Path,
    database: &mut AnalysisCache,
    config: &CacheConfig,
    cancel: &AtomicBool,
) -> Option<TrackBadge> {
    let Ok(file) = crate::platform::open_media(path, false) else {
        return None;
    };
    let Ok(key) = SourceKey::read(&file, 0) else {
        return None;
    };
    let facts = key.metadata_key();
    let identity = match database.track_source(&facts) {
        Ok(Some(identity)) => identity,
        Ok(None) => {
            let Ok(input) = file.try_clone() else {
                return None;
            };
            let identity = audio_identity::identify(input, cancel)?;
            if !unchanged(&file, key, cancel) {
                return None;
            }
            if database.save_track_source(&facts, &identity).is_err() {
                config.warn();
            }
            identity
        }
        Err(_) => {
            config.warn();
            return None;
        }
    };
    let badge = match database.track_badge(&identity) {
        Ok(badge) => badge?,
        Err(_) => {
            config.warn();
            return None;
        }
    };
    unchanged(&file, key, cancel).then_some(badge)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs::File;

    /// Cached badges recheck file facts/access; links, replacements and cancelled reads cannot reuse a hint.
    #[test]
    fn cached_badge_rejects_changed_missing_linked_and_cancelled_sources() {
        let directory =
            std::env::temp_dir().join(format!("resolibre-badge-facts-{}", std::process::id()));
        std::fs::create_dir(&directory).unwrap();
        let path = directory.join("source.flac");
        std::fs::write(
            &path,
            include_bytes!("../../tests/fixtures/durationless.flac"),
        )
        .unwrap();
        let cancel = AtomicBool::new(false);
        let identity = audio_identity::identify(File::open(&path).unwrap(), &cancel).unwrap();
        let config = CacheConfig::new(directory.join("cache"));
        let mut database = config.database().unwrap();
        let mut analyzer = resolibre_core::analysis::TrackAnalyzer::new(8000, 1).unwrap();
        analyzer.push(&[0.0; 8000]).unwrap();
        database
            .save_track(&identity, &analyzer.finish().unwrap())
            .unwrap();

        assert!(
            cached_track(&path, &mut database, &config, &cancel).is_some(),
            "older reports are indexed"
        );
        let key = SourceKey::read(&File::open(&path).unwrap(), 0).unwrap();
        assert_eq!(
            database
                .track_source(&key.metadata_key())
                .unwrap()
                .unwrap()
                .digest,
            identity.digest
        );
        assert!(
            cached_track(&path, &mut database, &config, &cancel).is_some(),
            "unchanged indexed files restore"
        );
        let link = directory.join("link.flac");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(cached_track(&link, &mut database, &config, &cancel).is_none());
        cancel.store(true, Ordering::Relaxed);
        assert!(cached_track(&path, &mut database, &config, &cancel).is_none());
        cancel.store(false, Ordering::Relaxed);
        std::fs::write(&path, b"replaced source").unwrap();
        assert!(cached_track(&path, &mut database, &config, &cancel).is_none());
        std::fs::remove_file(&path).unwrap();
        assert!(cached_track(&path, &mut database, &config, &cancel).is_none());
        drop(database);
        std::fs::remove_dir_all(directory).unwrap();
    }
}
