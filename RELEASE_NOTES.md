# notion-river Release Notes

## Summary

Bug-fix and packaging release: removes the strict River version pin outside the Tumbleweed RPM, restores monitor layouts reliably after hotplug/standby, clips overflowing tiled windows to their frames, fixes interactive pointer resize completion and post-map sizing for Qt6/Telegram, and aligns tab bars flush with frame borders.

## Upgrading

<!-- Here goes notes on how to upgrade from previous versions, including config changes, removed or renamed bindings and actions, and required River versions -->

- **No River version pin required**: `notion-river` negotiates `river-window-management-v1` dynamically and works with any River 0.4.0+ release (including 0.4.x and 0.5.x such as Arch's River 0.5.2). Source builds, the `.deb`, and the `.tar.gz` archive do not need the `vendor/river` submodule; the `.deb` metadata now reflects River 0.4.0+ instead of pinning 0.5.1. The openSUSE Tumbleweed `.rpm` continues to bundle a patched River build because Tumbleweed's official repositories do not package River.

## New Features

<!-- Here goes the main new features and examples or instructions on how to use them -->

## Bug Fixes

<!-- Here goes notable bug fixes that are worth a special mention or explanation -->

- A monitor that drops off and comes back (standby, input switch, cable or
  dock hiccup) gets its saved layout again. Before, notion-river mistook
  River switching the returning monitor on for a manual change and dropped
  the restore, so it stayed at River's defaults: no rotation, scale 1,
  placed to the right of the others.
- Tiled windows without explicit fixed dimensions are now clipped to their frame
  via `set_content_clip_box`, so windows whose minimum size exceeds a narrowed
  split (such as Chromium/Vivaldi) no longer overflow onto neighboring frames or
  adjacent monitors.
- Interactive pointer resizing now notifies every affected window across the
  split (`inform_resize_start`/`inform_resize_end`), applies the final delta
  arriving with release, and re-proposes the authoritative final dimensions on
  release so clients do not stay stuck with stale resize geometry.
- Tiled windows now receive `xdg_toplevel.configure_bounds` matching their frame
  size once mapped (cleared on floating/fullscreen), and windows that initially
  map far from their proposed frame dimensions (such as Qt6/Telegram clamping to
  the primary output before entering a secondary monitor) automatically receive
  a post-map configure so they expand to fill their frame.
- Tab bar decorations now sit at `(-border_width, -TAB_BAR_HEIGHT - border_width)`
  flush with the frame's top-left corner and outer left/right borders (above the
  top border), instead of shifting down and right by one border width onto the
  adjacent frame or monitor.
