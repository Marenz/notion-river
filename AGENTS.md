# notion-river

Notion/Ion3-style static tiling window manager for the River Wayland compositor (0.4+).

## Project Overview

A window manager process for River 0.4+ that implements "static tiling" from the Notion WM: the screen layout is a persistent wireframe of frames that exist independently of windows. Windows are placed into frames as tabs. Opening/closing windows never changes the layout — only explicit user actions (split/unsplit) do.

## Build / Test / Run

```sh
cargo build            # debug build
cargo build --release  # release build
cargo test             # run unit tests (layout + focus tests)
cp -f target/release/notion-river ~/.local/bin/
```

After installing, press `Super+Shift+R` inside River to restart the WM with the new binary. Windows survive restarts.

**Installing over the running binary**: the target `~/.local/bin/notion-river` is the live WM and is "busy" (ETXTBSY) — a plain `cp` fails. `cp -f` works: it unlinks the old dir entry and writes a new file. Just use `cp -f`. Do NOT hesitate, retry with temp-file+mv, or report "is busy" — `-f` is the answer, every time.

### Native (from TTY / login manager)

`notion-river` itself does not require a pinned River version: it negotiates
protocol versions dynamically (`river_window_manager_v1` v4..v5,
`river_xkb_bindings_v1` v2..v3) and works with any River 0.4.0+ (including
distro packages such as Arch's River 0.5.2). Source builds and the `.deb`
package do not need `vendor/river`.

The `vendor/river` submodule (built with XWayland support) exists solely to
bundle a patched River build in the openSUSE Tumbleweed `.rpm` (Tumbleweed's
official repositories do not ship River) and for local builds carrying
`patches/river/`. The current bundled pin is v0.5.1, which requires Zig 0.16
and wlroots 0.20. openSUSE Tumbleweed and OBS currently stop at Zig 0.15.2, so
the verified upstream Zig 0.16.0 release lives at
`~/.local/opt/zig-x86_64-linux-0.16.0`; do not replace the distro Zig on PATH
globally. River v0.5.2 only moves to Zig 0.17.1 (no functional changes);
bumping the bundled pin past v0.5.1 means updating the toolchain here, in CI,
and in `notion-river.spec`.

```sh
PATH="$HOME/.local/opt/zig-x86_64-linux-0.16.0:$PATH" \
  zig build -Doptimize=ReleaseSafe -Dxwayland # from vendor/river
cp -f vendor/river/zig-out/bin/river ~/.local/bin/
```

`~/repos/river` is a separate upstream development checkout with local
experiments; never install from it (until 2026-12-21 a June build from it,
`0.5.0-dev.75+d4fef52` without our patch, was the live `~/.local/bin/river`). The package-installed `/usr/bin/river` may also be stale;
`~/.local/bin/start-river` prepends `~/.local/bin` so the coherent user-local
River/notion-river pair wins after the next session start. Verify the running
binary with `readlink /proc/$(pgrep -x river)/exe` and `river -version`.

**Login path:** lightdm uses `/usr/share/wayland-sessions/notion-river.desktop`
(from the package) → `/usr/bin/notion-river-session`, which sources
`~/.config/river/autostart` and then execs plain `river` from PATH.
`river-custom.desktop` / `start-river` are NOT used. On this machine
`autostart` prepends `~/.local/bin` to PATH, so the user-local River wins over
`/usr/bin/river`.

**Patched River:** `patches/river/*.patch` are applied on top of the pinned
submodule by the RPM spec and the package workflow; the submodule pin itself
stays on the upstream release. For local builds apply them first:
`git -C vendor/river am ../../patches/river/*.patch` (or check out the local
branch `fix/retry-failed-output-commit` in `vendor/river`), but do not commit
the moved submodule pointer — CI clones the pin from upstream. Current patch:
upstream `handleFrame` drops a frame on a failed commit (EBUSY on DRM hotplug)
without scheduling another, so an output with static content (empty
workspace) stays stale/blank indefinitely; the patch retries via a per-output
timer (50ms → 1s backoff). Symptom without it: `output commit failed for DP-x`
in `~/.xsession-errors` and a blank monitor; workaround `wlr-randr --output
DP-x --off` then `--on` with its mode/pos/transform/scale.
Reported upstream as [river#1586](https://codeberg.org/river/river/issues/1586);
drop the patch once River retries failed commits itself. River forbids
AI/LLM-written issues and comments, so agents must not post there.

The `start-river` script sets XKB layout (de/neo), Wayland env vars, and execs River.

The init script (`~/.config/river/init`) starts waybar, nm-applet, keepassxc, and runs notion-river in a restart loop that restarts after crashes but stops when notion-river exits 3 (another instance is running) or River is gone. notion-river itself owns monitor configuration (mode/scale/position/transform) via `wlr-output-management-unstable-v1`; no kanshi or external tool is involved. wp_viewporter protocol handles fractional scaling.

### Headless testing (no display needed)

Run the pair against wlroots' headless backend, e.g. to smoke-test a River bump.
**Use `--unshare-pid` and never clean up with `pkill river` / `pkill
notion-river`**: those names match the live session's processes, and killing
them ends the desktop session (happened 2026-12-21). Kill the sandbox instead.

```sh
bwrap --dev-bind / / --unshare-pid --die-with-parent --tmpfs /tmp \
  --setenv XDG_RUNTIME_DIR /tmp/rt --setenv XDG_CONFIG_HOME /tmp/cfg \
  --setenv WLR_BACKENDS headless --setenv WLR_RENDERER pixman \
  --setenv WLR_HEADLESS_OUTPUTS 2 --unsetenv WAYLAND_DISPLAY --unsetenv DISPLAY \
  bash -c 'mkdir -m700 -p /tmp/rt /tmp/cfg
    vendor/river/zig-out/bin/river -no-xwayland -c target/release/notion-river &
    sleep 4; export WAYLAND_DISPLAY=wayland-1; foot -e sleep 30 & sleep 3
    target/release/notion-ctl list-windows; cat /tmp/notion-river.log'
```

The private `/tmp` keeps the live `/tmp/notion-river.log` and sockets intact;
when `bash` exits, `--unshare-pid` takes the whole sandbox down with it.

### Nested testing (inside X11)

```sh
weston --backend=x11-backend.so --width=1920 --height=1080 --shell=kiosk-shell.so &
WAYLAND_DISPLAY=wayland-1 XKB_DEFAULT_LAYOUT=de XKB_DEFAULT_VARIANT=neo \
  river -c ~/Projects/notion-river/target/release/notion-river -no-xwayland &
WAYLAND_DISPLAY=wayland-2 foot &
```

## README, Release Notes and Releases

Every PR keeps the user-facing docs true **in the same PR**; never leave it for later.

- **README.md**: update it whenever a change is visible to users: keybindings and
  actions, config keys, `notion-ctl` commands and IPC, mouse behaviour,
  requirements, install/packaging steps, River version. New config keys also go
  into `config.example.toml`, new `notion-ctl` commands into
  `completions/notion-ctl.fish`. Before opening a PR, grep the README for
  anything the change makes wrong.
- **RELEASE_NOTES.md**: collects the notes for the *next* release. Add an entry
  for every user-visible change, written for users (what changed, what to do),
  not a commit list. Use the template sections: Summary, Upgrading (anything
  users must change: config, bindings, River version), New Features, Bug Fixes.
- **Enforcement**: the `Release Notes Check` workflow
  (`.github/workflows/release-notes-check.yml`, same setup as frequenz-floss SDK
  repos via `brettcannon/check-for-changed-files`) fails a PR that touches
  shipped files (`src/`, `Cargo.toml`, `vendor/river`, `patches/`, specs,
  `debian/`, session/desktop files, example configs, completions) without
  touching `RELEASE_NOTES.md`. For changes with nothing to tell users
  (refactors, tests, CI), apply the `cmd:skip-release-notes` label instead.
  There is no automatic README check; that part is on the author and reviewer.

**Release procedure:**

1. Check `RELEASE_NOTES.md` covers everything since the last tag
   (`git log vX.Y.Z..master`) and write the Summary.
2. Bump `version` in `Cargo.toml` (`cargo build` updates `Cargo.lock`), run
   the tests, commit `Bump version to X.Y.Z`, tag `vX.Y.Z`, push both.
3. The CI `GitHub Release` job publishes `RELEASE_NOTES.md` from the tag as the
   release body, with GitHub's generated PR list appended; `Package` attaches
   the `.rpm`/`.deb`. Do not create the release by hand (that skips the notes).
4. After the release exists, reset `RELEASE_NOTES.md` from
   `.github/RELEASE_NOTES.template.md` in a follow-up commit.

## Architecture

- `src/main.rs` — entry point, Wayland connection, event loop, signal handler, log file setup
- `src/single_instance.rs` — `flock` on `$XDG_RUNTIME_DIR/notion-river.lock`; a second instance exits 3. The log file, waybar IPC and control socket are only set up after River grants the WM role, so a losing instance cannot clobber them.
- `src/protocol.rs` — wayland-scanner generated bindings (river-window-management-v1, river-xkb-bindings-v1, river-layer-shell-v1)
- `src/dispatch.rs` — Wayland `Dispatch` impls for all protocol interfaces (WM, output, seat, window, pointer, layer-shell, decorations)
- `src/wm.rs` — core WM state, manage/render cycle, focus logic integration
- `src/window_actions.rs` — action execution: perform_action, perform_split, perform_unsplit, cross-monitor moves, command spawning
- `src/rendering.rs` — layout application: window dimensions, focus, visibility, position/border/decoration drawing
- `src/pointer_ops.rs` — pointer operation handling: move-drop, seat ops (resize), resize axis detection, cursor warping
- `src/layout.rs` — static split tree (binary tree of frames), geometry calculation, neighbor finding, ratio adjustment
- `src/decorations.rs` — tab bar rendering (per-window decoration surfaces via Cairo+Pango) + empty frame indicators (shell surfaces)
- `src/control.rs` — IPC control socket server: accepts commands on `$XDG_RUNTIME_DIR/notion-river.sock`
- `src/bin/notion-ctl.rs` — CLI client for the control socket
- `src/workspace.rs` — workspace manager, deterministic 3-tier output assignment (monitor memory → preferred_output → fallback), multi-monitor
- `src/bindings.rs` — keybinding parsing, built-in profiles (i3_neo, notion), media keys, modifier constants
- `src/actions.rs` — action enum and config string parsing
- `src/modifiers.rs` — shared modifier naming/parsing/transition logic and per-seat watched-bit `ModifierState`
- `src/config.rs` — TOML config loading and defaults
- `src/focus.rs` — focus-follows-mouse logic, extracted for testability with 12 unit tests
- `src/state.rs` — state persistence: save/restore layout tree, window placement, active tabs, visible workspaces to `~/.config/notion-river/`
- `src/app_bindings.rs` — app-to-frame bindings: bind/unbind apps to frames, wildcard app_id matching, fixed dimensions, persistence to `~/.config/notion-river/bindings.json`, enforce_app_bindings auto-move
- `src/monitor_memory.rs` — stable physical monitor identity (`monitor_key` keyed by EDID description with built-in connector fallback; the old `monitor-memory.json` store has been retired in favor of `config.toml` `preferred_output` + one-time restart restoration in `state.rs`)
- `src/monitors.rs` — monitor (output) layout via `wlr-output-management-unstable-v1`: bind manager, observe heads/modes, apply saved profiles on topology change, persist user edits to `~/.config/notion-river/monitors.json` (keyed by sorted EDID set)
- `src/ipc.rs` — waybar workspace status: writes JSON to `$XDG_RUNTIME_DIR/notion-river-workspaces`, streams updates to IPC subscribers
- `protocol/` — River protocol XML files (vendored)

## Key Concepts

**Monitor policy (current):** saved profiles are defaults for physical head appearance/reconnect only. Same-head settings changes are session-local and must neither schedule a restore nor overwrite saved profiles. Only `save-monitors` persists a layout. This supersedes older auto-save/enforcement descriptions below.

- **SplitNode**: Binary tree. Leaves are `Frame`s, interior nodes are `Split`s with orientation + ratio.
- **Frame**: A cell that holds 0+ windows as tabs. Empty frames are valid and render as bordered outlines.
- **Workspace**: Owns a SplitNode tree, assigned to an Output by preferred output name.
- **Physical keys**: `set_layout_override(0)` on xkb bindings for layout-independent keybindings.
- **Two-phase commit**: River's manage/render sequence. manage_start → WM decisions → manage_finish → render_start → positioning → render_finish.
- **manage_dirty**: Called from wl_pointer events on shell surfaces to trigger manage cycles for focus-follows-mouse on empty frames.
- **Focus-follows-mouse**: uses PointerEnter for windows, pointer_position coordinates for empty frames. Extracted to `focus.rs` with unit tests.
- **Cursor-follows-focus**: pointer_warp on keyboard-triggered focus changes only.
- **Pointer ops**: left-drag moves windows between frames (drop on release); right-drag resizes splits with dual-axis corner detection.
- **Drop zones** (`pointer_ops.rs`): a drop lands in one of six zones. Each edge owns a narrow band — 5% of the frame's extent, clamped to 10..60px (`SPLIT_BAND_FRACTION`/`MIN`/`MAX`) — that triggers a split; in the corners the *proportionally* nearest edge wins. The whole remaining center tabs (upper half) or swaps (lower half). The bands are deliberately thin: splitting on drop is rare, and the old 25% bands made accidental splits the common case.
- **Drop preview** (`DropZone::preview_rect`): the highlight is NOT the hit region. Split zones highlight the half the window will actually occupy after the split, so you see the outcome rather than the sliver you had to aim at. Tab and swap are inset by band + `PREVIEW_GUTTER` (5px) and stacked with the same gutter between them, so the whole cell never lights up as one blob. Color per zone: tab blue, split green, swap peach. Each box carries a centered action label (`DropZone::label`, e.g. "Add as tab" / "Swap windows" / "Split left") drawn by `decorations::draw_centered_label` — a sibling of `draw_text` that composites source-over in *premultiplied* space so the overlay stays translucent (`draw_text` force-opaques its output and would have blanked the tint). The label sits on a rounded pill (`fill_label_backdrop`) filled with the zone's hue at alpha `0xd8` instead of the fill's `0x40`, so the text reads regardless of the window content showing through; the pill is measured from the layout's *unconstrained* ink size, taken before `set_width` (with a width set, the logical extents span the whole box). `decorations::DragPreview::show` is otherwise a pure renderer — it takes the already-computed area and only reads the zone for color and label.
- **Swap drop**: trades the dragged window with the target frame's *active* window only; both frames keep their tab order, active index, and MRU focus history (`Frame::replace_window` swaps the id in-place in `focus_history`). A swap onto an empty frame, or onto the frame the window came from, has nothing to trade with and degrades to a plain tab move.
- **Split placement**: `SplitNode::split_frame_at(.., new_first)` chooses which side the *new* frame lands on. For a Top/Left drop the new frame becomes the first child, so the existing frame keeps its id and windows and simply moves down/right — nothing that refers to a frame by id (app bindings, saved state) has to be rewritten. Before this, Top and Left silently placed the window on the wrong side.
- **Layer-shell**: `river-layer-shell-v1` for waybar/rofi/notifications. `non_exclusive_area` adjusts tiling area. Per-output `river_layer_shell_output_v1` and per-seat `river_layer_shell_seat_v1` proxies are stored in `AppData` and destroyed on output/seat removal. `update_default_layer_shell_output` keeps `set_default()` synced to the focused workspace's output. Per-seat `LayerShellFocus` (`None`/`NonExclusive`/`Exclusive`) pauses FFM only on `Exclusive`, preserves `NonExclusive` keyboard focus while the pointer stays off windows, and reclaims it on clicks, focus-reclaiming actions, new visible windows/dialogs, or `PointerEnter` onto a window when FFM is enabled.
- **State persistence**: layout tree + window-to-frame mapping + active tabs + visible workspaces saved to JSON in `~/.config/notion-river/` on restart/signal (survives reboots). Windows matched by River's stable identifier only (no app_id fallback). Active tab correctly preserved via `add_window_quiet`.
- **Title sync**: WindowRef titles updated from ManagedWindow every manage cycle for live tab bar updates.
- **Tab focus history**: Each `Frame` keeps an MRU stack (`focus_history: Vec<u64>`) of window ids it has focused. On close, the next active tab is the most-recently-focused remaining window in that frame, not the next vec index. So opening B from A and closing B returns focus to A, not to whatever follows B. History walks: closing the new top falls back through the stack. Not serialized; rebuilt at runtime. All external `active_tab` writes go through `Frame::set_active_tab` to keep history in sync.
- **Control IPC**: `$XDG_RUNTIME_DIR/notion-river.sock` accepts `list-windows`, `list-workspaces`, `subscribe-workspaces`, `subscribe-workspace <name>`, `subscribe-output <output>`, `subscribe-modifiers <name>`, `focus-window <id>`, `switch-workspace <name>`, `bind <app_id> <workspace> <frame_path>`, `unbind <app_id>`, `set-fixed-dimensions <app_id> <w>x<h>` for `notion-ctl` and rofi integration. `focus-window` switches to hidden workspaces if the target window is on one.
- **IPC subscriptions**: `subscribe-workspaces` and `subscribe-workspace <name>` keep the connection open and stream waybar JSON lines on every workspace state change. Used by waybar for event-driven (zero-polling) workspace modules. `subscribe-modifiers <name>` streams JSON lines `{"state":"pressed|released","type":"leader|secondary_leader|none","key":"..."}` for comma-separated individual modifiers or `leader`/`secondary_leader`; combined leaders report only when all component keys are active. On connect it sends one current-state line per trigger (`released` when unknown or locked). It uses `river_xkb_bindings_seat_v1.modifiers_watch` (River xkb protocol v3), watching only the union of active subscriber masks and forcing the watch to 0 while session-locked. Subscribers are `Arc<Mutex<Vec<Subscriber>>>` shared between the IPC writer (main thread) and control socket (listener thread). Per-subscriber dedup avoids redundant workspace writes. `notion-ctl` prints an initial `ERR` line to stderr and exits 1.
- **Modifier state**: each `Seat` stores `ModifierState` (last watched-bit mask + initialized flag) updated from River `modifiers_update`. River sends no initial state and only reports modifier changes for watched bits, so this is not an authoritative full keyboard state and is unknown until the first update. Transitions are derived from the tracked mask (River's `old` only initialises the first update), not River's `old`, because River coalesces updates. Events from multiple seats are merged without a seat field (single-seat assumption). On session lock active triggers receive a synthetic `released`, state resets, and updates are suppressed until unlock. Shared parsing/transition helpers live in `src/modifiers.rs`.
- **App bindings**: Apps can be bound to specific frames via `Super+f` (toggle) / `Super+Shift+f` (exclusive). Bindings persist in `~/.config/notion-river/bindings.json`. `enforce_app_bindings` auto-moves bound windows into the first visible bound frame during manage cycles and immediately after rebinding, so existing windows retab into the target cell. The `⊙` marker is per-tab, not just per-frame: it appears on tabs whose `app_id` is actually bound to that frame.
- **Wildcard app_id matching**: Binding patterns like `steam_app_*` match all Steam games, useful for binding categories of apps.
- **Fixed dimensions**: Per-binding fixed window dimensions (e.g. 1920x1080 for Steam streaming) — bound windows are forced to these dimensions regardless of frame size.
- **Floating windows**: Windows can float above the tiled layout. River requires `propose_dimensions()` on every manage cycle for floating windows to render. Floating windows are positioned on the focused output's usable area — dialogs centered, notifications top-right. `focused_floating` tracks keyboard focus for floating windows, but notification-style floaters do not auto-focus or warp the pointer when they appear.
- **Auto-float popups**: Windows with DimensionsHint or a parent are auto-floated as dialogs. Untitled windows from apps that already have a tiled window are auto-floated as notifications (top-right, no focus steal). Secondary windows from bound apps (where `find_target` returns `AlreadyPlaced`) are auto-floated as dialogs (centered).
- **FindTargetResult**: Three-way enum for app binding placement: `Target(ws, frame)` = place here, `AlreadyPlaced` = app already in bound frame so float as secondary, `NoBinding` = no binding or frame missing.
- **Floating move & resize**: `Super+LMB` on floating windows updates `float_x`/`float_y` live (no frame drop; drop preview suppressed). `Super+RMB` starts `SeatOp::ResizeFloating` from the nearest corner, and CSD floating windows also honor `pointer_move_requested` / `pointer_resize_requested` during `handle_client_window_requests`. `float_target_size` (with a 500ms settle window and clamp detection) prevents lagging mid-drag or pre-restore `Dimensions` commits from being echoed back, while `float_resize_anchor` keeps left/top opposite edges stationary without jitter and expires/clears on reposition or cancel.
- **Floating focus**: `focused_floating` in WindowManager tracks the active floating window. Takes priority over tiled focus for keyboard input and actions (Close, etc.). Cleared when clicking a tiled window or when the floating window closes/disappears.
- **Fullscreen & capabilities**: `init_new_windows` advertises `Capabilities::Fullscreen` via `set_capabilities`. Both `Super+Return` and client `fullscreen_requested`/`exit_fullscreen_requested` share `enter_fullscreen` / `exit_fullscreen` (tiled windows stay on their owning workspace's output; background tabs and hidden workspaces are ignored). Exiting fullscreen resets `last_proposed_* = -1` so tiled frames and restored `pre_fullscreen_float` (or `(0, 0)` natural size for startup-fullscreen floaters) re-propose in the same manage cycle; `remove_closed_outputs` mirrors River's implicit exit when a fullscreen output disconnects.
- **Resize mode**: `Super+R` enters/exits resize mode with absolute direction semantics (Up always moves the boundary up, regardless of which side).
- **Floating splits**: `Super+Shift+t` toggles a split into floating mode. The `Split` node gains `floating: bool` plus two fractional `FloatRect`s (`float_first`/`float_second`, 0..1 of the split's area). In floating mode the two halves are no longer bound by the split line: each keeps its own rect, they may overlap, and the focused half is drawn on top (draw commands are stably sorted focused-last, but only when focus is inside a floating split). Toggling on initialises the two rects from the current split layout (nothing jumps); toggling off derives a new ratio from the rects along the split's axis (`derive_ratio`, first half's share of the summed extents, clamped 0.1..0.9) so a round trip restores the layout. `Super+RMB` on a floating half resizes it by dragging its nearest edge (`SeatOp::ResizeFloat`); the edges are clamped to a minimum size (`MIN_FLOAT_SIZE` = 0.1) and never leave the split area. Direction focus falls back to the sibling half only when there is no geometric neighbour in that direction (`SplitNode::floating_sibling`). Removing one half collapses the floating split to the surviving child. The `floating` flag and float rects persist in `state.rs` (`SavedNode::Split`) with serde defaults so old state files load unchanged.
- **Tab drag specificity**: Dragging a tab in the tab bar drags that specific clicked tab, not the active window.
- **wp_viewporter**: Wayland protocol for fractional scaling support with HiDPI.
- **Monitor memory**: Per-physical-monitor map of "last workspace shown here", keyed by EDID description (stripped of the `(connector)` suffix wlroots appends, so replugging into a different port keeps identity). Stored in `~/.config/notion-river/monitor-memory.json`. Replaces the old whole-setup `output-profiles.json` and the per-output `visible_workspaces` field in saved state — those layered, geometry-fingerprinted stores were non-deterministic and have been deleted.
- **Output assignment algorithm**: Single deterministic pass in `WorkspaceManager::reassign_outputs`: preserves live session `move-workspace` targets on surviving outputs, then picks the lowest-rank `preferred_output` match per output (config order tiebreak), then any remaining unplaced workspace. Workspaces not placed stay invisible (`active_output = None`) — they are still switch-to-able, just not on screen. The reassign call is gated by `maybe_reassign_outputs` which compares the multiset of stable monitor keys against the snapshot from the previous run.
- **Monitor disconnect**: Workspace on the disconnected monitor becomes invisible (its `active_output` clears). Other monitors keep their assignments untouched. Focus moves to a still-visible workspace. No window migration, no layout tearing.
- **Monitor reconnect**: Restores workspaces via `preferred_output` chains (and one-time `output_workspaces` from `state.rs` on WM restarts with the same monitor set).
- **Reassign must be retried from `wl_output::Description`**: `maybe_reassign_outputs` is gated on EVERY connected output having geometry AND a stable monitor key, so it is a no-op until the last monitor's metadata lands. The identity comes from the `wl_output` description (EDID), which routinely arrives AFTER `Dimensions` and `Name` — and for an external monitor `Name` (`DP-8`) is not a stable key. So every earlier call bails and, unless `Description` also calls `maybe_reassign_outputs`, nothing ever retries: the monitor stays with no workspace and rejects windows moved to it (fixed 2026-08-04; symptom was one of three monitors permanently workspace-less after a dock replug).
- **Monitor layout (mode/scale/position/transform)**: Owned by `monitors.rs` via `wlr-output-management-unstable-v1`. State machine on every `Done` event: (1) build a snapshot keyed by sorted EDID set; (2) if pending self-apply for this set → ack and persist actual post-apply state; (3) if topology changed → apply saved profile if present, else save current as initial profile; (4) if topology unchanged → save snapshot if it differs from saved (catches `wdisplays` edits with no time gate). Refresh rate is intentionally not part of profile equality (only used when picking a `wl_output` mode: exact w+h+refresh first, fall back to w+h). Suspend/resume preserves layout because the EDID set doesn't change → no apply path triggered. Manual edits via wdisplays/etc. are saved instantly.
- **Monitor-apply debounce + retry (resume/hotplug safety)**: A divergence from the saved profile does **not** apply immediately. `Done` schedules a *pending apply* (`Monitors::schedule_apply`) with a settle deadline of `SETTLE_DELAY` (600ms). Every topology change — `Done`, river `New output`, river `Output removed` — pushes the deadline forward (`bump_pending_deadline`). The main loop (`main.rs`) calls `AppData::maybe_fire_pending_apply` each iteration and shortens its `poll` timeout to the pending deadline; the apply only fires once the topology has been quiet for the full delay and the live set still matches. This stops notion-river racing the compositor's own modeset while the dock's outputs flap up/down on resume — the original "freeze on dock attach after resume" bug. Rationale: on resume the kernel/DRM re-enumerates DP-MST dock outputs with a burst of add/remove events; applying mid-burst is rejected (`Failed`) and leaves the screen half-configured. Retry is bounded: `Failed` increments a per-set counter (`note_apply_failure`); after `MAX_APPLY_ATTEMPTS` (5) the set is left alone until its topology changes again (counter reset via `reset_attempts_except` when the live set key changes). `RETRY_BACKOFF` (800ms) spaces retries. `Cancelled` (stale serial during a topology shift) reschedules cheaply without burning the retry budget. The old permanent `failed_sets` "will not retry this session" latch is gone. The apply path also refuses to run until every enabled head has a usable mode (`heads_have_apply_modes`), since head metadata can arrive before its `wl_output` modes during hotplug; a not-ready apply reschedules without counting as a failure. River `Output removed` also drops the `river_outputs` proxy and `wl_output_map` entry so they don't accumulate across hotplug cycles.
- **Hotplug appearance spans two `Done` events**: River 0.5 announces a hotplugged output's head *disabled* (its `Output.create` puts it in `om.outputs` with `current = disabled_hard`, and the next `sendConfig` reports it) and enables it with its defaults (preferred mode, scale 1, normal transform, auto-layout position) only in a later cycle. The old head's removal sends no `done` at all. So the restore is scheduled on the first `Done` (heads changed) and the second `Done` looks like a same-heads settings change. `Monitors::heads_awaiting_enable` tracks announced heads until they are first seen enabled (dropping any head the saved profile keeps disabled or once a `Done` settles, so manually enabling a disabled head later stays a session-local `LiveEditKept`); that `Done` still counts as the appearance (`on_done`, "[new head enabled]" in the log) but not as another flap appearance. Without it the second `Done` was taken as a live edit and cancelled the restore: the portrait monitor came back unrotated after a standby (fixed 2026-12-24). The Done decision lives in `Monitors::on_done` (unit-tested, `cargo test replug_`); every complete `Done` logs one `Output management done:` line with the live layout.
- **Tiled content clipping**: `apply_layout_positions` calls `set_content_clip_box(0, 0, clip_w, clip_h)` (clamped to `>= 1×1` since `0` disables clipping) for tiled windows without `fixed_dimensions`, and clears clipping `(0, 0, 0, 0)` for fixed-dimension bindings and floating windows. This stops windows with large minimum widths (e.g. Chromium/Vivaldi) from bleeding onto neighboring frames or monitors while keeping River borders tight and decorations unclipped.
- **Post-map configure retry via dimension bounds**: `set_dimension_bounds` stays `0×0` until a tiled window maps. If a newly mapped tiled window commits dimensions more than `POST_MAP_REPROPOSE_TOLERANCE` (32px) from its proposed frame (e.g. Qt6/Telegram clamping to `primaryScreen` before `wl_surface.enter`), `Event::Dimensions` sets `needs_post_map_repropose` and requests `manage_dirty`; the next manage cycle sends `propose_dimensions` + `set_dimension_bounds(pw, ph)`, whose `0 -> (pw, ph)` transition guarantees River's `XdgToplevel.needsConfigure()` emits a fresh post-map configure. Bounds are cleared on floating and fullscreen windows.
- **Pointer resize lifecycle**: `Seat::resizing_windows` tracks every active window across the resized split so `inform_resize_start`/`inform_resize_end` covers all affected windows (never leaking if another op starts or a window closes). `handle_seat_ops` processes final `OpDelta` events *before* `finish_released_seat_ops` ends the op, and `end_resize_for_windows` resets `last_proposed_*` so `apply_window_management` always sends the authoritative final `propose_dimensions` alongside `resizing=false`.
- **Runtime keyboard layout switching**: `Ctrl+F12` toggles between `de/neo` and `de` layouts at runtime.

## Built-in Keybinding Profiles

- `i3_neo`: Neo layout directions (i/a/l/e), Super+Space terminal, Super+o launcher (one menu: windows + apps), Super+w/v split, Super+n/p tabs
- `notion`: Vim-style (h/j/k/l), Super+Return terminal, Super+p launcher (one menu: windows + apps), Super+s/v split, Super+Tab tabs
- Both: media keys (XF86Audio*, XF86MonBrightness*), Super+Shift+R restart, Super+t toggle split, Super+Shift+t toggle floating split, Super+f bind app to frame, Super+Shift+f exclusive bind, Super+Return fullscreen toggle, Super+R resize mode, Ctrl+F12 keyboard layout toggle
- `[[extra_bindings]]` in config.toml adds or overrides single bindings on top of the active profile (same modifiers+key replaces). Put personal bindings there (e.g. the user's Ctrl+F11 dictate toggle), never hardcode personal paths in the built-in profiles.
- **Leader placeholders**: built-in profiles write `"leader"` / `"secondary_leader"` instead of `"super"` / `"alt"` (Super/Alt above are the defaults). `[bindings]` config keys `active_profile` (default `i3_neo`), `leader` (default `super`), and `secondary_leader` (default `alt`) configure the profile and placeholders from anywhere in `config.toml` (legacy top-level keys before the first `[section]` remain supported as per-key fallbacks via `Config::active_profile()`, `Config::leader()`, and `Config::secondary_leader()`); any River-bindable modifier or `+` combination is valid (not `mod2`/NumLock: River's `modifiers` enum omits locked modifiers and `from_bits_truncate` would turn it into *no* modifier, hijacking plain keys), anything else is logged and falls back to the default. `build_profile_bindings` keeps each binding's configured modifiers next to the resolved ones and warns about pairs that were configured differently but resolve to the same mask+key (`leader_clashes`), so `leader = "alt"` under `notion` stays silent while i3_neo's secondary bank or a `shift`-containing leader is reported. `bindings::Leaders` resolves the placeholders once in `get_profile_bindings`, for built-in and custom profiles and `extra_bindings`, so everything downstream (`parse_modifiers`, River registration) only sees concrete modifiers. Override matching for `extra_bindings` compares *resolved* masks. The Super+LMB/RMB pointer bindings use `WindowManager::pointer_modifiers` (the leader mask). New built-in bindings must use the placeholders, never literal `super`/`alt`. Bindings (and the leaders) are registered once at startup: `reload_config` does not re-register them, a WM restart does.

## Config Files

- `~/.config/notion-river/config.toml` — WM config (profile, workspaces, commands, appearance)
- `~/.config/notion-river/bindings.json` — persisted app-to-frame bindings (auto-managed, survives reboots)
- `~/.config/notion-river/state.json` — persisted layout/window state (auto-managed, survives reboots)
- `~/.config/notion-river/monitor-memory.json` — per-physical-monitor "last workspace shown here" memory, keyed by EDID description (auto-managed)
- `~/.config/notion-river/monitors.json` — saved monitor layouts per EDID-set (auto-managed): mode, position, scale, transform, enabled
- `~/.config/river/init` — River init script (env vars, waybar, notion-river restart loop)
- `~/.local/bin/start-river` — Session launcher (XKB layout, env vars, exec river)
- `~/.config/waybar/config.jsonc` — Waybar modules (per-workspace event-driven modules via `notion-ctl subscribe-workspace <name>`, CPU, MEM, DSK, VOL, NET, tray)
- `~/.config/waybar/style.css` — Waybar styling (Catppuccin Mocha, per-monitor colors, floating pill modules, rounded corners)
- `~/.config/rofi/config.rasi` — Rofi config (Catppuccin Mocha Mauve theme); example shipped at `config-examples/rofi/config.rasi`, installed to `/usr/share/notion-river/examples/rofi/`
- `~/.config/rofi/catppuccin-mocha.rasi` — Rofi theme file (example shipped alongside `config.rasi`)
- `notion-rofi-launch` — packaged unified launcher (`config-examples/notion-rofi-launch`, installed to `/usr/bin`). **The one rofi entry point**, bound to `Super+o`: shows the `notion-rofi-window-mode` script-modi on the focused output, a single searchable list of open windows and launchable apps. Window focus goes through `notion-ctl focus-window` (not the built-in rofi `window` modi — see pitfall below). Set as `commands.launcher = ["notion-rofi-launch"]`.
- `notion-rofi-window-mode` — packaged rofi script-modi (`config-examples/notion-rofi-window-mode`, installed to `/usr/bin`). Backs `notion-rofi-launch`: lists open windows and launchable `.desktop` apps in one list; rows carry a hidden `win:<id>`/`app:<desktop-id>` action in rofi's info field — windows focused via `notion-ctl focus-window`, apps launched via `gtk-launch`. Has an `XDG_RUNTIME_DIR` fallback for rofi's sanitized env.
- `/usr/share/wayland-sessions/river-custom.desktop` — lightdm session entry
- `completions/notion-ctl.fish` — fish shell completions for `notion-ctl` (dynamic workspace/window/app_id completion via the control socket; jq optional for richer descriptions). Installed to `/usr/share/fish/vendor_completions.d/` by the packages; copy to `~/.config/fish/completions/` for local installs.

## Common Pitfalls

- The rofi script-modi must include desktop ID, executable, keywords, generic
  name, comment, and translated app names in each row's hidden `meta` field.
  Matching display names alone loses searches such as `pavu` for Volume Control.

- RPM CI must install Zig 0.16.0 explicitly for River v0.5.1 and pass its full
  path through `rpmbuild --define "zig ..."`; Tumbleweed's distro Zig is older.
  Use the checksum-pinned upstream archive inside the container: setup-zig's
  PATH handling can leave subsequent steps unable to find even `sh` there.
  The Package workflow accepts `workflow_dispatch` inputs `tag` and `package`
  (`rpm`, `deb`, `all`) to repair assets on an existing release without retagging.

- Live workspace moves use `notion-ctl move-workspace [workspace] <output>` or the
  `move_workspace_to_output` keybinding action. Only the moved workspace changes
  output; the destination occupant is hidden, never swapped. Runtime destinations
  survive switching away/back and unrelated hotplug, but clear on destination
  disconnect or WM restart. Never implement a live move by editing the user's
  `preferred_output`, config, or monitor memory.
- `move-workspace` IPC waits for the main-loop result. Its handler must notify
  the self-pipe before waiting, otherwise the listener and main loop deadlock.

- TOML top-level keys must come before any `[section]` headers.
- River reads XKB env vars at startup, not from the init script. Set them in `start-river` before `exec river`.
- `kill -9` on River leaves stale logind sessions that block GPU access. Use `loginctl terminate-session` to clean up.
- Electron apps need `ELECTRON_OZONE_PLATFORM_HINT=wayland` env var (set in init script).
- `env_logger` output goes to `/tmp/notion-river.log` via LineFlush wrapper.
- Stale wayland socket locks after crashes: `rm -f /run/user/$(id -u)/wayland-*`
- The init restart loop exits when notion-river returns 3 (another instance owns the lock) or its River parent dies. Existing `~/.config/river/init` copies must be updated manually from `config-examples/river-init`.
- Contour terminal grid/size bugs (≤ 0.7.0-master-38e543a7) are fixed in `~/repos/contour` — current branch is `fix-tiling-initial-grid-sync` (superseded `fix-implicit-size-binding`; latest refinement compares against pre-DPR implicit size instead of `_lastVirtual*`, may be uncommitted in the worktree). Rebuild with `cmake --build out/gcc-release --target contour -j` and atomic-replace `~/.local/bin/contour` (the running binary is busy — `cp` to `contour.new` then `mv -f`). Only newly-spawned terminals pick up the new binary. **PATH shadow gotcha (2026-07-14)**: `/usr/local/bin/contour` precedes `~/.local/bin` in PATH — a stale root-installed copy there silently resurrects the startup-size bug even though `~/.local/bin/contour` is fresh. After every install, `sudo cp ~/.local/bin/contour /usr/local/bin/contour` too (or remove the /usr/local copy). Verify with `readlink /proc/$(pgrep -x contour | head -1)/exe` and `contour version`. **Do not work around either bug in notion-river** — notion-river proposes the correct tile size (verified: contour commits exactly `last_proposed_*`); the faults are contour-side grid handling:
  - *Snap-back to `terminal_size` after a screen/DPR change*: commit `753f7b7a`, one-shot `Component.onCompleted` initialiser in `src/contour/ui/main.qml` instead of a permanent `width: vtui.implicitWidth` binding. Upstream as [contour#1950](https://github.com/contour-terminal/contour/pull/1950) (closes #1941).
  - *Newly-spawned terminal's prompt is off-screen until a manual resize*: the cell-grid snap in `sizeChanged()` (added by our own commit `938c5792`) is suppressed for the first 500 ms (`_initialResizeDeadline`) to avoid fighting the stale-geometry/DPR configure reversion. But a tiling WM assigns the tile size *inside* that window and nothing re-triggers `sizeChanged()` afterward, so the renderer keeps the raw, non-cell-aligned tile size (e.g. surface 1524×1378 while the grid wants 1508×1367) and the bottom row renders off-screen. Diagnosis from `/tmp/notion-river.log`: on spawn contour commits the tile size *once* (== `last_proposed`); during a manual resize it repeatedly snaps proposed sizes down to its cell-aligned size — that round-trip is what fixes it. **Fix**: a one-shot `QTimer::singleShot(550, ...)` right after `_initialResizeDeadline` is set (`TerminalDisplay.cpp`) re-runs `sizeChanged()` past the deadline so the grid snaps to whatever size the WM left us at. Not yet upstreamed.
- Fractional scale 1.5x is the best fractional scale — it's a clean fraction wlroots handles well. 1.75x causes blur due to wlroots rounding bug (#953). Stick to 1.5x or integer scales (1x, 2x).
- XWayland support requires rebuilding River with `-Dxwayland`. Some apps (Steam) need it.
- Monitor configuration is **fully owned by notion-river**. Do **not** install kanshi or any external `wlr-output-management` client. Two clients fighting over the same protocol = the layout-loss-on-replug bug we spent over a month chasing. Use `wdisplays-rs` (our Rust port, https://github.com/Marenz/wdisplays-rs, local checkout `~/Projects/wdisplays-conv-rust`, binary `wdisplays-rs` in packages) or upstream `wdisplays` for one-shot interactive edits — notion-river keeps them for the session; `notion-ctl save-monitors` persists them.
- **rofi on the wrong monitor**: notion-river keeps `river_layer_shell_output_v1.set_default()` synced to the focused workspace's output for layer-shell clients that leave the output unspecified, while `notion-rofi-launch` still passes `-m <output>` by name (resolved from `notion-ctl list-workspaces`) so rofi targets the focused monitor reliably even on versions/configs that pick an output explicitly instead of using the compositor default. Negative `-m` indices (`-1` focused-monitor etc.) do not reliably follow notion-river focus.
- **rofi must use the custom script-modi, not its built-in window modi**: River (0.4.2+; 0.4.0–0.4.1 expose only the ext list) advertises both `ext-foreign-toplevel-list-v1` and a deliberately partial `zwlr_foreign_toplevel_manager_v1`. The ext protocol cannot activate windows; the wlr subset ignores activation requests. rofi binds both, destroys the ext object, and keeps wlr, so its built-in window list displays entries but silently fails to focus them. `notion-rofi-launch` uses `notion-rofi-window-mode`, which owns one combined window+app list and routes focus through `notion-ctl`; this works with stock rofi and binds neither foreign-toplevel protocol. Do not put the script-modi inside `combi`: rofi swallows its selection callback.
- **Build River with `-Dcpu=baseline` for packages**: `zig build` targets the build machine's CPU by default. Until 0.9.0 the RPM's River was built for whatever CPU the CI runner had: 0.8.0, 0.8.2 and 0.9.0 contain AVX-512, so `/usr/bin/river` died with SIGILL ("Illegal instruction") on ordinary desktop CPUs (e.g. sleek's i7-12700H). `notion-river.spec` passes `-Dcpu=baseline`; check a built binary with `objdump -d river | rg -c '%zmm'` (must be 0). Local builds for this machine may stay native.
- **RPM ships `/usr/bin/river`**: `notion-river.spec` builds the pinned River and must list it as a regular file. Until 0.7.3 it was `%ghost` (left over from when the River build was optional), so the RPM never installed River and a stale `/usr/bin/river` from older packages survived upgrades. The `.deb` still does not bundle River.
- **`gtk-launch` and IDs ending in `.desktop`**: `gtk-launch` appends `.desktop` only when the argument lacks that suffix, so `gtk-launch org.telegram.desktop` fails with "no such application". `notion-rofi-window-mode` therefore always passes `<desktop-id>.desktop`.
- **`commands.launcher` is read once at startup** (`window_actions.rs` clones `self.config.commands.launcher`), not hot-reloaded. After editing the launcher line, restart notion-river (`Super+Shift+R`) for it to take effect.
- **Isolate tests from the live control socket**: run `XDG_RUNTIME_DIR=/tmp/notion-river-test-runtime cargo test`. Without the override, control-server tests use and unlink the live `$XDG_RUNTIME_DIR/notion-river.sock`, breaking `notion-ctl` and waybar subscriptions.
- `wl_seat.get_pointer` is only valid while the seat advertises pointer capability. Headless backends and hotplug can present a seat without one; pointer creation is therefore capability-driven in `dispatch.rs`, not done at registry bind time.
- Floating windows retain `ManagedWindow.frame_id` as their workspace owner even
  though they have no `Frame.windows` tab. Late Parent, DimensionsHint, or AppId
  auto-float events must remove only the tab, never clear `frame_id`; visibility
  otherwise hides the dialog permanently. Regression: `cargo test late_dialog_metadata`.
- Tab bars attach to client windows, so late auto-float must also retire their
  old tiled decoration. The render pass cleans decorations against live tiled
  windows; removal also destroys the viewport and drops the surface input lookup.
- Restart restoration keeps each frame's saved tab identities/order separately
  from consumed matching slots. Never apply a saved numeric active-tab index to
  compositor announcement order. State also carries one-time `output_workspaces`
  selections keyed by stable monitor identity; replay only for the same complete
  monitor set, without changing preferences or long-term monitor memory.
  Regression checks: `cargo test restart_`.

## HiDPI / Scaling Deep Dive

This was a hard-fought battle. Documenting for posterity.

### The problem
Tab bar text appeared blurry compared to waybar text rendered by GTK/Pango.

### Root cause (discovered after many iterations)
`wl_output.scale` and `wl_output.mode` events arrive AFTER the first manage/render cycle. On the first frame:
- `Output.physical_width = 0`, `Output.scale = 1` (defaults)
- `fractional_scale()` returns 1.0
- Tab bar renders at 1x into a `buffer_scale=1` surface
- Compositor displays this 1x surface on a 2x display → bilinear upscale = **blur**

The `wl_output.scale=2` event arrives moments later, but:
- The tab bar hash doesn't change (same frame content)
- No re-render is triggered
- The 1x buffer persists for the lifetime of the decoration

### What didn't work
- **fontdue** — poor kerning, no hinting, wrong spacing
- **FreeType directly** — better but still soft compared to GTK
- **Cairo+Pango with intermediate surface + pixel copy** — the copy step introduced alpha blending artifacts (premultiplied alpha was applied twice: `r * alpha / alpha * alpha`)
- **Zero-copy cairo (create_for_data_unsafe)** — eliminated the copy but didn't fix the scale timing issue
- **wp_viewporter** — River doesn't expose this protocol, so we can't render at exact fractional resolution
- **Fractional scale 1.75x** — wlroots has a known rounding bug (#953) that causes blur at non-integer scales. Integer 2x is the only reliable option.
- **Subpixel rendering (TARGET_LCD)** — actually makes text worse at integer 2x because RGB subpixels don't align with the 2x pixel grid
- **Various font options (Slight/Full hinting, Subpixel/Gray antialias)** — minimal difference; the real issue was the 1x vs 2x buffer, not the font rendering settings

### What worked
1. **Integer output scale** — `scale 2` not `1.75`. Fractional scaling + wlroots = blur.
2. **Force minimum 2x scale in decoration rendering** — `let scale = if fractional_scale > 1.0 { fractional_scale } else { 2.0 }`. This bypasses the timing issue where scale detection arrives too late.
3. **Cairo+Pango rendering** — same stack as waybar/GTK. `set_absolute_size` for pixel-perfect font sizing. Default fontconfig options (don't override antialias/hinting).
4. **Track `last_scale` per decoration** — force redraw when scale changes (via `manage_dirty` on `wl_output.scale` and `wl_output.mode` events).

### Key architectural insight
River's WM protocol (river-window-management-v1) operates in two phases:
- **Manage phase**: WM sets focus, dimensions, bindings
- **Render phase**: WM sets positions, borders, draws decorations

`wl_output` events (scale, mode) arrive asynchronously between cycles. Calling `manage_dirty()` from these handlers triggers a new cycle, but the first render has already committed a 1x buffer. The `last_scale` tracking detects this and forces a re-render — but only if the scale actually changes from the default.

### The 2.0 fallback
The current fix (`else { 2.0 }`) assumes HiDPI. For 1x displays, `fractional_scale` will correctly return 1.0 from the computed `physical/logical` ratio once `wl_output.mode` arrives. The fallback only applies to the first render before scale is known. On a 1x display, this means the first render is at 2x (wastes memory but looks fine — compositor downscales). On the next cycle the correct 1.0 scale takes over. Not perfect but acceptable.

## Dependencies

- `wayland-client` / `wayland-scanner` / `wayland-backend` — Wayland protocol handling
- `xkbcommon` — keysym resolution
- `serde` / `toml` / `serde_json` — config and state serialization
- `bitflags` — modifier bitmasks
- `log` / `env_logger` — logging (to file)
- `dirs` — XDG config directory lookup
- `libc` — memfd_create, mmap for shared memory buffers (decoration rendering)
- `cairo-rs` (with freetype feature) — 2D rendering for tab bars and decoration surfaces
- `pangocairo` — Cairo integration for Pango text layout
- `pango` — font rendering and text shaping for tab bar labels
