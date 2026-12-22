# Network playback and Library imports

## Read When

Use the `network-playback` profile for Linux and Windows SMB, FTP and FTPS.

## Do Not Read For

[Mounted volumes](local-file-import.md), catalog indexing, playlists or editing.

## Current Behavior

Use **Library → Network…** beside Open in the bottom bar. Enter a share or
folder and press Browse. Double-click or select and press Open to enter a folder
or preview a file. Up stops at the share or FTP root. Drag a row into the queue
below, select Add, or choose Import folder to include subfolders. An empty
Library adds directly. Otherwise choose Add, Replace or cancel. Replace stops
playback. Neither action downloads music. The player menu and Play file in
Library also accept a full file address for temporary playback.

| Example | Access |
| --- | --- |
| `smb://nas/music/Album/` | SMB2/3 guest with blank fields, or signed account login including `DOMAIN\user` |
| `smb3://nas/music/song.wav` | Require an account and SMB3 encryption |
| `ftp://server:2121/music/` | Anonymous plaintext only |
| `ftps://server/music/song.flac` | Explicit TLS on port 21 by default, verified certificate and protected data channel |

Use literal spaces and Unicode with DNS or IPv4. Enter credentials separately.
Ordinary signing does not require encryption. Use guest SMB and anonymous FTP
only on trusted networks. FTP servers need passive binary reads, SIZE, REST
for seeking and MLSD for browsing. No SFTP, implicit FTPS or share discovery.

Imported addresses persist in the local [session](session-persistence.md).
Accounts and passwords stay in memory. After restart browse the same folder
and choose Reconnect to authorize matching descendants, then play. Restore
never contacts the server. Current logins for other accounts are preserved.
Queue navigation, pause, seek, EQ and volume use the same session. Temporary
previews leave the queue intact and stop without advancing it. Imported tracks
follow normal queue order. OS metadata is private during network playback.
Local analysis, MIX, scan and edge processing do not read remote tracks.

## Key Files

- [Drawer](../../../apps/desktop/ui/components/network-browser.slint) and [controller](../../../apps/desktop/src/presentation/browser.rs) share the local drop decision.
- [Session](../../../crates/resolibre-audio/src/session/worker.rs) binds logins to occurrence IDs.
- [Browser](../../../crates/resolibre-audio/src/network/browse.rs) validates listing data and scopes credentials.
- [Adapter](../../../crates/resolibre-audio/src/network/mod.rs), [reader](../../../crates/resolibre-audio/src/network/reader.py) and [Windows pipes](../../../crates/resolibre-audio/src/network/windows.rs) own bounded I/O.
- [Stream callbacks](../../../crates/resolibre-audio/src/network/stream.rs) register one fixed URI. The boxed owner outlives native teardown.

## Tests

[Loopback suite](../../../tools/check_network_playback.py), [encrypted share](../../../tools/check_encrypted_share.py),
[adapter tests](../../../crates/resolibre-audio/src/network/tests.rs) and [UI](../../../apps/desktop/src/ui_tests.rs).

## Edge Cases

One browser job beside playback. Cancel discards stale results. A listing
has 12 seconds and recursive expansion 45 seconds. Limits are depth 32,
16,384 entries, 8 MiB cumulative relative paths and 1,024 selected files
or 1 MiB of addresses. Failure never replaces a queue. Links reported as
such, special files and unsupported names are skipped. Do not rely on FTP
to report server-side links. Reject embedded login, traversal and escapes.

Playback uses one outstanding absolute read up to 64 KiB with six-second
open and response deadlines. Only a known end offset yields EOF. Stop
interrupts the reader independently of stalled server work.

## Related Docs

[Runtime setup and evidence](../../testing/smb-playback-validation.md),
[sources](../target/library-and-sources.md), [plan](../../plans/smb-playback-plan.md).
