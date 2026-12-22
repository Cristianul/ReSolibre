# Persistent analysis cache

## Read When

Changing content identity, durable BPM/beat/spectrogram results or profile storage.
Use the `analysis-cache` reading profile. Includes network imports.

## Do Not Read For

[Session intent](session-persistence.md), [analysis algorithms](track-analysis.md),
[live visualization](live-spectrum.md), catalogs or network setup.

## Current Behavior

Desktop enables a separate SQLite database at the current profile's
`analysis/analysis.sqlite3`. BPM, observed beat times, confidence/inconclusive
results and full spectrogram measurements survive restart. Prefix rhythm,
whole-track rhythm and full analysis have distinct coverage; a prefix cannot
satisfy a whole-track request. Whole/full results can serve automatic current BPM.
Automatic next-track rhythm requires MIX. Opening diagnostics can reuse a plot;
[Analyze all](library-analysis.md) reuses valid full results; individual Analyze
recomputes and replaces full/older rhythm results. Failed attempts preserve prior data. No music is modified.

`resolibre-storage` owns portable hashing, SQLite and validation. Symphonia demuxes
encoded audio without decoding it. SHA-256 covers every packet, timing/trim, codec
setup, MP4 edit lists/movie timescale and gapless trim tags because they affect
beat timing. Text tags, artwork, paths and stream IDs are excluded. Retagging,
renaming or copying unchanged audio can reuse results. Different encodings may
hash differently even when they sound identical; this is neither an acoustic
fingerprint nor proof of lossless provenance. Artist/title are bounded display
fields refreshed on reuse, never authorization. A bounded RIFF INFO fallback
handles Symphonia 0.6.1's WAV metadata-log omission.

Playback and forced analysis rehash audio. Historical
inspection keeps all small facts and five recent plots. Evicted plots reload by
a previously verified digest on a separate profile-scoped reader, without music
I/O; missing/invalid rows fall back to analysis. This never authorizes playback.
Forced refresh, removal and shutdown release facts; the queue holds ≤50,000.
Linux/Windows use independent retained-file cursors and recheck identity before
publication. Session generations reject stale work. Hashing/SQLite run only on
workers. Desktop supplies the profile; tests/default sessions have no cache.

Schema 7 merges old metadata and source hints into `media_v2` (50,000 rows).
Local keys use open file facts. [Network](network-playback.md) keys hash the
protocol, host, port, path, account and file facts. No password. Reimport
checks read access and matching facts before reusing labels or a valid full
report without reading all audio. Same-stamp edits can be missed. Use Analyze
to force refresh. Missing, corrupt or evicted reports never restore a badge.
Local badge restoration can hash missing hints. Queued work handles its own checks.

Hashing has a two-second cooperative deadline, 512 MiB input/read budget,
16 MiB per probe/packet read phase and no whole-file buffer. Development builds
optimize SHA-2 too: unoptimized hashing exhausted this deadline on ordinary large
recordings, silently bypassing persistence despite a completed analysis badge. Malformed/unsupported or multi-audio-stream containers bypass
persistence and retain ordinary native analysis. Native and portable stream IDs
are not assumed interchangeable: only a single audio stream is eligible. Cached
lookahead still resolves the actual native selected stream before publication.
Local filesystem stalls and allocations internal to demuxers are not hard realtime
bounded. Results describe original audio, independent of EQ, output volume or MIX.

SQLite uses defensive mode, untrusted-schema protection,
50 ms lock waits, a 2 MiB page cache, no mmap and bounded result reads.
Opening retries SQLite busy/locked errors twice with 10 ms backoff and revalidation.
Cache opens query journal mode before requesting a change. Unknown schemas are
rejected; incompatible future analysis/hash changes must explicitly
invalidate the cache in a schema migration, not silently reinterpret old rows.
Schemas 1–4 are atomically invalidated and recomputed on demand for the revised
tempo analysis; old rhythm and full reports cannot supply BPM or analysis badges.
Metadata and source hints remain, but hints require a fresh validated full report
before restoring a badge. Media and session preferences are untouched.
Schema 5 full reports are invalidated for [lossy-source evidence](lossy-source-detection.md);
standalone rhythm rows survive. Finite detector scores/ranges and 1–6 excerpts are
validated before reuse. There is no per-algorithm version registry. Corrupt result rows become misses;
corrupt/unwritable/locked storage falls back to fresh analysis and logs one redacted
warning per session. Playback does not depend on storage success.

Retention: at most 1,000 result rows and 192 MiB payload, LRU eviction, 4 MiB per
result and a 256 MiB main-database ceiling. SQLite rollback journaling can add
transaction storage temporarily. Unix directories/files are private (0700/0600);
links, shared permissions and oversized files are rejected. Use a private profile.
Large tags can cause earlier eviction. Storage `clear()` removes only reports.
[Reset cache](profile-reset.md) closes the player and removes the database and sidecars.
Concurrent directory creation is revalidated. Windows checks opened file handles;
an unlinked SQLite journal is harmless, while hardlinks/reparse points remain rejected.

## Key Files

- `crates/resolibre-storage/`: portable demux/hash, SQLite and validation/tests.
- `crates/resolibre-core/src/analysis/`: serializable typed measurements.
- `crates/resolibre-audio/src/analysis_cache.rs`: retained-file checks and redacted fallback.
- `rhythm_analysis.rs`, `track_analysis.rs` in that crate: worker-only load/save.
- `session/analysis/reports.rs`: small facts, five plots and asynchronous historical reload.
- `session/analysis.rs`, `session/rhythm.rs`: profile configuration.
- `track_sources.rs` in storage and `analysis_cache/status.rs` in audio: startup badge hints/worker.
- `apps/desktop/src/main.rs`: current-profile composition.

## Tests

Storage checks restart, tags versus audio changes, inconclusive reports, coverage,
invalid activity/beat/geometry/JSON, schema-1/2/3/4 tempo and schema-5 full-report invalidation, fresh-result retention,
metadata/preferences preservation, harmless stale badge hints, future/corrupt schemas, LRU bounds, profile isolation,
links and permissions. Native jobs prove a retagged FLAC cache hit leaves decoded
progress at zero and returns the same measurements; changed audio requires decoding.
A real session restart restores automatic rhythm and the requested spectrogram.
Regression checks cover MIX reopening, five-plot eviction with 10k small summaries,
offline-source reload under 0.5 s, profile isolation, corrupt/oversized rows, stale
completions and forced refresh. A maximum matrix reload measured 42 ms locally.
Storage regressions cover concurrent creation, deleted Windows journals and hardlinks
to the database and every journal/WAL/SHM sidecar.
Schema-six upgrade tests preserve labels, hints and reports. Cold hash: 0.67 s for 76 MB FLAC.

Run `cargo test --workspace`; opt-in container checks:
`cargo test -p resolibre-storage real_formats_retag_without_reanalysis -- --ignored`.
They generate WAV/FLAC/MP3/AAC/Vorbis/Opus, change tags/covers/MP4 timing,
reject multiple audio streams and preserve originals.
Opt-in `persistent_cache_song_length_timing` used a 3.9 MB four-minute FLAC.
A local run measured 6.59 s cold, 51 ms reopened including hashing, 898,158
report bytes. Storage's `measure_full_media_index` used 10,878,976 SQLite
bytes for 50,000 synthetic rows including 3,100,000 tag bytes, no reports.
Sizes and times depend on the material and hardware.
`check_playback_responsiveness.py --session-worker --analysis-cache --trials 3`
checks controls/resources with persistence; `check_mix.py` uses a private cache.
Earlier Linux evidence: 188 workspace tests passed (36 opt-in excluded), plus eight
storage/container checks. Three cached MIX captures passed (max beat offset 27 ms,
peak 98.12 MiB). Six WAV/FLAC control runs passed 360 lifecycle cycles at 94.25 MiB
peak. CPU was 5.60–16.19% of one core, above the 5% target. The first run overlapped
MIX: these are stress observations, not an isolated CPU baseline. The 100-trial,
physical-device and mobile gates remain open. Use the documented native environment.

## Edge Cases

Labels may be absent; this is not a catalog/history. Cached measurements never
replace current codec or bit-depth facts. Storage failure does not erase music or saved session intent. Cancellation
never stores partial analysis. Persistence is bounded, so evicted or unsupported
inputs can be analyzed again. [Windows checks](../../development/windows-native.md)
cover native storage/decoding; Android/iOS adapters remain unvalidated.

Dependencies: pinned [Symphonia](https://docs.rs/symphonia/0.6.1/) (MPL-2.0),
[rusqlite](https://docs.rs/rusqlite/0.40.2/) with bundled SQLite (MIT/public domain),
[SHA-2](https://docs.rs/sha2/0.11.1/) and Serde (MIT/Apache-2.0).
No full security audit is claimed.

## Related Docs

[Analysis target](../target/analysis-and-radio.md), [MIX](dj-mix.md),
[active plan](../../plans/track-analysis-plan.md), [test plan](../../testing/test-plan.md).
