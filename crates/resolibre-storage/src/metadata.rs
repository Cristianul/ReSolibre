//! Small reusable tag/duration records; file facts are not audio-content hashes.

use crate::{AnalysisCache, CacheError};
use rusqlite::{OptionalExtension, params};
use sha2::{Digest, Sha256};
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// A presentation reference is scoped to the exact address and account, never the password.
pub fn network_reference(address: &str, account: &str) -> [u8; 32] {
    Sha256::new()
        .chain_update(b"network-label-v1\0")
        .chain_update(address)
        .chain_update([0])
        .chain_update(account)
        .finalize()
        .into()
}

/// Include tags and container bytes. Equal audio alone does not imply equal labels.
/// Called only on a facts miss using an independent cursor, never during bulk restore.
pub fn file_reference(mut file: std::fs::File, cancel: &AtomicBool) -> Option<[u8; 32]> {
    let length = file.metadata().ok()?.len();
    if length == 0 || length > 512 * 1024 * 1024 {
        return None;
    }
    let started = Instant::now();
    let mut digest = Sha256::new().chain_update(b"file-label-v1\0");
    let mut buffer = [0; 65536];
    let mut total = 0;
    while !cancel.load(Ordering::Relaxed) && started.elapsed() < Duration::from_secs(2) {
        let count = file.read(&mut buffer).ok()?;
        if count == 0 {
            return (total == length).then(|| digest.finalize().into());
        }
        total += count as u64;
        if total > length {
            return None;
        }
        digest.update(&buffer[..count]);
    }
    None
}

/// Sanitized presentation data only; artwork and full analysis stay out of this cache.
#[derive(Debug, PartialEq)]
pub struct Metadata {
    pub title: Option<String>,
    pub search_text: String,
    pub duration_seconds: Option<u32>,
    pub lossless: Option<bool>,
}

impl Metadata {
    /// Rejects oversized or unsafe stored text before presentation, including tampered rows.
    fn valid(&self) -> bool {
        let title = self.title.as_deref().unwrap_or("");
        title.len() <= 1300
            && self.search_text.len() <= 8192
            && title
                .chars()
                .chain(self.search_text.chars())
                .all(|character| {
                    (!character.is_control() || character == '\n')
                        && !matches!(character, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
                })
    }
}

/// Keep the newest file facts and the previously verified audio digest together.
/// Local keys are 56 bytes. Scoped network identifiers are 32 bytes and cannot alias them.
pub(super) fn migrate(connection: &rusqlite::Connection) -> rusqlite::Result<()> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS media_v2 (
            identity BLOB PRIMARY KEY CHECK(length(identity) IN (32,56)),
            hash BLOB CHECK(hash IS NULL OR length(hash)=32),
            title TEXT, search TEXT, duration INTEGER, accessed INTEGER NOT NULL
        ) WITHOUT ROWID;
        CREATE INDEX IF NOT EXISTS media_age ON media_v2(accessed);",
    )?;
    // A missing flag on older rows means the codec has not yet been observed.
    let has_codec: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('media_v2') WHERE name='lossless')",
        [],
        |row| row.get(0),
    )?;
    if !has_codec {
        connection.execute_batch(
            "ALTER TABLE media_v2 ADD COLUMN lossless INTEGER CHECK(lossless IN (0,1));",
        )?;
    }
    // Previous installations could have either table, both, or neither.
    if connection.table_exists(None, "metadata_v1")? {
        connection.execute_batch(
            "INSERT OR IGNORE INTO media_v2(identity,title,search,duration,accessed)
             SELECT identity,title,search,duration,accessed FROM metadata_v1
             WHERE length(identity)=56 ORDER BY accessed DESC LIMIT 4096;
             DROP TABLE metadata_v1;",
        )?;
    }
    if connection.table_exists(None, "track_sources_v1")? {
        connection.execute_batch(
            "INSERT INTO media_v2(identity,hash,accessed)
             SELECT identity,hash,accessed FROM track_sources_v1
             WHERE length(identity)=56 AND length(hash)=32 ORDER BY accessed DESC LIMIT 4096
             ON CONFLICT(identity) DO UPDATE SET hash=excluded.hash,
             accessed=max(media_v2.accessed,excluded.accessed);
             DROP TABLE track_sources_v1;",
        )?;
    }
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS label_links (
            reference BLOB PRIMARY KEY CHECK(length(reference)=32),
            identity BLOB NOT NULL UNIQUE REFERENCES media_v2(identity) ON DELETE CASCADE
        ) WITHOUT ROWID;
        PRAGMA user_version=9;",
    )
}

/// Leave room for the next maximum report and its indexes before SQLite's hard page limit.
pub(super) fn under_pressure(connection: &rusqlite::Connection) -> rusqlite::Result<bool> {
    let used: i64 = connection.query_row(
        "SELECT (page_count-freelist_count)*page_size
         FROM pragma_page_count, pragma_freelist_count, pragma_page_size",
        [],
        |row| row.get(0),
    )?;
    Ok(used > (crate::files::MAX_DATABASE_BYTES - 8 * 1024 * 1024) as i64)
}

/// Retain at most one queue of small records. Large tags can trigger earlier eviction.
pub(super) fn trim(transaction: &rusqlite::Transaction<'_>) -> Result<(), CacheError> {
    let count: u32 = transaction
        .query_row("SELECT count(*) FROM media_v2", [], |row| row.get(0))
        .map_err(|_| CacheError)?;
    let mut excess = count.saturating_sub(resolibre_core::queue::MAX_QUEUE_ITEMS as u32);
    if under_pressure(transaction).map_err(|_| CacheError)? {
        excess = excess.max(128.min(count.saturating_sub(1)));
    }
    if excess > 0 {
        transaction
            .execute(
                "DELETE FROM media_v2 WHERE identity IN
            (SELECT identity FROM media_v2 ORDER BY accessed,identity LIMIT ?1)",
                [excess],
            )
            .map_err(|_| CacheError)?;
    }
    Ok(())
}

impl AnalysisCache {
    /// Loads one bounded row; changed file facts miss without reading compressed audio.
    pub fn metadata(&self, identity: &[u8]) -> Result<Option<Metadata>, CacheError> {
        if !matches!(identity.len(), 32 | 56) {
            return Err(CacheError);
        }
        let record = self
            .connection
            .query_row(
                "SELECT title,search,duration,lossless FROM media_v2 WHERE identity=?1 AND search IS NOT NULL
             AND (lossless IS NULL OR lossless IN (0,1))
             AND length(CAST(coalesce(title,'') AS BLOB))<=1300
             AND length(CAST(search AS BLOB))<=8192",
                [identity],
                |row| {
                    Ok(Metadata {
                        title: row.get(0)?,
                        search_text: row.get(1)?,
                        duration_seconds: row.get(2)?,
                        lossless: row.get(3)?,
                    })
                },
            )
            .optional()
            .map_err(|_| CacheError)?;
        Ok(record.filter(Metadata::valid))
    }

    /// A link only supplies display data. Never use it to authorize playback or reuse a report.
    pub fn linked_metadata(
        &self,
        reference: &[u8; 32],
        local: bool,
    ) -> Result<Option<Metadata>, CacheError> {
        let identity: Option<Vec<u8>> = self
            .connection
            .query_row(
                "SELECT identity FROM label_links WHERE reference=?1 AND length(identity)=?2",
                params![reference.as_slice(), if local { 56 } else { 32 }],
                |row| row.get(0),
            )
            .optional()
            .map_err(|_| CacheError)?;
        let Some(identity) = identity else {
            return Ok(None);
        };
        self.metadata(&identity)
    }

    /// Upgrade old network hits once after successful source verification, without rewriting tags.
    pub fn link_network_hit(
        &self,
        reference: &[u8; 32],
        facts: &[u8; 32],
    ) -> Result<(), CacheError> {
        let linked: bool = self
            .connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM label_links WHERE reference=?1 AND identity=?2)",
                params![reference.as_slice(), facts.as_slice()],
                |row| row.get(0),
            )
            .map_err(|_| CacheError)?;
        if !linked {
            self.connection
                .execute(
                    "INSERT OR REPLACE INTO label_links(reference,identity) VALUES (?1,?2)",
                    params![reference.as_slice(), facts.as_slice()],
                )
                .map_err(|_| CacheError)?;
        }
        Ok(())
    }

    /// Update display facts without changing the existing reference or analysis digest.
    pub fn save_metadata(&mut self, identity: &[u8], record: &Metadata) -> Result<(), CacheError> {
        self.save_linked_metadata(identity, record, None)
    }

    /// Commit the label and its optional lookup key together. Eviction removes the link too.
    pub fn save_linked_metadata(
        &mut self,
        identity: &[u8],
        record: &Metadata,
        reference: Option<&[u8; 32]>,
    ) -> Result<(), CacheError> {
        if !matches!(identity.len(), 32 | 56) || !record.valid() {
            return Err(CacheError);
        }
        let transaction = self.connection.transaction().map_err(|_| CacheError)?;
        transaction
            .execute(
                "INSERT INTO media_v2(identity,title,search,duration,lossless,accessed)
                 VALUES (?1,?2,?3,?4,?5,unixepoch('subsec')*1000)
                 ON CONFLICT(identity) DO UPDATE SET title=excluded.title,
                 search=excluded.search,duration=excluded.duration,lossless=excluded.lossless,accessed=excluded.accessed",
                params![
                    identity,
                    record.title,
                    record.search_text,
                    record.duration_seconds,
                    record.lossless
                ],
            )
            .map_err(|_| CacheError)?;
        if let Some(reference) = reference {
            transaction
                .execute(
                    "INSERT OR REPLACE INTO label_links(reference,identity) VALUES (?1,?2)",
                    params![reference.as_slice(), identity],
                )
                .map_err(|_| CacheError)?;
        }
        trim(&transaction)?;
        transaction.commit().map_err(|_| CacheError)
    }
}
