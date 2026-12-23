# Network playback and Library imports

## Read When

Use the `network-playback` profile for Linux and Windows SMB, SFTP, FTP and FTPS.

## Do Not Read For

[Mounted volumes](local-file-import.md), catalog indexing, playlists or editing.

## Current Behavior

**Open → Network** accepts host or host/share (IPv4 defaults to SMB).
Connect lists shares or folders. Tab focuses password. Enter browses,
Up returns, Find filters. Open imports selected tracks or the selected/current
folder recursively, never a server. Open, Add and drag offer Add/Replace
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
Previews bypass MIX and TRIM/FADE. Hold-scan stays local. Library TRIM/FADE
uses the current analysis copy when file facts and audio stream match.

Import and Reconnect check [cache](analysis-cache.md) after login and file access.
Keys use account, address, size and timestamps, plus SMB file ID or SSH host key.
FTP needs MDTM and verifies RETR. Missing stamps bypass fast reuse.
[Headers](../../../crates/resolibre-audio/src/metadata/network.rs) use 4 MiB/8 s.
[Analysis](library-analysis.md) misses use one temporary copy (512 MiB/120 s).
Cancel stops both. Playback streams independently.

## Key Files

- [Explorer](../../../apps/desktop/src/picker/music.rs), [login](../../../apps/desktop/src/picker/music/history.rs) and [form](../../../apps/desktop/ui/music-picker.slint).
- [Session](../../../crates/resolibre-audio/src/session/worker.rs) binds logins to occurrence IDs.
- [Browser](../../../crates/resolibre-audio/src/network/browse.rs) validates listing data and scopes credentials.
- [Adapter](../../../crates/resolibre-audio/src/network/mod.rs), [reader](../../../crates/resolibre-audio/src/network/reader.py) and [Windows pipes](../../../crates/resolibre-audio/src/network/windows.rs) own bounded I/O.
- [Stream callbacks](../../../crates/resolibre-audio/src/network/stream.rs) register one fixed URI. The boxed owner outlives native teardown.

## Tests

[Loopback suite](../../../tools/check_network_playback.py), [encrypted share](../../../tools/check_encrypted_share.py),
[adapter tests](../../../crates/resolibre-audio/src/network/tests.rs) and [UI](../../../apps/desktop/src/ui_tests.rs).

## Edge Cases

List in 12 s. Scan in pages of ≤128 names (20 s/page, 10 min total).
Limit depth to 32, entries to 200,000 and relative paths to 64 MiB.
Stop scan or failure leaves Library intact (50,000 tracks, 32 MiB of paths).
Skip reported links, special files and unsupported names. Do not rely on FTP
to report server-side links. Reject embedded login, traversal and escapes.

Reads ≤64 KiB. Six-second opens and replies, 12 s for SMB playback reads.
A failed SMB read can reopen once per block, twice per stream. Resume the
same offset only for matching file ID, size and timestamps. Stop interrupts
stalls. Only known EOF ends a track.

## Related Docs

[Runtime setup and evidence](../../testing/smb-playback-validation.md),
[sources](../target/library-and-sources.md), [plan](../../plans/smb-playback-plan.md).
