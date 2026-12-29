# Jellyfin music

## Read When

Use the `jellyfin` profile for desktop Jellyfin login, browsing, import and playback.

## Do Not Read For

[SMB and file protocols](network-playback.md), server setup or playlist synchronization.

## Current Behavior

**Open music → Jellyfin** below **Network** restores only Jellyfin locations.
Choose transport, DNS name or IPv4, port, account and password.
Blank ports default to HTTPS 443 or HTTP 80. Enter 1–65535 or use `host:port`. Editing Port
replaces an inline port and clears the password. Pasted web origins must
match the selected transport. Omit proxy subpaths and the web interface path.

Connect opens Albums. Switch views via the selector. Artists opens discographies,
albums open songs. Desktop names support outline emoji. Search queries the server
for artists, albums and tracks in the selected view. Favorites and Recently Added
use server filters and order. Audio playlists preserve order and repeats.

**Add to Library** walks the current query from page one, expanding artists,
albums and playlists in order. **Add** selects one song. No local playlist is
created. Changed totals, failed pages or cancellation discard the batch.
Nonempty Libraries offer Add or Replace all. Add keeps existing positions.
Both keep one row per server, account and song ID. Play immediately reuses
or adds only the tapped song. Library holds up to 50,000 rows on desktop
and 5,000 on Android. Imports are bounded to five minutes plus the outstanding
request. No service edits. System media stays private.

| Address | Transport |
| --- | --- |
| `jellyfin://media.example.org:443/` | Verified HTTPS, default 443 |
| `jellyfin+http://192.168.1.20:80/` | HTTP, default 80, private LAN or loopback only. |

New connections save an explicit port. Older saved addresses without a port
retain 8920 for HTTPS or 8096 for HTTP and require password reentry.
Explicit ports are unchanged. Old folder logins also prompt again before
browsing account-wide music views. Resume checks the saved library against
the currently accessible views.

HTTP exposes passwords, session tokens and audio to the network. Use only on
a trusted LAN. No downgrade or redirects. Each Connect obtains a new device
session. Readers share its token in memory. Server sessions may outlive the
player. Forget removes local saved credentials, without revoking server devices.
The existing OS password store separates profiles, transports, hosts, ports
and accounts. Restore stays offline. Reconnect after session expiry.

### Mobile

[Library → Jellyfin](../../../apps/mobile/src/Jellyfin.tsx) follows Devices.
HTTPS is the default. Username and password support Android Autofill
for Kekkagi. Returning from the address refreshes suggestions. The [service](../../../apps/mobile/android/app/src/main/java/com/resolibre/Jellyfin.kt)
keeps songs until disconnect. Analysis uses an unlinked copy
(128 MiB, 15 minutes). BPM, TRIM and MIX follow local rules.

A paired phone triggers saved PC login once per launch. Otherwise sign in on PC. Closing keeps the
[page](../../../crates/resolibre-link/src/service.rs) shared.
Reopen Jellyfin to resume. Change server or Exit ends sharing.
Confirm imports on PC. Up to 12 libraries. Use matching builds.
Tap the heading for sections, libraries and Reload. The lens opens search. **+ Library** adds all pages. Lists omit covers. iOS controls only.

## Key Files

- [Transport chooser](../../../apps/desktop/ui/components/network-browser.slint)
  and [explorer](../../../apps/desktop/src/picker/music.rs).
- [Service window](../../../apps/desktop/ui/music-service.slint) and
  [navigation](../../../apps/desktop/src/picker/music/service.rs).
- [Typed queries](../../../crates/resolibre-audio/src/network/catalog.rs),
  [Directory](../../../crates/resolibre-audio/src/network/browse.rs) and
  [service reader](../../../crates/resolibre-audio/src/network/jellyfin.py).

## Tests

Run Cargo network and picker tests. In the [network environment](../../testing/smb-playback-validation.md)
run `.local/network/env/bin/python tools/check_jellyfin.py` for HTTP/S, UI,
album batching, large Unicode pages, memory errors, retries, seeks and recovery. Real servers and Windows remain unverified.

Run `JellyfinAutofillTest` on Reso. With the debug APK run
`tools/check_jellyfin_android.py emulator-5572` for login, Library, BPM and MIX. Run `python3 tools/check_android_remote.py --serial emulator-5572`
with a synthetic desktop. Use the Reso serial.

## Edge Cases

Requires an origin-root API, music views, supported containers and static
original streams with byte ranges and known lengths. No transcoding, progress
reporting or writes to music. Pages request 12 items, imports 100. Desktop groups
up to 32 albums, falling back to individual queries. It retries transient page
failures twice and shrinks oversized pages (2 MiB JSON cap). Metadata precedes
optional PNGs (256 KiB, 160 px). Navigation cancels imports and images.
Desktop cache and MIX tempo matching need strong ETags. Analysis and crossfades
also work without one. TRIM/FADE needs a matching strong ETag for separate
copies or a full playback buffer (48 MiB, 96 MiB without a strong ETag).
Changed sizes or validators fail network seeks.

## Related Docs

[Network limits and recovery](network-playback.md), [sources](../target/library-and-sources.md).
