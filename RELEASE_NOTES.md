# notion-river Release Notes

## Summary

<!-- Here goes a general summary of what this release is about -->

The bundled River compositor moves to v0.5.1 (keeping our blank-monitor retry fix) and is now built for the generic x86-64 baseline so the `.rpm` no longer crashes with "Illegal instruction" on non-AVX-512 CPUs. Binding settings (`active_profile`, `leader`, `secondary_leader`) can also now live in a `[bindings]` section anywhere in `config.toml`.

## Upgrading

<!-- Here goes notes on how to upgrade from previous versions, including config changes, removed or renamed bindings and actions, and required River versions -->

- The `.rpm` now ships River v0.5.1 (was v0.4.7), still with `patches/river/0001` applied. notion-river itself needs no changes and still runs on River 0.4.7.
- The `.deb` does not bundle River. Install River 0.5.1 (built with Zig 0.16) separately.

## New Features

<!-- Here goes the main new features and examples or instructions on how to use them -->

- Binding settings (`active_profile`, `leader`, and `secondary_leader`) can now live in a `[bindings]` section anywhere in `config.toml` instead of having to stay at the top level before the first `[section]`. Existing top-level keys continue to work as a fallback, but only before the first `[section]` as before: placed after one, they still belong to that section and are silently ignored. Move them into `[bindings]` to be safe.
- River v0.5.1 brings layer-shell surfaces (waybar, rofi) that are configured until they unmap, `configure_bounds` actually sent to windows, and keyboard modifiers sent to the window under the pointer (Ctrl+scroll zooms an unfocused window).
- The README points to [wdisplays-rs](https://github.com/Marenz/wdisplays-rs) for interactive monitor layout edits.

## Bug Fixes

<!-- Here goes notable bug fixes that are worth a special mention or explanation -->

- The River binary in the `.rpm` could crash immediately with "Illegal instruction": it was compiled for whatever CPU the CI machine had. The 0.8.0, 0.8.2 and 0.9.0 packages use AVX-512 and fail on most desktop CPUs (including recent Intel laptops); the others need at least AVX2. River is now built for the generic x86-64 baseline and runs on any 64-bit x86 CPU. A self-built River earlier in `PATH` was unaffected.
- River v0.5.1 works around a wlroots race that sometimes kept Xwayland clients (e.g. Steam) from opening, and fixes a crash when an output is removed during screen capture.
- A failed output commit (EBUSY from DRM during dock hotplug or resume) no longer leaves a monitor blank: the bundled River retries rendering with a short backoff. Reported upstream as [river#1586](https://codeberg.org/river/river/issues/1586).
