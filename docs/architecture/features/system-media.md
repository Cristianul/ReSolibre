# System media controls

## Read When

Use the `system-media` profile for native media, tray visibility, metadata
privacy, timeline updates or hardware transport integration.

## Do Not Read For

[Focused keys](keyboard-shortcuts.md), LAN remotes, global shortcuts or
operating-system audio output selection.

## Current Behavior

Launching again shows the existing player and requested Library without
changing playback. Before UI or audio starts, Linux claims a profile-specific
abstract Unix socket and checks peer UID. Windows uses a session-local event.
Only a show signal is accepted. Picker helpers bypass this check.

After startup one desktop bridge publishes the displayed session. Linux
exposes MPRIS Player on the session bus and a StatusNotifierItem where a
watcher accepts it. Windows binds SMTC and a three-button thumbnail toolbar
to the main HWND and adds a notification icon. Hardware keys, Bluetooth,
lock-screen presentation and which application receives events depend on
the OS, shell, user settings and devices.

Play, Pause, Stop, Next, Previous, Shuffle, Repeat and seek use existing
session policy. MPRIS also offers PlayPause, app volume and Raise. Remote
Quit and OpenUri are unsupported. No external URL, network service, keyboard
hook or media write is required. Up to 32 requests wait for the UI, which
consumes at most eight per tick. The output mailbox keeps one latest view.
Clock updates normally wait 250 ms. Control changes publish promptly.

The application menu has two saved settings, initially enabled.

- **Close to tray** keeps playback running on X with an available tray.
  Minimize keeps normal taskbar behavior. Primary tray activation toggles
  the player and restores Library when requested. A missing tray makes X
  exit. Loss of the watcher restores a hidden window. Exit from either
  menu always requests normal cleanup and session persistence.
- **Share media details** allows title, artist, album and the validated
  thumbnail on system surfaces, including other same-session clients.
  Turning it off retains transport, opaque identity and timing. It cannot
  revoke copies already made by clients. Source paths and search strings
  are excluded. Untagged titles use ReSolibre. Linux uses one private
  temporary PNG, removed on replacement or orderly teardown. Windows uses
  an in-memory stream.

## Key Files

- `apps/desktop/src/instance.rs` owns single-instance activation.
- `apps/desktop/src/media/mod.rs` owns projection, dispatch and visibility.
- `media/linux/` and `media/windows/` implement the platform integrations.
- `crates/resolibre-audio/src/session/worker.rs` checks absolute play intent,
  generation, occurrence and time. Metadata follows current and MIX covers.
- `interface_state.rs` and `session_store/format.rs` own preference persistence.

## Tests

Run `cargo test --workspace --all-targets --locked`. The Linux bus suite
requires dbus-run-session and timeout. It exercises real D-Bus clients,
a private watcher, invalid requests, overload, collisions and art revocation.
Instance tests cover racing launches, profile isolation, restart and a stalled
Linux listener. The native journey verifies relaunch from the tray while paused.
Run the native Linux journey with generated audio and a virtual compositor:

```sh
RESOUL_WINDOW_CASE=media::tests::bus::native_media_journey python3 tools/check_window_snap.py
```

On Windows, run `cargo test -p resolibre-desktop native_windows_media -- --ignored`
with Explorer and the media service. Check removal, thumbnail controls, Explorer
restart, hide/restore, repeated commands, privacy and shutdown on a real
desktop. Separately test physical media keys, headset, competing players
and lock-screen preferences on each supported desktop.

### Verification on 2026-12-22

The isolated KWin test passed on XWayland and Wayland. A private watcher
registered the tray, X hid both windows while generated audio continued on
the null sink, a real MPRIS client paused it, activation restored the pair
and watcher loss restored them again. The generated source was unchanged.
The application menu journey passed at 1× and 2×. The isolated MPRIS case
passed 25 consecutive launches after waiting for bus name ownership before
constructing the caching client. Windows desktop code and tests passed
cross-target checking for x86_64-pc-windows-gnu. Native Windows execution,
physical controls and lock-screen visibility remain unverified.

The final Linux workspace run with `MALLOC_MMAP_THRESHOLD_=131072` (the
desktop allocator threshold) passed 327 tests with 51 opt-in cases ignored.
Other runs had intermittent native TRIM/FADE, MIX and live-scrub failures.
The scrub test timed out waiting for MIX readiness even in a serial run,
then passed three times alone. These observations do not establish a cause.

## Edge Cases

Repeated Play/Pause requests are absolute. Seek checks both generation and
displayed occurrence, including during MIX. A stale absolute seek is ignored.
A negative relative overshoot seeks to zero and forward overshoot advances.
Bus failure leaves local playback usable. A forced process kill can leave
an orphaned temporary image. No controller can open arbitrary source paths.

## Related Docs

[Session persistence](session-persistence.md), [MIX](dj-mix.md),
[interface target](../target/interface-and-themes.md).
