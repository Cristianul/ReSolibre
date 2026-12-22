# Local files and folders

## Read When

Changing the music picker, drops, folder expansion or import lifecycle.
Use [desktop](../desktop-project-map.md) and [core](../core-project-map.md) rules.

## Do Not Read For

Direct URLs, metadata or saved playlists.

## Current Behavior

**Open** or **Ctrl+O** opens the 600×364 music explorer directly. Locations
lists local and mounted folders, including SMB and SFTP. Enter an absolute
path and press Enter or Go, or double-click a folder. **Network** opens
[remote access](network-playback.md) in the same window.

Open appends the displayed folder or a typed local folder recursively
and queues analysis without interrupting playback. Ctrl/Shift select files
to open and play. Add offers the drop decision. Scans show track count and
elapsed seconds. Stop scan keeps the folder open. Cancel closes the picker.

Drop local files/folders on Player or Library. Native per-file events form one
bounded batch after 100 ms without another drop. A worker recursively expands
folders; roots retain drop order, children use lexical path order. The shared
chooser/scan list comes from `resolibre_audio::media_formats`: audio and video
containers, including MP4/M4A, MKV and WebM. Only audio plays. Extensions select
candidates; decoding validates content. Unrelated files are ignored silently.

For a nonempty queue, the receiving window shows Add / Replace:
- Add appends without changing current audio.
- Replace atomically installs the batch, stops audio and selects its first entry.
- Escape or an outside click cancels. A repeated choice has no effect.
- An empty queue adds directly, without prompting or autoplay.

The menu is clamped inside its window near the last native pointer position
(fallback near the header). Hiding Library cancels its menu; a scan finishing
after it is hidden presents the choice in Player. Playback controls remain live
during scanning. Open waits while a drop is pending; additional drops while
scanning/choosing are rejected with feedback. Startup restore precedes imports.
Close cancels scanning, requests audio shutdown and polls cleanup before exiting.

Replacement retains volume, EQ, Shuffle and Repeat, resets traversal/timing and never reuses occurrence
IDs. Invalid/oversized replacement preserves the existing queue/audio.
Session persistence saves the resulting queue through its existing owner.

## Key Files

- `picker/{music,places}.rs`, `picker/music/folder.rs`, `ui/music-picker.slint`: explorer.
- `apps/desktop/src/file_import.rs`: bounded inbox, worker ownership and native listener.
- `file_import/scan.rs`: bounded listing and read-only expansion; `tests.rs`, `native_tests.rs`: checks.
- `crates/resolibre-audio/src/media_formats.rs`: shared candidates and native allowlist.
- `presentation.rs`: confirmed session/menu state; `playlist_window.rs`: second host.
- `ui/components/import-menu.slint`: shared contextual decision surface.
- `crates/resolibre-core/src/queue.rs`: atomic replacement and occurrence identity.
- `crates/resolibre-audio/src/session/`: command validation and stopped replacement.

## Tests

Picker checks cover navigation, current-folder import, file selection, mounts,
cancellation and unavailable paths.

Compiled UI checks cover empty/Add/Replace/cancel, duplicate choices, stale IDs,
playback preservation and both hosts. Scanner checks cover order, Unicode/case,
symlinks, unsupported/missing/relative paths, cancellation and limits.
Core/audio tests cover atomic rejection, modes/settings and fresh IDs.
`tools/check_window_snap.py` includes real XDND selection delivery to owned X11
windows, multi-file/folder batches and a menu capture, alongside snap regressions.
It uses private display/profile state and generated WAV fixtures, never global input.
Executed results: [validation](../../testing/local-file-import-validation.md).

## Edge Cases

Queue including prior tracks: 50,000 files, 32 MiB of paths, 4096 bytes each.
Stop at 200,000 entries, 64 MiB of paths, depth 32 or ten minutes (checked
between calls). Unreadable entries fail the batch. Skip links, special and
unsupported files. Empty drops are silent. Open reports empty folders.
No URL/playlist expansion or music writes.

One worker per scan or chooser. Filesystem calls cannot be forcibly interrupted;
close waits for an in-flight call. Concurrent filesystem changes can invalidate
results before playback. No decoder or metadata work runs during expansion.
Errors omit private paths and OS diagnostics. Network mode accepts bare hosts.

The pinned winit backend delivers drops on X11/XWayland (normal startup), not
native Wayland. Open remains available with `--native-display`. Physical Dolphin
dragging, alternate window managers and sustained resource measurements remain
manual acceptance; protocol tests do not claim them.

## Related Docs

[Import target](../target/local-file-import.md), [local player](local-desktop-player.md), [order](queue-playback-order.md),
[Library](detachable-playlist.md), [restore](session-persistence.md).

Native contracts: [winit events](https://docs.rs/winit/0.30.13/winit/event/enum.WindowEvent.html),
[Slint event hook](https://docs.slint.dev/latest/docs/rust/i_slint_backend_winit/trait.WinitWindowAccessor).
