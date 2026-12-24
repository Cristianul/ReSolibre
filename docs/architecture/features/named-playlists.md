# Desktop playlists

## Read When

Changing Library playlist storage, selection or playback. Use the named-playlists profile.

## Do Not Read For

Jellyfin server playlists, mobile UI or catalog indexing.

## Current Behavior

Library → Playlists → + New playlist creates a UTF-8 extended M3U file. Click Playlists again to close the dropdown. The header shows active names only. Files live under Playlists in the desktop profile. Folder accepts an existing absolute directory. Clear the path to restore the default. Changing location leaves previous files in place. Profile reset retains the lists.

Right-click a list in the Playlists dropdown to Lock or Unlock it. A padlock marks protected lists here and in Add to playlist. Locked lists still support playback and selection. ReSolibre prevents appending, removing references and deleting the file until unlocked. The lock travels with the file and applies inside ReSolibre. External editors can change it.

Delete asks for confirmation by name. It removes only the validated playlist file. Music and Library references stay intact. Deleting an active list reloads the other active lists in order or restores Library when none remain. This queue switch stops playback.

Right-click → Add to playlist checks exact saved references on a background worker. A check means all selected tracks are present. Clicking a checked list asks for confirmation before removing every matching occurrence from that file. Cancel leaves it untouched. A minus means partial membership. Partial and empty choices add only missing tracks in queue order. Invalid files are disabled. Repeated tracks already stored or shared across lists still play in order.

Check lists in playback order and choose Apply. Each occurrence gets a new ID, including repeats. Loading stops playback. Start with Play or double-click. Shuffle and repeat remain player settings. The temporary queue supports normal search, editing, analysis and Mix. Edits affect only that queue. Reapply to reload files. Clear, applying zero checks, importing music or restarting returns to the original Library. The desktop menu is hidden during control of another device.

## Key Files

- Desktop ui/components/playlist-menu.slint and src/presentation/playlists.rs own the menu and background jobs.
- presentation/playlists/files.rs validates and atomically saves files.
- Audio session/worker/playlists.rs switches queues and retains live connections.

## Tests

Desktop session_restore_tests, playlist_window/interaction_tests, profile_reset and playlist file tests cover ordered mixed playback references, restarts, dropdown dismissal, membership, confirmed removal, lock persistence, stale edits, deletion of active lists, source preservation, reset, invalid entries and custom locations.

## Edge Cases

Files start with `#EXTM3U` and `#RESOLIBRE:1`. A locked list has `#RESOLIBRE:LOCKED` immediately below the header. Scans read just the prefix for lock state. Whole-file actions check the displayed state, length and modification time and validate all references before committing. One absolute media path or validated network reference per line. Use a private folder because names and addresses are visible. No login or token is serialized. Missing tracks remain listed. Playlists share [Library labels](track-metadata.md) without embedding metadata. Offline network labels require an unambiguous matching Library reference. Network tracks reuse unambiguous exact live references or require reconnection. External players may only understand local paths. General third-party import, nested lists, relative paths and arbitrary URLs are unsupported.

Up to 128 lists and 4096 directory entries. Combined selections use the session limits of 50,000 occurrences and 32 MiB of paths.

## Related Docs

[Library](../target/library-and-playlists.md), [queue](playlist-interactions.md), [Jellyfin](jellyfin.md).
