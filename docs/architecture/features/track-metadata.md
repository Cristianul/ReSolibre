# Track labels and embedded covers

## Read When

Changing read-only tags, durations, Library labels or covers.

## Do Not Read For

Tag editing, library catalogs, technical codec/provenance analysis or live spectra.
See [analysis](../../plans/track-analysis-plan.md).

## Current Behavior

Library and playlists share one SQLite label index. Restore, additions and queue switches batch missing labels on a worker. Local hits recheck open file facts. [Network](network-playback.md) restores last-known display fields offline via opaque account/address keys, without login or playback authority. Reconnect verifies source freshness. Older sessions need a connection to establish keys. Playlist switches reuse unambiguous Library references and defer live indexing until cache misses are known.

Selection bypasses restore. Late rows cannot replace fresh labels. Playback promotes queued headers, requeues interrupted probes and never waits for cancellation. Full probes supersede headers. Never index temporary files. Container tags override first-stream tags. Both views
show `Artist – Title`, title alone or a sanitized filename. Match keys ignoring
case, neutralize controls/bidi and cap fields at 160 Unicode characters.
Paths, order and playback stay unchanged.

One worker reads embedded pictures for current, then MIX next. Exclude video,
folder art and external images. Center-fill squares or use the forest fallback.
Retain the previous image during ordinary handover. Overlap focus immediately
shows incoming art or loading. Report pending art to accessibility. Ignore stale
results. Pause/Stop retain art. Empty queues clear it. Restore never autoplays.

`ffprobe` and `ffmpeg` run with descriptor-only input, allowlisted demuxers, no
network protocols, no FFREPORT, private stdout and discarded native diagnostics.
Regular files only; symlinks/FIFOs are rejected. Both phases share a 3 s deadline,
20 ms cancellation checkpoints, 1 MiB probing, one decoder/filter thread and a
32 MiB native per-allocation limit (not a process RSS cap). Probe JSON is capped
at 64 KiB; source pictures at 4096 px per side and 4,194,304 pixels. Result RGBA is
512² / 1 MiB. File identity/size/change timestamps must match after inspection.
Only current and prepared-next cover bytes (plus the previous UI image during handover) and at most
50,000 bounded labels/search records stay in RAM.
Reopening re-probes that source; edits to unselected files await re-add/reopen.
Unavailable helpers/media use fallbacks, with one sanitized warning per session.
Sources are never modified. Lossless uses Track Info's codec allowlist, independent
of extension or recording provenance. Older labels keep their text. The single local metadata worker fills missing codec flags progressively. Remote flags wait for authorized probing.

[Search](library-search.md) indexes eight lowercase tags including album, album
artist, date/year and disc/discnumber, plus filenames without directories.
Tag slots retain blanks for sorting. Older sparse rows use display-confirmed
keys or the filename. Search changes advance the queue revision.

Duration uses the first audio stream, then container. Truncate finite
0..u32::MAX seconds. Rows/totals show `mm:ss` below
one hour, else `HH:mm:ss`. `library_duration.rs` sums all occurrences, independent
of search/TRIM/FADE. Unknown: `--:--`; partial totals: `+`; empty: `00:00`.
Durations refresh on queue revisions. `analysis/analysis.sqlite3` also holds bounded
`media_v2` rows (50,000): title, search tags, duration and a nullable lossless flag. Local keys include
device/inode, size, mtime and ctime; they are freshness hints, not content hashes.
On new facts, a bounded worker can match exact file bytes including tags using SHA-256 (512 MiB, two seconds). This lets renamed or copied files reuse labels without confusing retags with identical audio. Changed bytes, missing links or budget exhaustion fall back to probing. Inaccessible files cannot supply local hits. Current artwork still probes separately.
Storage errors fall back to probing; database security/size limits remain shared.

## Key Files

- `crates/resolibre-audio/src/metadata.rs`, `metadata/process.rs`: owned job, tags/image validation, bounded helpers.
- `crates/resolibre-audio/src/session/metadata.rs`: scheduling/bulk restore.
- `crates/resolibre-storage/src/metadata.rs`: bounded durable metadata.
- `apps/desktop/src/{artwork,library_duration,presentation}.rs`: covers, durations and totals.
- `apps/desktop/ui/components/instruments.slint`: cover/fallback view.

## Tests

`metadata::tests`: generated tagged MP3/FLAC, embedded PNG, missing tags/art,
malformed duration/input, Unicode/bidi/length limits, oversized/video rejection, symlinks,
FIFO, forbidden network references, cancellation, replacement and source bytes.
Restart tests cover byte-identical copies, offline playlist switches, cache eviction, account isolation and cancellation. The Jellyfin loopback suite restores labels without login. SQLite rejects bad durations, oversized text and bidi controls.
`artwork::tests`: square presentation, clearing, invalid-buffer fallback and pending
handover without placeholder flashes, including rapid changes and missing covers.
`native_processing_preview`: cover pixels/yellow LED in both palettes at 1x/2x.
Debug timings for 5,000 rows (excludes UI and cold disk): 76 ms local duplicates,
141 ms distinct offline network references, 145 ms playlist, 131 ms return.
Earlier software UI idle X11/Wayland 295/280 MiB exceeded 200 MiB.

## Edge Cases

Duplicate paths have separate IDs; the next cover is retained only while MIX prepares it.
Oversized tags can reject the probe entirely; cover decode failure preserves valid
tags. Only the first usable attached picture is selected. Missing helpers preserve playback. Timed-out optional probing is not retried until
reopen/re-add. Local filesystem open/metadata calls retain OS I/O latency limits.

## Related Docs

[Player](local-desktop-player.md), [appearance](player-appearance.md),
[import](local-file-import.md), [security](../target/security-and-privacy.md).
