//! Read-only music catalog over one authenticated Jellyfin connection.

use super::{Directory, NetworkTrack, Source};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub const PAGE_SIZE: usize = 12;
const IMPORT_PAGE: usize = 100;
const FAILED: &str = "Cannot load music. Check the connection or sign in again.";
const INVALID: &str = "Invalid Jellyfin catalog response";

#[derive(Clone, PartialEq)]
pub enum Query {
    Artists,
    Albums,
    Songs,
    Playlists,
    Favorites,
    Recent,
    Search(String),
    Artist(String),
    Album(String),
    Playlist(String),
}

impl Query {
    /// Encode only known operations. Search terms are data, never API paths.
    fn parameters(&self) -> Result<(&'static str, &str), &'static str> {
        let pair = match self {
            Self::Artists => ("artists", ""),
            Self::Albums => ("albums", ""),
            Self::Songs => ("songs", ""),
            Self::Playlists => ("playlists", ""),
            Self::Favorites => ("favorites", ""),
            Self::Recent => ("recent", ""),
            Self::Search(text) => {
                if text.trim().is_empty() || text.len() > 512 || text.chars().any(char::is_control)
                {
                    return Err("Enter a shorter search term");
                }
                ("search", text.trim())
            }
            Self::Artist(id) => ("artist", checked_id(id)?),
            Self::Album(id) => ("album", checked_id(id)?),
            Self::Playlist(id) => ("playlist", checked_id(id)?),
        };
        Ok(pair)
    }
}

pub enum Item {
    Collection(Query),
    Song(String),
    Unsupported,
}

pub struct Row {
    pub title: String,
    pub detail: String,
    pub seconds: u32,
    pub item: Item,
}

/// Session-only display data. Never sent to a reader or saved in queue references.
pub struct Preview {
    pub title: String,
    pub art: Option<Thumbnail>,
}

impl std::fmt::Debug for Preview {
    /// Keep library names and image bytes out of diagnostic snapshots.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Catalog preview")
    }
}

pub struct Thumbnail {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

pub enum Update {
    Page { total: usize, rows: Vec<Row> },
    Cover(usize, Vec<u8>),
}

/// Prevent query identifiers from selecting a different API route.
fn checked_id(value: &str) -> Result<&str, &'static str> {
    if value.len() != 32 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(INVALID);
    }
    Ok(value)
}

/// Keep exception text, URLs, credentials and arbitrary server responses out of the UI.
fn import_error(code: &[u8]) -> &'static str {
    match code {
        b"!access" => "Jellyfin denied access. Please sign in again.",
        b"!busy" => "Jellyfin is busy. Try importing later.",
        b"!server" => "Jellyfin rejected a page. Reload and retry.",
        b"!changed" => "Results changed. Reload before importing.",
        b"!limit" => "Too many results. Choose a smaller selection.",
        b"!size" => "Jellyfin page exceeds the response limit.",
        b"!memory" => "Jellyfin reader ran out of memory.",
        b"!connection" => "Import interrupted. Check the connection and retry.",
        _ => INVALID,
    }
}

impl super::NetworkImport {
    /// Distinguish a direct Play gesture from an explicit Library import.
    pub fn starts_playback(&self) -> bool {
        self.start.is_some()
    }

    /// Number of playable references in this selection, before matching Library.
    pub fn song_count(&self) -> usize {
        self.paths.len()
    }
}

impl Directory {
    /// Match validated Jellyfin IDs on the same origin even when a title or music view changes.
    pub(crate) fn song_id(&self, path: &Path) -> Option<u128> {
        let address = path.to_str()?;
        let (transport, location) = self.address().split_once("://")?;
        let (scheme, path) = address.split_once("://")?;
        let authority = location.split_once('/')?.0;
        if scheme != transport || !path.split_once('/')?.0.eq_ignore_ascii_case(authority) {
            return None;
        }
        let stem = address.rsplit_once('.')?.0;
        let id = stem.rsplit_once(" [")?.1.strip_suffix(']')?;
        u128::from_str_radix(checked_id(id).ok()?, 16).ok()
    }

    /// Play only the tapped song. Library resolves its identity before appending.
    pub fn play_song(
        &self,
        row: &Row,
        art: Option<Thumbnail>,
    ) -> Result<super::NetworkImport, &'static str> {
        let Item::Song(name) = &row.item else {
            return Err(INVALID);
        };
        let preview = self.catalog_preview(row, art)?.preview.ok_or(INVALID)?;
        let mut batch = self.file(name)?;
        batch.start = Some(preview);
        Ok(batch)
    }

    /// Bind the visible song and any already decoded artwork to this playback request.
    pub fn catalog_preview(
        &self,
        row: &Row,
        art: Option<Thumbnail>,
    ) -> Result<NetworkTrack, &'static str> {
        let Item::Song(name) = &row.item else {
            return Err(INVALID);
        };
        let mut track = self.play(name)?;
        if !crate::network::is_jellyfin(self.address())
            || row.title.len() > 640
            || row.title.chars().any(char::is_control)
        {
            return Err(INVALID);
        }
        let art = art.filter(|image| {
            (1..=160).contains(&image.width)
                && (1..=160).contains(&image.height)
                && image.rgba.len() == (image.width * image.height * 4) as usize
        });
        track.preview = Some(Arc::new(Preview {
            title: row.title.clone(),
            art,
        }));
        Ok(track)
    }

    /// Discover only music views. The selected view owns playback and reconnect references.
    pub fn music_views(&self, cancel: &AtomicBool) -> Result<Vec<Self>, &'static str> {
        if !crate::network::is_jellyfin(self.address()) {
            return Err(INVALID);
        }
        let mut root = self.clone();
        while let Some(parent) = root.parent() {
            root = parent;
        }
        let views = root.list(cancel)?.entries;
        if views.is_empty() {
            return Err("No music libraries available for this account");
        }
        views
            .into_iter()
            .map(|(name, _)| root.child(&name))
            .collect()
    }

    /// Collect all playable descendants on one authenticated reader without fetching covers.
    /// No partial import escapes on cancellation, changed result counts or malformed data.
    pub fn import_catalog(
        &self,
        query: &Query,
        total: usize,
        cancel: &AtomicBool,
        progress: &std::sync::atomic::AtomicUsize,
    ) -> Result<super::NetworkImport, &'static str> {
        use crate::session::{MAX_SCAN_ENTRIES, MAX_SELECTION_BYTES, PATH_LIMIT, TRACK_LIMIT};
        if total == 0 || total > MAX_SCAN_ENTRIES {
            return Err(TRACK_LIMIT);
        }
        let source = self.catalog_reader(query, 0, Some(total), cancel)?;
        let deadline = Instant::now() + Duration::from_secs(300);
        let mut paths = Vec::new();
        let mut bytes = 0;
        for _ in 0..=MAX_SCAN_ENTRIES + 12000 {
            if cancel.load(Ordering::Acquire) {
                return Err("Import cancelled");
            }
            if Instant::now() >= deadline {
                return Err("Import timed out. Choose a smaller selection.");
            }
            let payload = frame(&source, 128 * 1024, cancel, 12)
                .map_err(|_| "Jellyfin reader stopped before import finished.")?;
            if payload.starts_with(b"!") {
                return Err(import_error(&payload));
            }
            if payload == b"[]" {
                continue;
            }
            if payload.is_empty() {
                if paths.is_empty() {
                    return Err("No playable songs in this view");
                }
                crate::session::validate_selection(&paths)?;
                return Ok(super::NetworkImport {
                    start: None,
                    paths,
                    folder: self.clone(),
                });
            }
            let names: Vec<String> = serde_json::from_slice(&payload).map_err(|_| INVALID)?;
            if names.len() > IMPORT_PAGE {
                return Err(INVALID);
            }
            for name in names {
                if !crate::media_formats::is_candidate(Path::new(&name)) {
                    continue;
                }
                if paths.len() >= resolibre_core::queue::MAX_QUEUE_ITEMS {
                    return Err(TRACK_LIMIT);
                }
                self.play(&name)?;
                bytes += self.address().len() + name.len();
                if bytes > MAX_SELECTION_BYTES {
                    return Err(PATH_LIMIT);
                }
                paths.push(format!("{}{name}", self.address()).into());
            }
            progress.store(paths.len(), Ordering::Relaxed);
        }
        Err(FAILED)
    }

    /// Publish metadata before optional images. Dropping the source cancels outstanding reads.
    pub fn catalog_page(
        &self,
        query: &Query,
        offset: usize,
        cancel: &AtomicBool,
        mut publish: impl FnMut(Update),
    ) -> Result<(), &'static str> {
        let source = self.catalog_reader(query, offset, None, cancel)?;
        let payload = frame(&source, 128 * 1024, cancel, 12)?;
        let (total, rows) = self.decode_page(&payload, offset)?;
        let count = rows.len();
        publish(Update::Page { total, rows });

        let deadline = Instant::now() + Duration::from_secs(12);
        for index in 0..count {
            if Instant::now() >= deadline {
                break;
            }
            let Ok(bytes) = frame(&source, 256 * 1024, cancel, 6) else {
                break;
            };
            if !bytes.is_empty() {
                publish(Update::Cover(index, bytes));
            }
        }
        Ok(())
    }

    /// Both operations use the current music view and the same session-scoped filters.
    fn catalog_reader(
        &self,
        query: &Query,
        offset: usize,
        import_total: Option<usize>,
        cancel: &AtomicBool,
    ) -> Result<Box<Source>, &'static str> {
        if !crate::network::is_jellyfin(self.address())
            || self.is_server()
            || self.jellyfin.get().is_none()
            || offset > 10_000_000
            || cancel.load(Ordering::Acquire)
        {
            return Err(FAILED);
        }
        let (operation, argument) = query.parameters()?;
        let mut request = self.authenticated(Self::request_path(self.address()), "catalog")?;
        if let Some(total) = import_total {
            serde_json::to_writer(
                &mut request.request,
                &(operation, argument, total, IMPORT_PAGE, "import"),
            )
        } else {
            serde_json::to_writer(
                &mut request.request,
                &(operation, argument, offset, PAGE_SIZE),
            )
        }
        .map_err(|_| INVALID)?;
        request.request.push(b'\n');
        Source::start(request).map_err(|_| FAILED)
    }

    /// Recheck untrusted metadata and preserve server order, including repeated playlist items.
    fn decode_page(
        &self,
        payload: &[u8],
        offset: usize,
    ) -> Result<(usize, Vec<Row>), &'static str> {
        type WireRow = (String, String, String, String, u32, String);
        let (total, items): (usize, Vec<WireRow>) =
            serde_json::from_slice(payload).map_err(|_| INVALID)?;
        if total > 10_000_000
            || items.len() > PAGE_SIZE
            || (items.is_empty() && offset < total)
            || (!items.is_empty() && offset + items.len() > total)
        {
            return Err(INVALID);
        }
        let mut rows = Vec::with_capacity(items.len());
        for (kind, id, title, detail, seconds, name) in items {
            checked_id(&id)?;
            if title.is_empty()
                || title.len() > 640
                || detail.len() > 1400
                || title.chars().chain(detail.chars()).any(|c| {
                    c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
                })
            {
                return Err(INVALID);
            }
            let item = match kind.as_str() {
                "MusicArtist" => Item::Collection(Query::Artist(id)),
                "MusicAlbum" => Item::Collection(Query::Album(id)),
                "Playlist" => Item::Collection(Query::Playlist(id)),
                "Audio" if crate::media_formats::is_candidate(Path::new(&name)) => {
                    let (stem, _) = name.rsplit_once('.').ok_or(INVALID)?;
                    if !stem.ends_with(&format!(" [{id}]")) {
                        return Err(INVALID);
                    }
                    self.play(&name)?;
                    Item::Song(name)
                }
                _ => Item::Unsupported,
            };
            rows.push(Row {
                title,
                detail,
                seconds,
                item,
            });
        }
        Ok((total, rows))
    }
}

/// Read one length-prefixed message with its own deadline and allocation ceiling.
fn frame(
    source: &Source,
    limit: usize,
    cancel: &AtomicBool,
    seconds: u64,
) -> Result<Vec<u8>, &'static str> {
    let end = Instant::now() + Duration::from_secs(seconds);
    let mut header = [0; 4];
    source
        .receive_until(&mut header, end, cancel)
        .map_err(|_| FAILED)?;
    let size = u32::from_be_bytes(header) as usize;
    if size > limit {
        return Err(INVALID);
    }
    let mut payload = vec![0; size];
    source
        .receive_until(&mut payload, end, cancel)
        .map_err(|_| FAILED)?;
    Ok(payload)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Titles, file extensions and music views can change, but IDs never cross origins.
    #[test]
    fn song_identity_is_scoped_to_server() {
        let view = "a".repeat(32);
        let id = "b".repeat(32);
        let directory = Directory::new(
            &format!("jellyfin://nas:443/Music [{view}]"),
            "listener",
            "fixture",
        )
        .unwrap();
        let original = format!("jellyfin://nas:443/Music [{view}]/First [{id}].wav");
        let renamed = format!("jellyfin://nas:443/Other [{view}]/Second [{id}].flac");
        let key = directory.song_id(Path::new(&original)).unwrap();
        assert_eq!(directory.song_id(Path::new(&renamed)), Some(key));
        for other in [
            "jellyfin://nas:80",
            "jellyfin+http://nas:443",
            "jellyfin://other:443",
        ] {
            let path = original.replace("jellyfin://nas:443", other);
            assert!(directory.song_id(Path::new(&path)).is_none());
        }
        let malformed = original.replace(&id, "../invalid");
        assert!(directory.song_id(Path::new(&malformed)).is_none());
    }

    /// No identifier or malformed page may cross the adapter boundary.
    #[test]
    fn validate_catalog_pages() {
        assert!(Query::Playlist("../other".into()).parameters().is_err());
        assert!(Query::Search("a".repeat(513)).parameters().is_err());
        assert!(Query::Search("   ".into()).parameters().is_err());
        let directory = Directory::new(
            "jellyfin://nas/Music [11111111111111111111111111111111]",
            "user",
            "fixture",
        )
        .unwrap();
        let id = "2".repeat(32);
        let row = (
            "Audio",
            &id,
            "Track",
            "Artist",
            187,
            format!("Track [{id}].wav"),
        );
        let data = serde_json::to_vec(&(2, [&row, &row])).unwrap();
        let (_, tracks) = directory.decode_page(&data, 0).unwrap();
        assert_eq!(tracks.len(), 2);
        assert!(directory.decode_page(&data, 1).is_err());
        assert!(directory.decode_page(b"[1,[]]", 0).is_err());
        let wrong = (
            "Audio",
            &id,
            "Track",
            "Artist",
            187,
            "Track [11111111111111111111111111111111].wav",
        );
        assert!(
            directory
                .decode_page(&serde_json::to_vec(&(1, [wrong])).unwrap(), 0)
                .is_err()
        );
        assert!(
            directory
                .decode_page(&serde_json::to_vec(&(13, vec![row; 13])).unwrap(), 0)
                .is_err()
        );
    }
}
