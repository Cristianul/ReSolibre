# Android prototype validation

Use the [mobile feature page](../architecture/features/mobile.md) for build
and clean-emulator test commands. These results cover a development build.

## Tested

- Android and an isolated Secret Service peer restored the remote player
  after either or both restarted. Disconnect kept the pin. Forget all
  removed it. The LAN fixture rejected a replacement with the same name
  and IP without a prompt or data, resumed the original pairing and
  rejected stale selection.

- A protocol v4 emulator run paired Android with the desktop command and
  snapshot code backed by a silent mpv session. A 200-second FLAC on an
  isolated SMB share supplied a 512 × 512 test cover. Android displayed
  the sharp foreground and blurred background. A paused seek to 100 s
  reported 99.81 s in the engine and 1:39 on screen (whole seconds).
  The released volume settled at 66 on both ends. During playback, dragging
  back to 33 s and forward to 146 s advanced to 35 s and 148 s respectively.

- Protocol v4 used an isolated Linux Secret Service and the Android emulator.
  Both restored verified identities after process restarts. Forgetting the
  device on Android required comparison again. Three volume swipes reversing
  direction ended at 50 on the Rust peer. Tests also cover a replacement
  installation with the same label and IP.

- Protocol v3 paired the Android emulator with a synthetic Rust desktop peer
  through a temporary ADB forward. A 512 × 512 gradient reached the player
  and blurred background. The peer received the phone cover, a drag from
  30 to 100 seconds and the TRIM toggle. The loopback suite also covers
  interrupted artwork and a seek during transfer.

- In isolated LAN tests the phone found a fresh PC with Devices closed.
  Restart restored the approved link and respected Discovery off.
  Linux also detected Ethernet after launch without clicks.
  The PC picker listed the simulated phone and opened code comparison.
  The emulator accepted a USB address and reported an unavailable peer.
  Physical Wi-Fi broadcast filtering remains unverified.

- Fedora host, Android 15 (API 35) x86-64 emulator with synthetic FLAC audio.
  The APK bundles Hermes and native x86-64 and arm64-v8a libraries. It starts
  without Metro. The installed package is debug signed.
- Refused audio permission, retried and scanned. Long-press selection, analysis,
  removal and rescan exercised. Checked the compact 320 dp layout with scrolling.
- Checked Player at 320 dp and 411 dp with synthetic audio. A FLAC showed
  Lossless, 24-bit, 44.1 kHz, stereo and 120 BPM. An MP3 with a different
  embedded cover showed 192 kbps, with no previous badge, depth or tempo.
  Both the artwork and background changed. The Shuffle control toggled
  and restored its previous state. A seek into the final section of a
  longer fixture showed 120 BPM and the incoming 100 BPM during MIX.
- Media3 reported PLAYING and PAUSED. Android displayed the media notification.
  The emulator used virtual output, with no listening or Bluetooth test.
- A 20 s click fixture measured 120 BPM. With TRIM, Android reported 15,650 ms
  buffered to the clipped end. Pause during overlap, resume in background and
  decoder handover reached the next item. No sample-level mix timing claim.
- The Rust EQ test measured each center at +6 dB, verified bypass, channel
  isolation and behavior at low sample rates. A separate steady-tone test
  checks rejection of nearly constant energy as tempo evidence.
- The Linux desktop used a temporary profile, isolated display and private
  audio sink. The Android emulator joined through its host alias. Codes matched.
  Starting the PC from Android produced nonzero captured PCM. A phone seek,
  volume change and pause updated the PC and the monitor returned to silence.
  The desktop selected, paused and adjusted EQ on the phone. Disconnect
  removed peer controls. No access to personal libraries or a real NAS.
- Rust loopback tests exercise both directions, wrong confirmation, pre-consent
  isolation, duplicate session attempts, stale actions, sequence mismatch,
  malformed controls, public addresses and revocation. Full approval expiry
  and physical LAN firewall behavior were not exercised.

- Protocol v2 used the isolated Linux desktop, temporary profile and API 35
  emulator with both ADB directions. A phone request was declined on PC.
  The PC initiated a new request and both screens showed the new matching code.
  Desktop Library projected ten phone tracks. Selecting the MP3 changed the
  cover, playback, bitrate and title on both screens. Returning to This PC
  restored the empty desktop queue. The phone then selected and paused a PC
  FLAC. The private sink went from nonzero PCM to silence. A larger import
  loaded 103 desktop rows on Android. A second phone-initiated session
  verified simultaneous opposite targets, shuffle, trim and mix changes,
  returning to the desktop and the disconnected state. Rust tests check
  catalog refresh during scanning and block stale actions. These tests use
  synthetic tracks and do not establish physical-device audio quality.

## Decisions for the next iteration

1. Profile remote Library loading and filtering with a full 50,000-track queue.
   Search currently matches rows received so far.
2. Prioritize a larger phone catalog and durable analysis cache, or beat-aligned
   MIX? The first mobile scan caps at 5,000 songs. MIX currently crossfades.
3. Test a real Android device for audio quality, lock-screen controls, battery
   and interruptions. [iOS controller](../architecture/features/mobile-system-media.md)
   still needs Xcode validation.
