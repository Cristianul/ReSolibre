# Mobile media sessions

## Read When

Use the mobile-system-media profile for Library positioning, media notifications
or routing system commands to a verified computer.

## Do Not Read For

Desktop tray actions, LAN authentication or local audio decoding.

## Current Behavior

The mobile service owns the destination. Selecting a PC in Devices changes
Player, Library, EQ and native controls together. Connecting alone leaves
an existing local selection intact. Each command carries a session and track
revision. A disconnected remote becomes idle until restored or switched.
No audio crosses the link.

Library centers the current queue occurrence when opened. It waits for the
row and viewport, finishes centering at remote page boundaries and yields
to scrolling, search or selection. The list uses fixed heights scaled for
the system font. A long queue can take time to reach a distant occurrence.

Android keeps one Media3 session. Selecting a computer switches it to a
remote SimpleBasePlayer with current metadata, cover and source clock.
Skip controls require a multi-track queue. A known positive seekable
duration enables scrubbing. Notification commands bypass the React timer.
Selecting This phone switches back to ExoPlayer. The system chooses which
session receives untargeted hardware media keys.

The iOS implementation is a controller only. The native bridge uses the
same Rust endpoint with Keychain storage, a bounded RGB cover and a blank
local catalog. It registers Now Playing metadata and transport commands.
[Apple requires actual playback for remote events](https://developer.apple.com/documentation/mediaplayer/handling-external-player-events-notifications).
The controller does not fake audio to win that role. After explicit selection,
notification permission allows a passive background notification with previous,
play/pause and next actions. Its single-use ticket expires on track change,
foreground return or disconnect. A suspended app may lose the LAN connection.
Native Apple behavior has not been validated on hardware.

## Key Files

- [Selection and requests](../../../crates/resolibre-mobile/src/devices.rs)
  and [Library](../../../apps/mobile/src/Library.tsx).
- [RemotePlayer](../../../apps/mobile/android/app/src/main/java/com/resolibre/RemotePlayer.kt)
  and [Playback service](../../../apps/mobile/android/app/src/main/java/com/resolibre/Playback.kt).
- [iOS bridge](../../../apps/mobile/ios/ReSolibre/Playback.m),
  [controls](../../../apps/mobile/ios/ReSolibre/RemoteControls.m),
  [C interface](../../../crates/resolibre-mobile/src/ios.rs) and
  [Xcode build step](../../../apps/mobile/ios/build-link.sh).

## Tests

Run npm test and npm run check in apps/mobile. From the repository root,
run cargo test -p resolibre-mobile -p resolibre-link and on Linux
bash tools/check_device_discovery.sh for the isolated iOS controller boundary.
With a debug APK on a disposable English API 35 Reso emulator, run
python3 tools/check_android_remote.py --serial emulator-5678 with its real serial.
The harness checks the System UI notification, commands received by a synthetic
Rust peer, row 1234 of 1450 and return to the phone. It needs ADB port 43188
free and uses temporary pairing. The phone journey uses tools/check_android.py.

On macOS install the Rust targets for the intended devices, run npm ci and
pod install in ios, then build the generated workspace in Xcode. The build
script targets aarch64-apple-ios, aarch64-apple-ios-sim or x86_64-apple-ios.
The Rust archives cross-compiled on Linux. Xcode, signing, local network
permissions, card availability and suspension still need an Apple device.

## Edge Cases

Test a rejected command, a replaced session, missing cover, no duration,
duplicate titles, manual scrolling during loading and loss of connectivity.
On iOS test manual IP if LAN announcements are filtered. A denied notification
permission must leave in-app playback controls usable.

## Related Docs

[Mobile and LAN](mobile.md) · [Desktop session](system-media.md)
