<h1 align="center">notion-river</h1>

<p align="center">
  <b>Static tiling window manager for <a href="https://codeberg.org/river/river">River</a></b><br>
  <i>Inspired by <a href="https://notionwm.net/">Notion</a> (formerly Ion3)</i>
</p>

<p align="center">
  <a href="#features">Features</a> &bull;
  <a href="#how-it-works">How it Works</a> &bull;
  <a href="#getting-started">Getting Started</a> &bull;
  <a href="#install">Install</a> &bull;
  <a href="#keybindings">Keybindings</a> &bull;
  <a href="#ipc">IPC</a> &bull;
  <a href="#configuration">Configuration</a> &bull;
  <a href="#releasing">Releasing</a>
</p>

---

## How it Works

Unlike dynamic tiling WMs (i3, Sway, Hyprland) where the layout reflows every time a window opens or closes, notion-river uses **persistent frames**:

```
 ┌──────────────┬──────────┐
 │              │  Browser  │
 │   Terminal   ├──────────┤
 │              │  Editor   │
 ├──────────────┤  (tab 2)  │
 │   (empty)    │           │
 └──────────────┴──────────┘
```

- **Frames** are the skeleton of your workspace — they exist independently of windows
- Windows live *inside* frames as **tabs** (multiple windows per frame, one visible at a time)
- Opening or closing a window **never changes the layout** — only your explicit split/unsplit commands do
- Empty frames are visible as wireframe outlines, ready for new windows

The result: a predictable, stable workspace that doesn't rearrange itself.

![A notion-river frame tab bar with several windows](docs/img/notion-river-tab-bar.png)

## Features

### Tiling
- **Static split tree** — manual horizontal/vertical splits with adjustable ratios
- **Tabbed frames** — multiple windows per frame; click the tab bar or use the profile's tab bindings to switch
- **Empty frame indicators** — visible wireframe cells waiting for windows
- **Cross-monitor focus & move** — seamless window movement between outputs with edge-position matching
- **Resize mode** — `Super+R` enters resize mode with absolute direction semantics

### Floating splits
- **Toggle per split** — `Super+Shift+t` turns a split into a floating split: its two halves are no longer bound by the split line
- **Independent resize** — `Super+RMB` resizes one half freely; the halves may overlap
- **Focused on top** — the focused half is always drawn above its sibling

### Floating
- **Auto-float dialogs** — parented windows and fixed-hint popups float automatically
- **Auto-float notifications** — untitled popups (e.g. Thunderbird) float in the top-right corner
- **Drag to move & resize** — `Super+LMB` moves floating windows; `Super+RMB` resizes them from the nearest corner with a live `W × H` size pill (and CSD floating windows also support native client-initiated titlebar drag and edge resize)
- **Focus-follows-mouse** — hover over a floating window to focus it
- **Keyboard control** — `Super+C` closes the focused floating window
- **Borders** — floating windows get a colored border matching your theme

### App Bindings
- **Bind apps to frames** — built-in profiles provide bindings for normal and exclusive binding
- **Wildcard matching** — `steam_app_*` binds all Steam games to one frame
- **Fixed dimensions** — force a resolution per binding (e.g. 1920x1080 for game streaming)
- **Auto-enforcement** — bound windows are moved to the correct frame automatically
- **Visual indicator** — bound frames show `⊙` in the tab bar

### Waybar Integration
- **Event-driven** — zero-polling workspace modules via IPC subscriptions
- **Per-workspace click** — click a workspace name to switch to it
- **Configurable appearance** — decoration colors from `config.toml`

### Pointer
- **Drag & drop** — `Super+LMB` moves windows between frames with visual split preview
- **Resize splits & floating windows** — `Super+RMB` adjusts split boundaries or resizes floating windows
- **Tab-specific drag** — clicking a non-active tab and dragging moves *that* tab
- **Focus-follows-mouse** — works across frames, monitors, and floating windows

### Multi-Monitor
- **Per-output workspaces** — each workspace assigned via its `output` (`preferred_output`) matcher chain
- **Hotplug support** — EDID-based identity keeps output assignment deterministic across port changes
- **Graceful disconnect** — workspaces stay intact when a monitor disconnects
- **Automatic restore** — reconnecting monitors restores saved physical layouts and preferred workspaces

### Other
- **State persistence** — layout, windows, tabs, bindings survive reboots
- **Native Wayland window & layer-shell integration** — honors client fullscreen requests (e.g. browser video players, `mpv`, games), advertises accurate WM capabilities to CSD apps, keeps the default layer-shell output synced to the focused monitor, and preserves keyboard focus on `on-demand` layer-shell surfaces
- **IPC control socket** — `notion-ctl` for scripting and rofi integration
- **HiDPI** — Cairo+Pango rendering, wp_viewporter, clean 1.5x scaling
- **XWayland** — support for legacy X11 apps (Steam, etc.)
- **Physical key bindings** — work across keyboard layouts (Neo, Dvorak)
- **Media keys** — volume, brightness, playback controls
- **Configurable appearance** — tab bar colors, borders, underlines via TOML

## Getting Started

### Requirements

- [River](https://codeberg.org/river/river) 0.4.0+ (uses `river-window-management-v1`; tested up to 0.5.2, no specific version pin needed)
- Rust 1.85+ (Edition 2024)
- `waybar` for status bar
- `foot` or another Wayland terminal
- `rofi` for the unified window/app launcher
- [wdisplays-rs](https://github.com/Marenz/wdisplays-rs) (optional, our Rust port of `wdisplays`; plain `wdisplays` works too) for interactive monitor layout edits — notion-river itself owns and remembers the layout via `wlr-output-management-unstable-v1`. Do **not** run kanshi or another wlr-output-management client alongside notion-river.

### Install

Download the `.deb`, openSUSE Tumbleweed `.rpm`, or `linux-amd64.tar.gz` from
the [GitHub Releases page](https://github.com/Marenz/notion-river/releases).

```sh
sudo dpkg -i notion-river_*_amd64.deb
sudo zypper in notion-river-*.x86_64.rpm
```

- **`.deb`, tarball, and source builds** do not bundle River and do not need the
  `vendor/river` submodule — install your distribution's `river` package (0.4.0+,
  such as Arch's `river` 0.5.2) or build upstream River directly.
- **openSUSE Tumbleweed `.rpm`** bundles a patched River build (from
  `vendor/river` + `patches/river/`) because Tumbleweed's official repositories
  do not ship River.

To build from source instead:

```sh
git clone https://github.com/Marenz/notion-river
cd notion-river
cargo build --release
cp target/release/notion-river target/release/notion-ctl ~/.local/bin/
```

### Setup

1. **River init script** at `~/.config/river/init`:

```sh
#!/bin/sh
export XKB_DEFAULT_LAYOUT=us
export XDG_CURRENT_DESKTOP=river
export MOZ_ENABLE_WAYLAND=1
export RUST_LOG=info

(sleep 3; waybar & nm-applet --indicator &) &

river_pid=$PPID
trap 'exit 0' HUP INT TERM
while true; do
    notion-river
    status=$?
    if [ "$status" -eq 3 ] || ! kill -0 "$river_pid" 2>/dev/null; then
        break
    fi
    sleep 0.5
done
```

Existing `~/.config/river/init` files are not updated by package upgrades. If
your setup predates this guarded loop, replace its unconditional restart loop
with the version above so it cannot outlive River and spawn duplicate WMs.

### Rofi launcher (one menu, Super+o)

There is one menu, bound once, for both switching to an open window and
launching an app:

```toml
[commands]
# Super+o — the one menu: open windows + launchable apps
launcher = ["notion-rofi-launch"]
```

- **`notion-rofi-launch`** shows the `notion-rofi-window-mode` script-modi,
  which owns the whole list: open windows alongside launchable apps. Type a
  name to jump to a running window, or launch the app if it is not open.
  Picks are focused via `notion-ctl focus-window` (switching workspaces if the
  window is hidden) and apps are started via `gtk-launch`.

This works with **stock rofi** and needs no foreign-toplevel protocol, which
is deliberate. River keeps focus decisions in the window manager, so rofi's
built-in `window` modi cannot be used:

- `ext-foreign-toplevel-list-v1`, which River serves, is list-only: it can
  enumerate windows but not activate them.
- River also serves `zwlr_foreign_toplevel_manager_v1`, but only a subset that
  reports title/app_id/activated state and ignores the `activate` request.
  rofi prefers that protocol whenever it is advertised — it binds both and
  then destroys the `ext-foreign-toplevel-list` object — so the built-in modi
  would list windows and then silently fail to focus them.

rofi's `combi` modi is avoided for a separate reason: it swallows the
script-modi selection callback, so a single custom modi that owns the whole
list is the clean solution.

The wrapper also passes `-m <output>` for the focused monitor so rofi targets
the right output even on older versions or configurations that pick an explicit
monitor (notion-river also keeps River's default layer-shell output synced to
the focused monitor for launchers and notification daemons that leave the
output unspecified).

The launcher, its `notion-rofi-window-mode` script-modi, and `notion-ctl` are
all installed to `PATH` by the packages. The optional
Catppuccin Mocha rofi theme is shipped under the examples directory:

```sh
mkdir -p ~/.config/rofi
cp /usr/share/notion-river/examples/rofi/*.rasi ~/.config/rofi/
```

Edit `~/.config/rofi/config.rasi` to set your preferred `font` and
`icon-theme`.

### Monitor configuration

notion-river owns monitor layout (mode, position, scale, transform) directly
via `wlr-output-management-unstable-v1` and persists it to
`~/.config/notion-river/monitors.json`, keyed by the sorted set of EDID
descriptors of the connected monitors.

Behaviour:

- At startup or after reconnecting monitors, a saved profile is restored once
  the outputs settle. With no saved profile, the current layout is left alone.
- Live changes from `wdisplays-rs`, `wdisplays` or another output-management
  client are kept for the session. Run `notion-ctl save-monitors` to use them
  on reconnect.
- Suspend/resume preserves layout — the EDID set doesn't change, so no apply
  is triggered.

For interactive edits use [wdisplays-rs](https://github.com/Marenz/wdisplays-rs),
our Rust/GTK port of wdisplays: drag live monitor previews, try a scale or
rotation, and keep it only if it looks right (changes revert after a 15-second
trial unless confirmed). Packages install it as `wdisplays-rs`, alongside
upstream `wdisplays`. Being a one-shot editor rather than a daemon, it doesn't
fight notion-river: notion-river keeps its edits for the session, and
`notion-ctl save-monitors` makes them the saved profile.

Do not run kanshi or another wlr-output-management client; two clients
fighting over the same protocol breaks layout persistence.

2. **WM config** at `~/.config/notion-river/config.toml`:

```toml
[bindings]
active_profile = "notion"

[general]
physical_keys = true
focus_follows_mouse = true
cursor_follows_focus = true
gap = 4
border_width = 2

[commands]
terminal = "foot"
launcher = ["notion-rofi-launch"]

[appearance]
active_border = "#cba6f7"
inactive_border = "#1e1a2e"
tab_focused_active = "#5b4a8a"
tab_active = "#3b2d5e"
tab_inactive = "#1e1a2e"
tab_underline_focused = "#cba6f7"
tab_text_active = "#f5f0ff"
tab_text_inactive = "#9085a8"

[[workspaces]]
name = "main"
output = "HDMI-A-1"
initial_layout = "hsplit"

[[workspaces]]
name = "secondary"
output = "HDMI-A-1"

[[workspaces]]
name = "social"
output = "DP-1"
```

3. **Start from a TTY**:

```sh
river -c ~/.config/river/init
```

## Keybindings

Add or override single bindings without redefining a whole profile:

```toml
[[extra_bindings]]
modifiers = "ctrl"
key = "F11"
action = "spawn"
args = ["dictate", "toggle"]
```

An entry with the same modifiers and key replaces the profile's binding.

### Leader keys

The built-in profiles don't hardcode `Super` and `Alt`: they bind against two
placeholders, configured under `[bindings]` (anywhere in `config.toml`):

```toml
[bindings]
active_profile = "notion"   # default "i3_neo"
leader = "alt"              # default "super"
secondary_leader = "super"  # default "alt"
```

*(Existing configs with `active_profile`, `leader`, or `secondary_leader` at
the top level before the first `[section]` still work as a fallback. The old
pitfall remains for that style: TOML assigns a bare key to the table above it,
so a top-level key written after e.g. `[general]` becomes part of `[general]`
and is ignored without a warning. Moving the keys into `[bindings]` avoids
this.)*

`leader` is the primary modifier of every built-in binding and of the
`Super+drag` mouse bindings; `secondary_leader` is the `Alt` bank of the
`i3_neo` profile. Either may be a combination such as `"ctrl+alt"`, which is
handy in a nested session where the outer WM already owns `Super`. Only
modifiers River can bind are accepted (`super`, `alt`, `ctrl`, `shift`, `mod3`,
`mod5`); an invalid value falls back to the default. If the chosen leaders make
two bindings indistinguishable, a warning names them: e.g. the same modifier for
both leaders under `i3_neo`, or a leader containing `shift`, which merges each
`Leader+key` with its `Leader+Shift+key` counterpart. The placeholders also work in `extra_bindings` and custom profiles
(`modifiers = "leader+shift"`). Changes take effect when notion-river restarts.

The tables below show the defaults: read `Super` as the leader and `Alt` as the
secondary leader.

### `notion` profile (Vim-style)

| Binding | Action |
|---|---|
| `Super+Return` | Terminal |
| `Super+p` | Launcher (open windows + apps) |
| `Super+c` | Close focused window |
| `Super+f` | Fullscreen toggle |
| `Super+h/j/k/l` | Focus left/down/up/right |
| `Super+Shift+h/j/k/l` | Move window (cross-monitor) |
| `Super+s` | Split horizontal |
| `Super+v` | Split vertical |
| `Super+t` | Toggle split orientation |
| `Super+Shift+t` | Toggle floating split |
| `Super+x` | Remove empty frame |
| `Super+Tab` / `Super+Shift+Tab` | Next / previous tab |
| `Super+1..6` | Switch workspace |
| `Super+Shift+1..6` | Move window to workspace |
| `Super+g` / `Super+Shift+g` | Bind app / toggle exclusive binding |
| `Super+Shift+f` | Toggle floating |
| `Super+R` | Enter / exit resize mode |
| `Super+Shift+R` | Reload configuration |
| `Super+Shift+e` | Exit WM |

### `i3_neo` profile (Neo layout)

| Binding | Action |
|---|---|
| `Super+Space` | Terminal |
| `Super+Return` | Fullscreen toggle |
| `Super+o` | Launcher (open windows + apps) |
| `Super+c` | Close focused window |
| `Super+i/a/l/e` | Focus (Neo directions) |
| `Super+Arrow keys` | Focus in the arrow direction |
| `Super+Shift+i/a/l/e` | Move window |
| `Super+Shift+Arrow keys` | Move window in the arrow direction |
| `Super+w` | Split horizontal |
| `Super+v` | Split vertical |
| `Super+t` | Toggle split orientation |
| `Super+Shift+t` | Toggle floating split |
| `Super+n/p` | Next / previous tab |
| `Super+1..4` | Workspaces (primary) |
| `Alt+1..3` | Workspaces (secondary) |
| `Super+Shift+1..4`, `Alt+Shift+1..3` | Move window to workspace |
| `Super+f` / `Super+Shift+f` | Bind app / toggle exclusive binding |
| `Super+Shift+Space` | Toggle floating |
| `Super+R` | Enter / exit resize mode |
| `Super+Shift+c` | Reload configuration |
| `Super+Shift+r` | Restart WM |

### Mouse

| Binding | Action |
|---|---|
| `Super+LMB drag` | Move window (tiled: between frames with preview; floating: reposition) |
| `Super+RMB drag` | Resize split boundaries or floating windows (nearest corner) |
| Click tab bar | Switch tab |
| Hover | Focus follows mouse |

### Resize mode

Enter with `Super+R`. Arrow keys move split boundaries in absolute directions (Up always moves the boundary up, regardless of which side of the split you're on). `Super+R` or `Escape` to exit.

## IPC

Unix socket at `$XDG_RUNTIME_DIR/notion-river.sock`. Use `notion-ctl`:

```sh
notion-ctl list-windows                         # JSON list of all windows
notion-ctl list-workspaces                      # JSON list of workspaces
notion-ctl focus-window <id>                    # Focus window (switches workspace if needed)
notion-ctl focus-window-by-identifier <id>      # Focus by River's stable identifier
notion-ctl switch-workspace <name>              # Switch to workspace
notion-ctl move-workspace term laptop           # Move term to the laptop now
notion-ctl move-workspace DP-2                  # Move the focused workspace
notion-ctl subscribe-workspaces                 # Stream all workspace state changes (waybar)
notion-ctl subscribe-workspace <name>           # Stream single workspace state (waybar)
notion-ctl subscribe-output <output>            # Stream state for one output
notion-ctl subscribe-modifiers <modifiers>      # Stream modifier press/release events
notion-ctl bind <app_id> <ws> <frame> [WxH]    # Bind app to frame
notion-ctl unbind <app_id>                      # Remove binding
notion-ctl set-fixed-dimensions <app_id> <WxH|clear> # Set or clear fixed window size
notion-ctl save-monitors                         # Persist current monitor layout
notion-ctl forget-monitors                       # Forget saved layout for current monitor set
notion-ctl toggle-floating-split                 # Toggle floating mode on focused split
notion-ctl set-log-level <level>                 # Change daemon log level (error|warn|info|debug|trace)
notion-ctl get-log-level                         # Show current daemon log level
```

### Moving a workspace between monitors

`notion-ctl move-workspace [workspace] <output>` moves and focuses one workspace
immediately. Omit the workspace name to move the focused workspace. Output matchers
are connector names (`eDP-1`, `DP-2`), `laptop`, `center`, `portrait`, or a logical
position such as `0,0`. Workspace names containing spaces can be quoted.

The destination's previous workspace becomes hidden; it is **not swapped** onto
another monitor. The source monitor is left empty, and other workspaces stay put.
Splits, tabs, and windows move together. Invalid workspace/output names fail without
changing the layout. No config file or saved monitor preference is modified.

The workspace remembers its new output for this session, including when switched
away and back. Disconnecting that output or restarting the WM restores normal
configured output selection. To bind this operation to a key, use the
`move_workspace_to_output` action with an output matcher in `args`.

### Event-driven waybar

Instead of polling, waybar modules use `subscribe-workspace` for zero-overhead updates:

```jsonc
"custom/ws-main": {
    "exec": "notion-ctl subscribe-workspace main",
    "return-type": "json",
    "restart-interval": 3,
    "on-click": "notion-ctl switch-workspace main"
}
```

### Modifier subscriptions

`notion-ctl subscribe-modifiers <name>` streams JSON lines whenever the selected
modifiers are pressed or released:

```sh
notion-ctl subscribe-modifiers leader
notion-ctl subscribe-modifiers super,secondary_leader,ctrl
```

Each line has the form:

```json
{"state":"pressed","type":"leader","key":"super"}
{"state":"released","type":"leader","key":"super"}
```

- `state`: `"pressed"` or `"released"`
- `type`: `"leader"`, `"secondary_leader"`, or `"none"`
- `key`: canonical modifier name (`shift`, `ctrl`, `alt`, `mod3`, `super`, `mod5`),
  or a `+`-joined mask such as `ctrl+alt` for a combined trigger

On connect, one initial line is sent per requested trigger with the current
tracked state (`released` when the state is not known yet or the session is
locked). This lets consumers resynchronise after reconnecting.

Valid names are the individual modifiers `shift`, `ctrl`/`control`, `alt`/`mod1`,
`super`/`mod4`/`logo`, `mod3`, and `mod5`, plus the functional names `leader` and
`secondary_leader`. Comma-separated combinations are accepted; duplicates and
aliases collapse to the same modifier. For a combined leader such as
`leader = "ctrl+alt"`, `leader` reports pressed only when both keys are held
simultaneously, and released when either key is released. A modifier that is
neither leader nor secondary leader reports type `"none"`.

Modifier events from all seats are merged into one stream without a seat
identifier, so consumers currently assume a single-seat setup. While the
session is locked, active triggers receive a synthetic `released` event and
further modifier events are suppressed until unlock. Only modifiers currently
requested by a subscriber are watched, so subscribing to `shift` or `ctrl` adds
a WM manage/render round trip to normal typing. Changing `leader` or
`secondary_leader` requires a WM restart, not a config reload.

`subscribe-modifiers` requires River's `river_xkb_bindings_v1` protocol v3
(`modifiers_watch`). On older River builds the command returns an error while
the rest of the WM continues to work. If the subscription fails (for example on
old River or an invalid modifier name), `notion-ctl` prints the `ERR` line to
stderr and exits with status 1.

An example Waybar script showing/hiding an overlay while the leader is held is
installed at
`/usr/share/notion-river/examples/waybar/toggle-viz-on-leader-held.sh` (source:
`config-examples/waybar/toggle-viz-on-leader-held.sh`). It tracks visibility
locally and reconnects after a WM restart.

## Configuration

### Appearance

All tab bar and border colors are configurable in `config.toml` under `[appearance]`:

| Key | Description |
|---|---|
| `active_border` | Border color for focused frame |
| `inactive_border` | Border color for unfocused frames |
| `tab_focused_active` | Tab background when focused + active |
| `tab_active` | Tab background when active but unfocused |
| `tab_inactive` | Tab background for non-active tabs |
| `tab_separator` | Color between tabs |
| `tab_underline_focused` | Underline on active tab (focused) |
| `tab_underline_unfocused` | Underline on active tab (unfocused) |
| `tab_text_active` | Text color for active tab |
| `tab_text_inactive` | Text color for inactive tabs |
| `empty_focused` | Empty frame indicator (focused) |
| `empty_unfocused` | Empty frame indicator (unfocused) |
| `monitor_colors` | Per-monitor accent colors for waybar |

## Releasing

Commit the release changes, then tag and push `vX.Y.Z`. The tag-triggered
package workflow uses that tag as the package version and publishes the `.deb`,
openSUSE Tumbleweed `.rpm` (including debug packages), and `linux-amd64.tar.gz`
release assets.

## License

MIT — see [LICENSE](LICENSE)
