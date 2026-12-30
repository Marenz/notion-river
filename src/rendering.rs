//! Layout application and rendering: window management (dimensions, focus,
//! visibility) and position/border/decoration drawing.

use wayland_client::protocol::{wl_compositor::WlCompositor, wl_shm::WlShm};
use wayland_client::{Proxy, QueueHandle};
use std::collections::HashSet;

use crate::decorations::TAB_BAR_HEIGHT;
use crate::layout::{FrameId, Rect};
use crate::protocol::river_window_manager_v1::RiverWindowManagerV1;
use crate::protocol::river_window_v1::Edges;
use crate::wm::{AppData, LayerShellFocus, WindowManager};

/// Whether the WM should emit `focus_window` / `clear_focus` on a seat during
/// this manage cycle given its current `river_layer_shell_seat_v1` focus state.
///
/// - `LayerShellFocus::None`: always apply WM focus.
/// - `LayerShellFocus::NonExclusive`: preserve the on-demand layer-shell
///   surface's focus unless the user explicitly reclaimed focus (e.g. clicked a
///   window/tab/empty frame, triggered a focus/window action, or a dialog popped up).
/// - `LayerShellFocus::Exclusive`: River ignores WM focus requests until
///   `focus_non_exclusive` / `focus_none`.
pub(crate) fn should_apply_seat_focus(
    layer_shell_focus: LayerShellFocus,
    reclaim_layer_shell_focus: bool,
) -> bool {
    match layer_shell_focus {
        LayerShellFocus::None => true,
        LayerShellFocus::NonExclusive => reclaim_layer_shell_focus,
        LayerShellFocus::Exclusive => false,
    }
}

/// Border and resize-overlay accent color used in keyboard resize mode.
pub(crate) const RESIZE_MODE_BORDER_HEX: &str = "#ff9e64";

/// Logical client dimensions proposed to a tiled window inside `rect`.
pub(crate) fn tiled_window_dimensions(
    rect: Rect,
    border: i32,
    fixed: Option<(i32, i32)>,
) -> (i32, i32) {
    if let Some((fw, fh)) = fixed {
        (fw, fh)
    } else {
        let bw = border * 2;
        (
            (rect.width - bw).max(0),
            (rect.height - bw - TAB_BAR_HEIGHT).max(0),
        )
    }
}

/// Content clip box dimensions `(width, height)` for a tiled window inside
/// `rect`. Returns `(0, 0)` (clipping disabled) when `fixed` dimensions are
/// configured so fixed-dimension bindings are never cropped; otherwise always
/// returns at least `1×1` because River treats `0` as "disable clip".
pub(crate) fn tiled_content_clip_box(
    rect: Rect,
    border: i32,
    fixed: Option<(i32, i32)>,
) -> (i32, i32) {
    if fixed.is_some() {
        (0, 0)
    } else {
        let bw = border * 2;
        (
            (rect.width - bw).max(1),
            (rect.height - bw - TAB_BAR_HEIGHT).max(1),
        )
    }
}

/// Pixel mismatch threshold for retrying a tiled configure once after initial
/// map. Large enough to ignore terminal cell-grid rounding (e.g. Contour),
/// small enough to catch clients that clamp their initial size to another
/// output before receiving `wl_surface.enter` (e.g. Qt6/Telegram).
pub(crate) const POST_MAP_REPROPOSE_TOLERANCE: i32 = 32;

/// Whether a newly mapped tiled window's committed size diverges enough from
/// its proposed frame size to warrant a single post-map configure retry.
pub(crate) fn needs_post_map_repropose(
    actual_w: i32,
    actual_h: i32,
    proposed_w: i32,
    proposed_h: i32,
) -> bool {
    proposed_w > 0
        && proposed_h > 0
        && ((actual_w - proposed_w).abs() > POST_MAP_REPROPOSE_TOLERANCE
            || (actual_h - proposed_h).abs() > POST_MAP_REPROPOSE_TOLERANCE)
}

impl WindowManager {
    pub(crate) fn apply_window_management(&mut self, _wm_proxy: &RiverWindowManagerV1) {
        let gap = self.config.general.gap as i32;
        let border = self.config.general.border_width;

        // For each visible workspace, calculate layout and apply dimensions
        for ws in &self.workspaces.workspaces {
            let output = match ws.active_output.and_then(|oid| self.workspaces.output(oid)) {
                Some(o) => o,
                None => continue, // workspace not visible
            };

            let area = output.usable_rect();
            let frame_layouts = ws.root.calculate_layout(area, gap);

            for (frame_id, rect) in &frame_layouts {
                if let Some(frame) = ws.root.find_frame(*frame_id) {
                    if let Some(active_win) = frame.active_window() {
                        let wid = active_win.window_id;
                        // Check for fixed dimensions from app bindings
                        let frame_idx = ws
                            .root
                            .all_frame_ids()
                            .iter()
                            .position(|id| *id == *frame_id);
                        let fixed = frame_idx.and_then(|fi| {
                            self.app_bindings.fixed_dimensions_for(
                                &active_win.app_id,
                                &ws.name,
                                fi,
                            )
                        });
                        let (pw, ph) = tiled_window_dimensions(*rect, border as i32, fixed);
                        // Only propose dimensions when they actually changed —
                        // avoids triggering client-side resize popups on every
                        // render cycle (e.g. contour's size_indicator_on_resize).
                        // Also allow a single post-map retry when a client
                        // initially mapped far from its proposed size (e.g. Qt6
                        // clamping to primaryScreen before wl_surface.enter).
                        if let Some(win) = self.windows.iter_mut().find(|w| w.id == wid) {
                            let post_map_mismatch = win.needs_post_map_repropose
                                && needs_post_map_repropose(win.width, win.height, pw, ph);
                            win.needs_post_map_repropose = false;
                            if !win.fullscreen {
                                let dims_changed = pw != win.last_proposed_width
                                    || ph != win.last_proposed_height;
                                if dims_changed || post_map_mismatch {
                                    win.proxy.propose_dimensions(pw, ph);
                                    win.last_proposed_width = pw;
                                    win.last_proposed_height = ph;
                                    // Leave bounds at 0 before first map so that a
                                    // post-map retry transitions bounds 0 -> (pw, ph),
                                    // guaranteeing River's needsConfigure() emits a
                                    // fresh xdg_toplevel.configure after wl_surface.enter.
                                    if win.width > 0
                                        && win.height > 0
                                        && (pw != win.last_bounds_width
                                            || ph != win.last_bounds_height)
                                    {
                                        win.proxy.set_dimension_bounds(pw, ph);
                                        win.last_bounds_width = pw;
                                        win.last_bounds_height = ph;
                                    }
                                }
                            }
                        }
                    }
                    // Hide non-active tabs
                    for (i, win_ref) in frame.windows.iter().enumerate() {
                        if let Some(win) = self.windows.iter().find(|w| w.id == win_ref.window_id) {
                            if i == frame.active_tab {
                                win.proxy.show();
                            } else {
                                win.proxy.hide();
                            }
                        }
                    }
                }
            }
        }

        // Clear any leftover post-map retry flags on hidden tabs/workspaces so
        // they cannot fire unexpectedly much later.
        for win in &mut self.windows {
            win.needs_post_map_repropose = false;
        }

        // Manage floating windows: propose dimensions + show
        // Recenter windows that just got their first real dimensions.
        // Auto-focus newly positioned floating windows.
        let focused_ws = &self.workspaces.workspaces[self.workspaces.focused_workspace.0];
        let float_area = focused_ws
            .active_output
            .and_then(|oid| self.workspaces.output(oid))
            .map(|o| o.usable_rect());
        let mut newly_positioned_float: Option<u64> = None;
        let visible_frame_ids: HashSet<FrameId> = self
            .workspaces
            .visible_workspaces()
            .iter()
            .flat_map(|ws| ws.root.all_frame_ids())
            .collect();
        let now = std::time::Instant::now();
        let active_floating_resizes: HashSet<u64> = self
            .seats
            .values()
            .filter_map(|s| {
                (!s.op_release)
                    .then_some(&s.op)
                    .and_then(|op| match op {
                        crate::wm::SeatOp::ResizeFloating { window_id, .. } => Some(*window_id),
                        _ => None,
                    })
            })
            .collect();
        for win in &mut self.windows {
            if win.floating {
                let on_visible_workspace = win
                    .frame_id
                    .is_some_and(|frame_id| visible_frame_ids.contains(&frame_id));
                if !on_visible_workspace {
                    win.proxy.hide();
                    continue;
                }
                if !active_floating_resizes.contains(&win.id)
                    && win.float_target_set_at.is_some_and(|t| {
                        now.saturating_duration_since(t) >= crate::wm::FLOAT_TARGET_SETTLE_WINDOW
                    })
                {
                    win.clear_float_resize_state();
                }
                if win.last_bounds_width != 0 || win.last_bounds_height != 0 {
                    win.proxy.set_dimension_bounds(0, 0);
                    win.last_bounds_width = 0;
                    win.last_bounds_height = 0;
                }
                if win.width > 0 && win.height > 0 {
                    // Recenter if the window hasn't been positioned with its
                    // current non-fullscreen dims yet (wait until any pending
                    // fullscreen-exit target size settles so we don't center
                    // stale fullscreen dimensions).
                    if !win.float_positioned
                        && win.float_target_size.is_none()
                        && let Some(area) = float_area
                    {
                        win.position_floating(area);
                        win.float_positioned = true;
                        if win.floating_kind.should_auto_focus() {
                            newly_positioned_float = Some(win.id);
                        }
                    }
                    // Don't override a fullscreen floating window's proposed
                    // output dimensions back to its old small size. When the WM
                    // has an explicit target size (interactive resize or
                    // restoring pre-fullscreen geometry), propose that instead
                    // of the client's stale dimensions.
                    if !win.fullscreen {
                        let (target_w, target_h) =
                            win.float_target_size.unwrap_or((win.width, win.height));
                        if target_w != win.last_proposed_width
                            || target_h != win.last_proposed_height
                        {
                            win.proxy.propose_dimensions(target_w, target_h);
                            win.last_proposed_width = target_w;
                            win.last_proposed_height = target_h;
                        }
                    }
                    win.proxy.show();
                } else if !win.fullscreen {
                    // Client hasn't committed dimensions yet — propose 0,0 to let
                    // the client pick, but don't show until we have real dimensions.
                    if win.last_proposed_width != 0 || win.last_proposed_height != 0 {
                        win.proxy.propose_dimensions(0, 0);
                        win.last_proposed_width = 0;
                        win.last_proposed_height = 0;
                    }
                }
            }
        }
        // Auto-focus the most recently positioned floating window + warp cursor to it
        if let Some(fid) = newly_positioned_float {
            self.focused_floating = Some(fid);
            self.reclaim_layer_shell_focus = true;
            if let Some(win) = self.windows.iter().find(|w| w.id == fid) {
                let cx = win.float_x + win.width / 2;
                let cy = win.float_y + win.height / 2;
                for seat in self.seats.values() {
                    seat.proxy.pointer_warp(cx, cy);
                }
            }
        }

        // Hide windows on non-visible workspaces
        for win in &self.windows {
            if let Some(frame_id) = win.frame_id {
                let in_visible_ws = self
                    .workspaces
                    .visible_workspaces()
                    .iter()
                    .any(|ws| ws.root.find_frame(frame_id).is_some());
                if !in_visible_ws {
                    win.proxy.hide();
                }
            }
        }

        // Focus: floating window takes priority if one is active
        // Clean up focused_floating if the window no longer exists or isn't floating
        if let Some(fid) = self.focused_floating {
            let still_valid = self
                .windows
                .iter()
                .find(|w| w.id == fid)
                .is_some_and(|w| w.floating && !w.closed);
            if !still_valid {
                self.focused_floating = None;
            }
        }

        let reclaim = self.reclaim_layer_shell_focus;
        if let Some(float_id) = self.focused_floating {
            if let Some(win) = self.windows.iter().find(|w| w.id == float_id) {
                for seat in self.seats.values() {
                    if should_apply_seat_focus(seat.layer_shell_focus, reclaim) {
                        seat.proxy.focus_window(&win.proxy);
                    }
                }
            }
        } else {
            let ws = &self.workspaces.workspaces[self.workspaces.focused_workspace.0];
            let frame_id = ws.focused_frame;
            if let Some(frame) = ws.root.find_frame(frame_id) {
                if let Some(active_win) = frame.active_window() {
                    let wid = active_win.window_id;
                    if let Some(win) = self.windows.iter().find(|w| w.id == wid) {
                        for seat in self.seats.values() {
                            if should_apply_seat_focus(seat.layer_shell_focus, reclaim) {
                                seat.proxy.focus_window(&win.proxy);
                            }
                        }
                    }
                } else {
                    // Empty frame — clear focus
                    for seat in self.seats.values() {
                        if should_apply_seat_focus(seat.layer_shell_focus, reclaim) {
                            seat.proxy.clear_focus();
                        }
                    }
                }
            }
        }
    }

    pub(crate) fn apply_layout_positions(
        &mut self,
        wm_proxy: &RiverWindowManagerV1,
        shm: Option<&WlShm>,
        compositor: Option<&WlCompositor>,
        viewporter: Option<&crate::protocol::wp_viewporter::WpViewporter>,
        qh: &QueueHandle<AppData>,
    ) {
        // A window may have acquired a tab bar before late dialog metadata
        // converted it to floating. Decorations are attached to the client,
        // so leaving one alive makes the old full-width bar follow the dialog.
        let tiled_ids: Vec<u64> = self.windows.iter()
            .filter(|win| !win.floating && !win.closed)
            .map(|win| win.id)
            .collect();
        self.decorations.cleanup(&tiled_ids);

        let gap = self.config.general.gap as i32;
        let border = self.config.general.border_width as i32;
        let tab_bar_h = TAB_BAR_HEIGHT;
        let active_color = parse_hex_color(&self.config.appearance.active_border);
        let inactive_color = parse_hex_color(&self.config.appearance.inactive_border);

        let focused_ws_id = self.workspaces.focused_workspace;
        let focused_frame_id = self.workspaces.workspaces[focused_ws_id.0].focused_frame;

        // Collect draw commands to avoid borrow conflicts
        struct DrawCmd {
            window_id: u64,
            win_idx: usize,
            frame_id: FrameId,
            rect_x: i32,
            rect_y: i32,
            rect_width: i32,
            rect_height: i32,
            fixed_dimensions: Option<(i32, i32)>,
            is_focused: bool,
            border_color: (u32, u32, u32, u32),
            fractional_scale: f64,
        }
        let mut draw_cmds: Vec<DrawCmd> = Vec::new();

        for ws in &self.workspaces.workspaces {
            let output = match ws.active_output.and_then(|oid| self.workspaces.output(oid)) {
                Some(o) => o,
                None => continue,
            };

            let area = output.usable_rect();
            let frame_layouts = ws.root.calculate_layout(area, gap);

            // Resize mode indicator color (bright orange)
            let resize_color = parse_hex_color(RESIZE_MODE_BORDER_HEX);
            let in_resize_mode = self.mode == crate::wm::InputMode::Resize;

            for (frame_id, rect) in &frame_layouts {
                if let Some(frame) = ws.root.find_frame(*frame_id)
                    && let Some(active_win) = frame.active_window()
                {
                    let is_focused = *frame_id == focused_frame_id;
                    let color = if is_focused && in_resize_mode {
                        resize_color
                    } else if is_focused {
                        active_color
                    } else {
                        inactive_color
                    };

                    if let Some((idx, _)) = self
                        .windows
                        .iter()
                        .enumerate()
                        .find(|(_, w)| w.id == active_win.window_id)
                    {
                        let frame_idx = ws
                            .root
                            .all_frame_ids()
                            .iter()
                            .position(|id| *id == *frame_id);
                        let fixed_dimensions = frame_idx.and_then(|fi| {
                            self.app_bindings.fixed_dimensions_for(
                                &active_win.app_id,
                                &ws.name,
                                fi,
                            )
                        });
                        draw_cmds.push(DrawCmd {
                            window_id: active_win.window_id,
                            win_idx: idx,
                            frame_id: *frame_id,
                            rect_x: rect.x,
                            rect_y: rect.y,
                            rect_width: rect.width,
                            rect_height: rect.height,
                            fixed_dimensions,
                            is_focused,
                            border_color: color,
                            fractional_scale: output.fractional_scale(),
                        });
                    }
                }
            }
        }

        // In a floating split the two halves may overlap, so the focused half
        // must be drawn on top. Reorder only when focus is actually inside a
        // floating split; normal tiled stacking order stays exactly as before.
        let focused_in_floating = self.workspaces.workspaces[focused_ws_id.0]
            .root
            .floating_split_path(focused_frame_id)
            .is_some();
        if focused_in_floating {
            // Stable sort: the focused command moves last, everything else
            // keeps its relative order.
            draw_cmds.sort_by_key(|c| c.is_focused);
        }

        // Execute draw commands
        for cmd in &draw_cmds {
            let win = &self.windows[cmd.win_idx];
            // Position window below the tab bar
            win.node
                .set_position(cmd.rect_x + border, cmd.rect_y + border + tab_bar_h);
            win.node.place_top();

            // Clip window content to the frame's inner area so clients whose
            // minimum size exceeds a narrowed frame (or that lag mid-resize)
            // cannot bleed into adjacent frames or monitors. River places
            // borders around the clipped intersection and excludes decorations.
            // Fixed-dimension app bindings pass (0, 0) to disable clipping so
            // their explicit dimensions are never cropped.
            let (clip_w, clip_h) = tiled_content_clip_box(
                Rect::new(cmd.rect_x, cmd.rect_y, cmd.rect_width, cmd.rect_height),
                border,
                cmd.fixed_dimensions,
            );
            win.proxy.set_content_clip_box(0, 0, clip_w, clip_h);

            // Borders
            let all_edges = Edges::Left | Edges::Right | Edges::Top | Edges::Bottom;
            win.proxy.set_borders(
                all_edges,
                border,
                cmd.border_color.0,
                cmd.border_color.1,
                cmd.border_color.2,
                cmd.border_color.3,
            );
        }

        // Collect empty frames
        struct EmptyCmd {
            frame_id: FrameId,
            rect: crate::layout::Rect,
            is_focused: bool,
        }
        let mut empty_cmds: Vec<EmptyCmd> = Vec::new();

        for ws in &self.workspaces.workspaces {
            let output = match ws.active_output.and_then(|oid| self.workspaces.output(oid)) {
                Some(o) => o,
                None => continue,
            };
            let area = output.usable_rect();
            let frame_layouts = ws.root.calculate_layout(area, gap);
            for (frame_id, rect) in &frame_layouts {
                if let Some(frame) = ws.root.find_frame(*frame_id)
                    && frame.is_empty()
                {
                    empty_cmds.push(EmptyCmd {
                        frame_id: *frame_id,
                        rect: *rect,
                        is_focused: *frame_id == focused_frame_id,
                    });
                }
            }
        }

        // Draw tab bars and empty frame indicators
        if let (Some(shm), Some(compositor)) = (shm, compositor) {
            for cmd in &draw_cmds {
                let frame = self
                    .workspaces
                    .workspaces
                    .iter()
                    .find_map(|ws| ws.root.find_frame(cmd.frame_id));

                if let Some(frame) = frame {
                    let frame_location = self
                        .workspaces
                        .workspaces
                        .iter()
                        .find_map(|ws| {
                            let ids = ws.root.all_frame_ids();
                            ids.iter()
                                .position(|id| *id == cmd.frame_id)
                                .map(|fi| (ws.name.as_str(), fi))
                        });

                    let bound_tabs: Vec<bool> = if let Some((workspace_name, frame_index)) = frame_location {
                        frame
                            .windows
                            .iter()
                            .map(|win_ref| {
                                self.app_bindings.is_app_bound_at(
                                    &win_ref.app_id,
                                    workspace_name,
                                    frame_index,
                                )
                            })
                            .collect()
                    } else {
                        vec![false; frame.windows.len()]
                    };

                    // Compute hovered tab index if pointer is on this decoration.
                    // surface_x is in surface-local coords (unscaled).
                    let hovered_tab = self.hover_surface_id.and_then(|sid| {
                        let dec = self.decorations.decorations.get(&cmd.window_id)?;
                        if dec.surface.id().protocol_id() != sid {
                            return None;
                        }
                        let num_tabs = frame.windows.len();
                        if num_tabs <= 1 {
                            return None;
                        }
                        let tab_width = cmd.rect_width as f64 / num_tabs as f64;
                        let idx = (self.hover_surface_x / tab_width) as usize;
                        Some(idx.min(num_tabs - 1))
                    });

                    let win = &self.windows[cmd.win_idx];
                    self.decorations.draw_tab_bar(
                        cmd.window_id,
                        &win.proxy,
                        frame,
                        cmd.rect_width,
                        border,
                        cmd.is_focused,
                        &bound_tabs,
                        cmd.fractional_scale,
                        hovered_tab,
                        &self.colors,
                        shm,
                        compositor,
                        viewporter,
                        qh,
                    );
                }
            }

            // Draw empty frame indicators
            let empty_ids: Vec<FrameId> = empty_cmds.iter().map(|c| c.frame_id).collect();
            for cmd in &empty_cmds {
                self.empty_frames.draw_empty_frame(
                    cmd.frame_id,
                    cmd.rect,
                    cmd.is_focused,
                    &self.colors,
                    shm,
                    compositor,
                    wm_proxy,
                    qh,
                );
            }
            self.empty_frames.cleanup(&empty_ids);
        }

        // Position and style visible floating windows (only if they have real dimensions)
        let float_border_active = parse_hex_color(&self.config.appearance.active_border);
        let float_border_inactive = parse_hex_color(&self.config.appearance.inactive_border);
        let visible_frame_ids: HashSet<FrameId> = self
            .workspaces
            .visible_workspaces()
            .iter()
            .flat_map(|ws| ws.root.all_frame_ids())
            .collect();
        for win in &self.windows {
            if !win.floating || win.width <= 0 || win.height <= 0 {
                continue;
            }
            if !win
                .frame_id
                .is_some_and(|fid| visible_frame_ids.contains(&fid))
            {
                continue;
            }
            win.node.set_position(win.float_x, win.float_y);
            win.node.place_top();
            // Floating windows are not constrained to a tiled frame; clear any
            // previous tiled content clip box (e.g. after ToggleFloat).
            win.proxy.set_content_clip_box(0, 0, 0, 0);
            if win.fullscreen {
                win.proxy.set_borders(Edges::None, 0, 0, 0, 0, 0);
            } else {
                let all_edges = Edges::Left | Edges::Right | Edges::Top | Edges::Bottom;
                let border_color = if self.focused_floating == Some(win.id) {
                    float_border_active
                } else {
                    float_border_inactive
                };
                win.proxy.set_borders(
                    all_edges,
                    border,
                    border_color.0,
                    border_color.1,
                    border_color.2,
                    border_color.3,
                );
            }
        }
    }
}

// ── Helpers ──────────────────────────────────────────────────────────────

/// Parse "#RRGGBB" or "#RRGGBBAA" to (r, g, b, a) as 32-bit RGBA values.
/// River expects pre-multiplied alpha, 32-bit per channel (scaled from 8-bit).
fn parse_hex_color(hex: &str) -> (u32, u32, u32, u32) {
    let hex = hex.trim_start_matches('#');
    let (r, g, b, a) = match hex.len() {
        6 => {
            let r = u8::from_str_radix(&hex[0..2], 16).unwrap_or(0);
            let g = u8::from_str_radix(&hex[2..4], 16).unwrap_or(0);
            let b = u8::from_str_radix(&hex[4..6], 16).unwrap_or(0);
            (r, g, b, 255u8)
        }
        8 => {
            let r = u8::from_str_radix(&hex[0..2], 16).unwrap_or(0);
            let g = u8::from_str_radix(&hex[2..4], 16).unwrap_or(0);
            let b = u8::from_str_radix(&hex[4..6], 16).unwrap_or(0);
            let a = u8::from_str_radix(&hex[6..8], 16).unwrap_or(255);
            (r, g, b, a)
        }
        _ => (80, 80, 80, 255),
    };
    // Scale 8-bit to 32-bit range and pre-multiply alpha
    let a32 = (a as u32) * 0x01010101;
    let scale = a as u32;
    let r32 = (r as u32 * scale / 255) * 0x01010101;
    let g32 = (g as u32 * scale / 255) * 0x01010101;
    let b32 = (b as u32 * scale / 255) * 0x01010101;
    (r32, g32, b32, a32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::layout::{SplitNode, WindowRef};
    use crate::protocol::river_node_v1::RiverNodeV1;
    use crate::protocol::river_window_v1::RiverWindowV1;
    use crate::wm::{FloatingKind, ManagedWindow};
    use crate::workspace::{Output, OutputId, WorkspaceManager};
    use wayland_client::Connection;

    #[test]
    fn tiled_content_clip_box_subtracts_borders_and_tab_bar_and_clamps_to_at_least_one() {
        assert_eq!(
            tiled_content_clip_box(Rect::new(0, 0, 300, 1406), 2, None),
            (296, 1406 - 4 - TAB_BAR_HEIGHT)
        );
        // Tiny frame must still clamp to >= 1×1 because 0 disables clipping in River.
        assert_eq!(
            tiled_content_clip_box(Rect::new(0, 0, 2, 10), 2, None),
            (1, 1)
        );
        // Fixed-dimension app bindings must disable clipping so they are not cropped.
        assert_eq!(
            tiled_content_clip_box(Rect::new(0, 0, 300, 1406), 2, Some((1920, 1080))),
            (0, 0)
        );
    }

    #[test]
    fn floating_window_clears_dimension_bounds() {
        let (socket, _peer) = std::os::unix::net::UnixStream::pair().unwrap();
        let conn = Connection::from_socket(socket).unwrap();
        let backend = conn.backend().downgrade();
        let wm_proxy = RiverWindowManagerV1::inert(backend.clone());

        let mut wm = WindowManager::new(Config::default());
        wm.workspaces = WorkspaceManager::new(&wm.config.workspaces, 0.5);
        wm.workspaces.outputs.clear();
        let mut out = Output::new(OutputId(1));
        out.width = 1920;
        out.height = 1080;
        wm.workspaces.outputs.push(out);

        let root = SplitNode::single_frame();
        let fid = root.first_frame_id();
        let ws = &mut wm.workspaces.workspaces[0];
        ws.active_output = Some(OutputId(1));
        ws.focused_frame = fid;
        ws.root = root;
        wm.workspaces.focused_workspace = ws.id;

        wm.windows.push(ManagedWindow {
            proxy: RiverWindowV1::inert(backend.clone()),
            node: RiverNodeV1::inert(backend.clone()),
            id: 77,
            app_id: "foot".into(),
            title: "term".into(),
            identifier: None,
            width: 800,
            height: 600,
            min_width: 0,
            min_height: 0,
            max_width: 0,
            max_height: 0,
            last_proposed_width: 1916,
            last_proposed_height: 1052,
            last_bounds_width: 1916,
            last_bounds_height: 1052,
            needs_post_map_repropose: true,
            new: false,
            closed: false,
            frame_id: Some(fid),
            floating: true,
            fullscreen: false,
            fullscreen_output: None,
            pending_fullscreen_request: None,
            capture_sessions: 0,
            prefers_ssd: true,
            floating_kind: FloatingKind::Dialog,
            float_x: 100,
            float_y: 100,
            pre_fullscreen_float: None,
            float_target_size: None,
            float_target_set_at: None,
            float_last_committed_mismatch: None,
            float_resize_anchor: None,
            float_positioned: true,
            pointer_move_requested: None,
            pointer_resize_requested: None,
            pointer_resize_requested_edges: Edges::None,
        });

        wm.apply_window_management(&wm_proxy);
        assert_eq!(
            (wm.windows[0].last_bounds_width, wm.windows[0].last_bounds_height),
            (0, 0)
        );
        assert!(!wm.windows[0].needs_post_map_repropose);
    }

    #[test]
    fn post_map_repropose_ignores_terminal_rounding_and_catches_large_mismatch() {
        // Terminal snapping to character cells (~8..17px off) should not trigger retry.
        assert!(!needs_post_map_repropose(916, 1367, 924, 1378));
        assert!(!needs_post_map_repropose(1436, 1233, 1436, 1233));
        // Unproposed window must not trigger retry.
        assert!(!needs_post_map_repropose(1280, 800, 0, 0));
        // Client clamping initial map size to a smaller primary output (e.g. 1280×800 in 1436×1233).
        assert!(needs_post_map_repropose(1280, 800, 1436, 1233));
        // Client refusing to shrink below minimum width (e.g. 500px in 296px frame).
        assert!(needs_post_map_repropose(500, 1378, 296, 1378));
    }

    #[test]
    fn post_map_repropose_retries_once_with_bounds_then_clears() {
        let (socket, _peer) = std::os::unix::net::UnixStream::pair().unwrap();
        let conn = Connection::from_socket(socket).unwrap();
        let backend = conn.backend().downgrade();
        let wm_proxy = RiverWindowManagerV1::inert(backend.clone());

        let mut wm = WindowManager::new(Config::default());
        wm.config.general.gap = 4;
        wm.config.general.border_width = 2;
        wm.workspaces = WorkspaceManager::new(&wm.config.workspaces, 0.5);
        wm.workspaces.outputs.clear();
        let mut out = Output::new(OutputId(1));
        out.width = 1440;
        out.height = 1261;
        wm.workspaces.outputs.push(out);

        let mut root = SplitNode::single_frame();
        let fid = root.first_frame_id();
        root.find_frame_mut(fid).unwrap().add_window(WindowRef {
            window_id: 99,
            app_id: "org.telegram.desktop".into(),
            title: "Telegram".into(),
        });
        let ws = &mut wm.workspaces.workspaces[0];
        ws.active_output = Some(OutputId(1));
        ws.focused_frame = fid;
        ws.root = root;
        wm.workspaces.focused_workspace = ws.id;

        wm.windows.push(ManagedWindow {
            proxy: RiverWindowV1::inert(backend.clone()),
            node: RiverNodeV1::inert(backend.clone()),
            id: 99,
            app_id: "org.telegram.desktop".into(),
            title: "Telegram".into(),
            identifier: None,
            width: 0,
            height: 0,
            min_width: 0,
            min_height: 0,
            max_width: 0,
            max_height: 0,
            last_proposed_width: 0,
            last_proposed_height: 0,
            last_bounds_width: 0,
            last_bounds_height: 0,
            needs_post_map_repropose: false,
            new: false,
            closed: false,
            frame_id: Some(fid),
            floating: false,
            fullscreen: false,
            fullscreen_output: None,
            pending_fullscreen_request: None,
            capture_sessions: 0,
            prefers_ssd: true,
            floating_kind: FloatingKind::Dialog,
            float_x: 0,
            float_y: 0,
            pre_fullscreen_float: None,
            float_target_size: None,
            float_target_set_at: None,
            float_last_committed_mismatch: None,
            float_resize_anchor: None,
            float_positioned: false,
            pointer_move_requested: None,
            pointer_resize_requested: None,
            pointer_resize_requested_edges: Edges::None,
        });

        // Initial manage before map proposes dimensions but leaves bounds at 0
        // so a post-map retry can transition bounds 0 -> (pw, ph).
        wm.apply_window_management(&wm_proxy);
        let expected_w = 1440 - 4;
        let expected_h = 1261 - 4 - TAB_BAR_HEIGHT;
        assert_eq!(wm.windows[0].last_proposed_width, expected_w);
        assert_eq!(wm.windows[0].last_proposed_height, expected_h);
        assert_eq!(
            (wm.windows[0].last_bounds_width, wm.windows[0].last_bounds_height),
            (0, 0)
        );

        // Client maps at 1280×800 instead of 1436×1233.
        wm.windows[0].width = 1280;
        wm.windows[0].height = 800;
        wm.windows[0].needs_post_map_repropose = true;

        wm.apply_window_management(&wm_proxy);
        assert!(!wm.windows[0].needs_post_map_repropose);
        assert_eq!(
            (wm.windows[0].last_bounds_width, wm.windows[0].last_bounds_height),
            (expected_w, expected_h)
        );
    }

    #[test]
    fn should_apply_seat_focus_respects_layer_shell_focus_modes() {
        use crate::actions::Action;
        use crate::layout::Direction;

        assert!(should_apply_seat_focus(LayerShellFocus::None, false));
        assert!(should_apply_seat_focus(LayerShellFocus::None, true));
        assert!(!should_apply_seat_focus(LayerShellFocus::NonExclusive, false));
        assert!(should_apply_seat_focus(LayerShellFocus::NonExclusive, true));
        assert!(!should_apply_seat_focus(LayerShellFocus::Exclusive, false));
        assert!(!should_apply_seat_focus(LayerShellFocus::Exclusive, true));

        assert!(!Action::None.reclaims_layer_shell_focus());
        assert!(!Action::Spawn(vec!["pactl".into()]).reclaims_layer_shell_focus());
        assert!(!Action::SpawnLauncher.reclaims_layer_shell_focus());
        assert!(!Action::SpawnTerminal.reclaims_layer_shell_focus());
        assert!(Action::FocusDirection(Direction::Left).reclaims_layer_shell_focus());
        assert!(Action::SwitchWorkspace("2".into()).reclaims_layer_shell_focus());
        assert!(Action::ToggleFullscreen.reclaims_layer_shell_focus());
    }
}
