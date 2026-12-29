# Network playback and Library imports

## Read When

Use the `network-playback` profile for Linux and Windows SMB, SFTP, FTP and FTPS.

## Do Not Read For

[Jellyfin](jellyfin.md), [mounts](local-file-import.md), catalog or editing.

## Current Behavior

**Open → Network** accepts host or host/share (IPv4 defaults to SMB).
Connect lists shares or folders. Tab focuses password. Enter browses,
Up returns, Find filters. Open imports selected tracks or the selected/current
folder recursively, never a server. Open, Add and drag offer Add/Replace all
in nonempty Libraries. Play previews one file.

| Example | Access |
| --- | --- |
| `smb://nas/music/Album/` | SMB2/3 guest with blank fields, or signed account login including `DOMAIN\user` |
| `smb3://nas/music/song.wav` | Require an account and SMB3 encryption |
| `sftp://server:22/music/` | Password login after SSH host verification |
| `ftp://server:2121/music/` | Anonymous plaintext only |
| `ftps://server/music/song.flac` | Explicit TLS on port 21 by default, verified certificate and protected data channel |

Use literal Unicode paths and DNS or IPv4. Guest SMB and FTP require trusted
networks. FTP needs passive binary, SIZE, REST and MLSD. SFTP needs a verified
OpenSSH `~/.ssh/known_hosts` key for that host and port before login.

Private `network-v1.json` remembers one folder and account. Passwords use
Secret Service or Windows Credential Manager per profile, protocol, authority
and account. Edits clear drafts. Forget clears both stores.
[Restore](session-persistence.md) stays offline. Play retries a matching
folder login once, prompting on missing credentials or failure. Stop invalidates
late retries. Imports reconnect offline descendants. System media hides tags/art.
[MIX](dj-mix.md) opens a separate stream per connected queue entry.
Previews skip MIX. Hold-scan stays local. TRIM/FADE needs matching file facts
and audio stream for imports or the complete playback buffer for previews.

Per deck, mpv targets 900 s, 48 MiB forward and 16 MiB back. Files ≤48 MiB
also retain original blocks in RAM. Only Jellyfin without a strong ETag
raises both forward and block limits to 96 MiB for files in (48, 96] MiB.
Uncached seeks need network access. Probes skip buffering.

Import and Reconnect check [cache](analysis-cache.md) after login and file access.
Keys use account, address, size and timestamps, plus SMB file ID or SSH host key.
FTP needs MDTM and verifies RETR. Missing stamps bypass fast reuse.
[Headers](../../../crates/resolibre-audio/src/metadata/network.rs) use 4 MiB/8 s.
[Analysis](library-analysis.md) misses use one temporary copy (512 MiB/120 s).
Cancel stops both. Playback streams independently.

## Key Files

Desktop uses `src/picker/music.rs`, `music/history.rs` and `ui/music-picker.slint`.
In `crates/resolibre-audio/src`, `session/worker.rs` binds logins to occurrences.
Under `network/`, `browse.rs` scopes credentials and validates listings.
`mod.rs`, `buffer.rs`, `reader.py` and `windows.rs` bound reads. `stream.rs`
registers one fixed URI. Its boxed owner outlives native teardown.

## Tests

[Loopback suite](../../../tools/check_network_playback.py), [encrypted share](../../../tools/check_encrypted_share.py),
[adapter tests](../../../crates/resolibre-audio/src/network/tests.rs) and [UI](../../../apps/desktop/src/ui_tests.rs).

## Edge Cases

Linux readers use C locale and Python UTF-8 mode (256 MiB address limit).
List in 12 s. Scan ≤128 names/page (20 s/page, 10 min total).
Depth ≤32, ≤200,000 entries, ≤64 MiB of relative paths.
Stopping or failing preserves Library (50,000 tracks, 32 MiB of paths).
Skip reported links, special files and unsupported names. Do not rely on FTP
to report server-side links. Reject embedded login, traversal and escapes.

Reads ≤64 KiB. Six-second opens and replies, 12 s for SMB playback reads.
SMB retries once per block, twice per stream, at the same offset only for
matching file ID, size and timestamps. Stop interrupts
stalls. Only known EOF ends a track.

## Related Docs

[Runtime setup and evidence](../../testing/smb-playback-validation.md),
[sources](../target/library-and-sources.md), [plan](../../plans/smb-playback-plan.md).
