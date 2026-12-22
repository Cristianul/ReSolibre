# Focused controls and window validation

Use profile `desktop-control-validation`; read the
[shortcut behavior](../architecture/features/keyboard-shortcuts.md) for the approved mapping.

## Evidence, 2026-11-06

Workspace/all-target tests passed: 323 tests, 49 opt-in/environment cases excluded.
Python build checks passed (11 tests, one platform skip); formatting/docs checks
and Clippy passed with the pre-existing Unix picker `unused_mut` warning allowed.
Four isolated KWin cases passed: group minimize/restore, foreign-application
activation, click raising and task-switcher identity. Native group dragging at
1x/2x, Library remapping at 1x/2x and Library previews on X11 1x/2x and Wayland
also passed. Generated sources/private profiles were used.

The 30-minute generated-file Analysis journey exceeds its existing 12-second
limit at 1x/2x. The same failure was reproduced from unmodified `827df2b` in a
temporary source copy (stage 4 at 1x, stage 3 at 2x); these two native cases are
not passing acceptance. No timeout was increased to hide this gap. Current
Windows native keyboard/WM and physical IME/device checks were not run here.
