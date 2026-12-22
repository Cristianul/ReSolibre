# Focused keyboard shortcuts

## Read When

Changing application key mappings, editor isolation or keyboard dispatch.
Use the `desktop-shortcuts` reading profile.

## Do Not Read For

Global/media keys, OS hotkey registration, playback algorithms or catalog design.

## Current Behavior

Player, Library, Themes and Analysis share one shortcut map. Native window input
limits shortcuts to the focused application; no global keyboard hook is installed.
Commands reuse button callbacks and the typed session API. Keyboard Previous has
the same restart-then-previous behavior as its button, including MIX display focus.

| Key | Action |
| --- | --- |
| Space | Play/pause |
| Ctrl+F | Show Library and focus its existing Search editor; retain the query |
| Right / Left | Seek forward/backward five seconds on the displayed track |
| Ctrl+Right / Ctrl+Left | Next / Previous |
| + / - | Increase/decrease app volume five percentage points, clamped to 0–100 |
| 0 | Mute; press again to restore the remembered level |
| S / R | Toggle Shuffle / cycle Repeat Off, All, One |
| T / F / M | Toggle TRIM / cycle FADE / toggle MIX, as on the buttons |
| Ctrl+E | Show/hide EQ |
| Ctrl+Shift+E | Enable/bypass EQ |
| Ctrl+L | Show/hide Library |
| Ctrl+O | Open the music explorer |
| A | Reanalyze the selected Library occurrence; otherwise reanalyze current |

Holding seek/volume keys repeats their action. Other held keys do not repeatedly
skip tracks or toggle settings. Plain typing, spaces, plus/minus and cursor/word
movement remain available inside Search; Ctrl+F can refocus it. Modal dialogs,
pickers, startup and shutdown suppress player shortcuts. Alt/Meta combinations
are not mapped. Top-row plus (including Shift where needed) and keypad plus use
the same logical character; unrelated modifiers are rejected.

Mute memory is session-only. Manual volume changes/glides supersede it; keyboard
volume input cancels a glide. The worker owns relative volume and mute state so
fast consecutive commands do not depend on a delayed presentation snapshot.
Relative seeks carry the current generation and share absolute-seek/MIX handling.
Analysis targets stable occurrence IDs and never selects or starts a track.

## Key Files

- `apps/desktop/ui/components/keyboard-shortcuts.slint`: sole map and capture policy.
- `apps/desktop/ui/player.slint`: dispatch to existing feature callbacks.
- `apps/desktop/src/{playlist_window,presentation}.rs`: Search/selection and session wiring.
- `crates/resolibre-audio/src/session/{mod,worker}.rs`: typed relative controls/mute.

## Tests

`keyboard_tests` dispatches compiled key events, exact modifiers, editor input,
modal/startup/shutdown suppression, hidden-Library Find and selection/fallback.
Session regressions cover accumulated/clamped volume, mute restoration/manual
supersession, paused relative seeks, stale generations and unchanged source bytes.
Existing transport/control, search, queue and MIX tests remain regressions.

## Edge Cases

Empty queues have no analysis/playback target. Unsupported/nonseekable or obsolete
requests cannot seek another generation. Search editing takes precedence over bare
player keys; Escape retains its existing editor/menu behavior. Native Windows
keyboard/layout and physical IME acceptance require their own host evidence.
No new dependencies, music writes, network activity or private-content logging.

## Related Docs

[Player](local-desktop-player.md), [Search](library-search.md),
[Library hosts](detachable-playlist.md), [test plan](../../testing/test-plan.md).
