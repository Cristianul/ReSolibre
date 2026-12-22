//! Small reusable tag/duration records; file facts are not audio-content hashes.

use crate::{AnalysisCache, CacheError};
use rusqlite::{OptionalExtension, params};

/// Sanitized presentation data only; artwork and full analysis stay out of this cache.
#[derive(Debug, PartialEq)]
pub struct Metadata {
    pub title: Option<String>,
    pub search_text: String,
    pub duration_seconds: Option<u32>,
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
    connection.execute_batch("PRAGMA user_version=7;")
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
                "SELECT title,search,duration FROM media_v2 WHERE identity=?1 AND search IS NOT NULL
             AND length(CAST(coalesce(title,'') AS BLOB))<=1300
             AND length(CAST(search AS BLOB))<=8192",
                [identity],
                |row| {
                    Ok(Metadata {
                        title: row.get(0)?,
                        search_text: row.get(1)?,
                        duration_seconds: row.get(2)?,
                    })
                },
            )
            .optional()
            .map_err(|_| CacheError)?;
        Ok(record.filter(Metadata::valid))
    }

    /// Updates only display facts so concurrent analysis can save its digest independently.
    pub fn save_metadata(&mut self, identity: &[u8], record: &Metadata) -> Result<(), CacheError> {
        if !matches!(identity.len(), 32 | 56) || !record.valid() {
            return Err(CacheError);
        }
        let transaction = self.connection.transaction().map_err(|_| CacheError)?;
        transaction
            .execute(
                "INSERT INTO media_v2(identity,title,search,duration,accessed)
                 VALUES (?1,?2,?3,?4,unixepoch('subsec')*1000)
                 ON CONFLICT(identity) DO UPDATE SET title=excluded.title,
                 search=excluded.search,duration=excluded.duration,accessed=excluded.accessed",
                params![
                    identity,
                    record.title,
                    record.search_text,
                    record.duration_seconds
                ],
            )
            .map_err(|_| CacheError)?;
        trim(&transaction)?;
        transaction.commit().map_err(|_| CacheError)
    }
}
