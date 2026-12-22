# Current architecture

Portable Rust core, SQLite cache, libmpv session and Slint UI. Workers own
read-only inputs. Local transport, EQ and queue restore work without autoplay.
Linux and Windows add [SMB/FTP browsing, imports and playback](features/network-playback.md). Catalog and playlists
remain planned. Device latency and hard cleanup deadlines remain unproven.

[Playback](features/local-playback.md), [UI](features/local-desktop-player.md),
[Windows](../development/windows-native.md), [live bars](features/live-spectrum.md).
