# Mobile player

Follow the root rules and [mobile map](../../docs/architecture/features/mobile.md).
Use [crate rules](../../crates/AGENTS.md) for native Rust work.

- Keep portable screens and typed intents in TypeScript. Use controlled inputs,
  shared style tokens and components, accessible names and responsive layouts.
  Keep native API calls in src/api.ts and storage with the playback owner.
- Android owns playback, MediaStore access and interruptions in the service.
  The UI can disappear during playback. Use the same typed Rust controls for LAN.
  No remote file paths, file writes, saved pairing codes or device volume changes.
- Use only a disposable named emulator and synthetic audio for automated journeys.
  Check both app startup without Metro and playback with the UI backgrounded.
  Verify gesture, small-layout, negative, stale, permission and privacy cases.
- Keep generated native libraries, caches, signing keys and APKs out of Git.
  Report platform gaps explicitly, including any unverified iOS build.
