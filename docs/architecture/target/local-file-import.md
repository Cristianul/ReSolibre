# Local file import target

One Library decision covers local, Network and Jellyfin imports. Offer Add or
Replace all after collection. An empty Library adds directly. Direct Jellyfin
Play reuses or adds one song without asking.

Add preserves playback for drops and folders. Opening selected files starts
playback on Add. Replace all stops and selects the first new occurrence.
Recursively expand folders in deterministic order
off UI/audio threads. Import audio/video candidates for audio-only playback;
silently ignore unrelated files/links and empty results. Failed/oversized batches
preserve the queue.

Allow up to 50,000 queued tracks, accepting higher memory use. Limit paths to
4096 bytes each and 32 MiB combined. Show progress and let users stop a folder
scan without losing their place. Keep failures visible and imports atomic.
Do not write music, decode metadata during discovery or expand playlists.

[Implementation and bounds](../features/local-file-import.md) describe the current
X11/XWayland path. Native Wayland delivery, catalog indexing and M3U are separate work.
