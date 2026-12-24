# Mobile and paired controls

## Read When

Working on the mobile client, native audio bridge or desktop Devices window.

## Do Not Read For

Desktop NAS browsing, file transfer or internet routing.

## Current Behavior

React Native renders Player, Library, Jellyfin, EQ and Devices. Android’s
Media3 service owns local playback, audio focus, noisy-output pauses, notification
and media session independently of React. Scan reads up to 5,000 MediaStore
songs by title. Empty scans are silent. Library opens at the current song. Search keeps queue indexes. Hold to select,
then analyze or remove. Rescan refreshes local rows and keeps Jellyfin. Controls and source
position persist privately. Analysis results last for the current scan.

Player sizes a square cover around the controls and uses a blurred copy behind
them. Missing art uses the bundled forest. Shuffle and repeat flank playback.
Trim, Mix and Fade share a labelled row. Android reads one current MediaStore
source off the UI thread through Media3. The portable codec policy controls
the Lossless badge. It describes encoding only. Native FLAC depth requires
a matching 42-byte STREAMINFO prefix. Rate, channels and lossy bitrate appear
when available. Stale reads are discarded.

The PCM adapter uses ten peaking sections and preamp on signed 16-bit streams
up to eight channels. Centers at or above Nyquist bypass. The service uses
squared app volume. A worker reads original descriptors with Symphonia for
portable rhythm and edge analysis. It prioritizes the current song and actual
successor. Local or paired selection of an unmeasured song interrupts an
unrelated decode between packets. The worker resumes with the latest selection
and retains queued analysis requests. Player shows available BPM for both tracks during overlap. The
phone produces no spectrogram. Limits are 128 MiB, 15 minutes of audio and a 30-second decode
budget checked between packets. Playback can work without a report.

TRIM clips measured boundaries. FADE applies both ramps. MIX uses the shared
fallback duration with complementary gains and promotes a second Media3 decoder.
No phase, pitch or beat-sync claim. Large queue transitions and focus changes
need hardware profiling. [Jellyfin](jellyfin.md) works on Android directly and via the paired desktop. See `mobile-jellyfin`.

The desktop announces on a private LAN at startup, even before pairing.
**Discovery off** persists across restarts. A locked vault defaults to hidden.
Open **Devices** on Android and grant local network access when prompted.
Wi-Fi takes priority over Ethernet and the receiver follows address changes.
No automatic firewall edits.

While available, each player announces its role and short label every two
seconds to the private IPv4 subnet. **Suggested** lists up to 16 opposite-role
peers. Hints expire after ten seconds. **+** adds up to eight private or loopback
addresses for this run, including when broadcast is filtered. Tap a row to pair.
For USB use ADB reverse tcp:43187 tcp:43187 and forward tcp:43188 tcp:43188 on
the chosen device, then add 127.0.0.1. USB remains available with discovery off.

Either player can initiate. On first use, compare the code and confirm on
both screens within 60 seconds. Each installation remembers up to eight
verified peers in OS-protected storage. A new session skips the prompt only
when both recognize the authenticated keys. Names and IPs grant no access.
After restart or link loss the last caller retries automatically, including
with Devices closed. The receiver resumes listening. A saved LAN route
restores phone discovery. A USB route still needs its ADB tunnel. Older installs
need one manual connection to save a route. The previous playback choice
returns only after the same authenticated peer supplies fresh state.
Disconnect stops retries but keeps trust. Discovery off stops LAN retries.
**Forget device** disconnects and removes the current peer. **Forget all**
clears local pins while disconnected. Storage errors appear in Devices.

Protocol v4 sends 48 rows per page and a 512 × 512 RGB cover in chunks.
Paired titles show ` / ` as ` ∕ `. Other path separators hide the label.
Android blurs a copy of the full cover.
Both players need v4. Volume drags throttle updates and send the final
value on release. The seek bar previews the time and sends one command
on release. Android keeps both sliders at their requested values until
the player catches up or two seconds elapse.
Queue selection, transport, app volume, EQ bands, shuffle, repeat, trim,
fade and mix route to the selected player. The receiver owns its settings
and audio. Import, analysis and destructive edits stay local. Desktop OS
controls continue to address the desktop session. No audio, source URLs,
credentials or search indexes cross the link.

## Key Files

- [UI](../../../apps/mobile/App.tsx), [bridge](../../../apps/mobile/src/api.ts)
  and [service](../../../apps/mobile/android/app/src/main/java/com/resolibre/Playback.kt).
- [Player](../../../apps/mobile/src/Transport.tsx),
  [format reader](../../../apps/mobile/android/app/src/main/java/com/resolibre/StreamInfo.kt)
  and [codec mapping](../../../crates/resolibre-mobile/src/stream.rs).
- [DSP and JNI](../../../crates/resolibre-mobile/src/lib.rs),
  [LAN](../../../crates/resolibre-link/src/lib.rs),
  [discovery](../../../crates/resolibre-link/src/discovery.rs),
  [pairing](../../../crates/resolibre-link/src/endpoint.rs),
  [trust](../../../crates/resolibre-link/src/trust.rs),
  [desktop vault](../../../apps/desktop/src/devices/vault.rs),
  [Android vault](../../../apps/mobile/android/app/src/main/java/com/resolibre/DeviceVault.kt),
  [desktop](../../../apps/desktop/src/devices.rs) and
  [projection](../../../apps/desktop/src/devices/projection.rs).
- [System controls](mobile-system-media.md) follow Devices. iOS controls
  a PC only. The Xcode build remains unverified.

## Tests

On Linux install Rust targets x86_64-linux-android and aarch64-linux-android,
Node 22.11+ (Node 26 tested), JDK 25, Android SDK 37 with build tools 37.0.0,
NDK 28.2.13676358 and CMake. Set ANDROID_HOME. From apps/mobile run npm ci,
npm run check and npm test. From android run bash gradlew :app:assembleDebug.
Gradle runs build-native.sh and bundles JS. The APK in
app/build/outputs/apk/debug runs offline without Metro. The debug key is local.

Run cargo test -p resolibre-mobile -p resolibre-link.
On Linux [check_device_discovery.sh](../../../tools/check_device_discovery.sh)
checks both roles in private namespaces using iproute2 and unshare. With the APK installed
on a disposable unlocked API 35 English AVD named Reso, use
python3 tools/check_android.py --serial emulator-5678 from the root with
the actual serial. Requires ffmpeg and adb. The journey grants audio access,
installs synthetic fixtures and changes test queue and EQ settings.

## Edge Cases

Missing permission leaves Devices usable. Unsupported files stay in the queue.
One active peer. Fresh sessions discard unsent commands. Unavailable storage
requires code comparison. No pairing codes are saved.
PC receives UDP and TCP on 43187. Android receives both on 43188. Manual IP
still needs TCP access on the selected subnet. Client isolation or firewalls can
block pairing. No cloud, casting or file transfer.

## Related Docs

[Validation](../../testing/mobile-validation.md), [transport decisions](../target/remote-control.md) and [audio](../target/audio-processing.md).
