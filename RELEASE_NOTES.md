# notion-river Release Notes

## Summary

<!-- Here goes a general summary of what this release is about -->

## Upgrading

<!-- Here goes notes on how to upgrade from previous versions, including config changes, removed or renamed bindings and actions, and required River versions -->

## New Features

- **Native app fullscreen & cleaner CSD titlebars**: Apps such as browser video players, `mpv`, and games can now enter and exit fullscreen on their own (staying on their owning monitor while background tabs and hidden workspaces are prevented from hijacking fullscreen). Client-side decorated apps are now told that only fullscreen is supported, so unsupported maximize, minimize, and window-menu buttons are hidden instead of acting as dead buttons.
- **Resize floating windows**: Dragging a floating window with `Super+RMB` (or your configured leader + RMB) now resizes it from the nearest corner with a live `W × H` size pill, honoring the app's minimum and maximum size hints while keeping the opposite edges anchored. Floating apps with client-side decorations can also be moved by dragging their titlebar and resized by dragging their edges or corners.
- **Launchers & popups follow the focused monitor**: Layer-shell overlays that do not pin a specific monitor (such as launchers and notification daemons) now default to whichever monitor currently has focus.
- `notion-ctl subscribe-modifiers <name>` streams modifier press/release events as JSON lines (`state`, `type`, `key`) for individual modifiers or the configured `leader`/`secondary_leader`, beginning with the current state and releasing active modifiers on session lock. Accepts comma-separated lists and requires River's `river_xkb_bindings_v1` v3; failures are reported on stderr with exit status 1. An example Waybar overlay script is installed under `/usr/share/notion-river/examples/waybar/`.

## Bug Fixes

- **Interactive on-demand popups can receive keyboard input**: Clicking an on-demand panel widget or popup no longer loses keyboard focus immediately on the next manage cycle; focus stays with the popup while you type and returns smoothly when you hover back onto a window (with focus-follows-mouse), click a window/tab/frame, or run a navigation keybinding.
- **Reliable fullscreen exit & monitor disconnect handling**: Exiting fullscreen now restores tiled frame dimensions and floating window size/position immediately (including floating windows that started fullscreen without a prior size), and disconnecting a monitor cleanly exits fullscreen on any window that was fullscreen on it.
- **Moving a workspace between monitors shifts floating fullscreen restore positions**: Moving a workspace that contains a fullscreen floating window to another monitor now moves its saved restore position to the destination monitor as well.
