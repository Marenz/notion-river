//! Action execution for the window manager.
//!
//! Contains `perform_action`, `perform_split`, `perform_unsplit`,
//! `find_cross_monitor_target`, and command spawning.

use crate::actions::Action;
use crate::layout::{FrameId, Orientation};
use crate::protocol::river_window_manager_v1::RiverWindowManagerV1;
use crate::wm::{InputMode, WindowManager};
use crate::workspace::OutputId;

impl WindowManager {
    pub(crate) fn perform_action(
        &mut self,
        action: Action,
        wm_proxy: &RiverWindowManagerV1,
        river_outputs: &std::collections::HashMap<
            u64,
            crate::protocol::river_output_v1::RiverOutputV1,
        >,
    ) {
        if !matches!(action, Action::None) {
            log::info!("Action: {action:?}");
        }
        match action {
            Action::None => {}

            Action::Close => {
                // Close floating window if one is focused
                if let Some(float_id) = self.focused_floating {
                    if let Some(win) = self.windows.iter().find(|w| w.id == float_id) {
                        win.proxy.close();
                    }
                    self.focused_floating = None;
                } else {
                    // Close window if frame has one; if frame is empty, unsplit it
                    let ws = &self.workspaces.workspaces[self.workspaces.focused_workspace.0];
                    let frame_id = ws.focused_frame;
                    if let Some(frame) = ws.root.find_frame(frame_id) {
                        if let Some(win_ref) = frame.active_window() {
                            let window_id = win_ref.window_id;
                            if let Some(win) = self.windows.iter().find(|w| w.id == window_id) {
                                win.proxy.close();
                            }
                        } else {
                            // Frame is empty — remove it (unsplit)
                            self.perform_unsplit();
                        }
                    }
                }
            }

            Action::ToggleFullscreen => {
                let floating_target = self.focused_floating.and_then(|fid| {
                    self.windows
                        .iter()
                        .any(|w| w.id == fid && w.floating && !w.closed)
                        .then_some(fid)
                });
                let tiled_target = || {
                    let ws = &self.workspaces.workspaces[self.workspaces.focused_workspace.0];
                    let frame_id = ws.focused_frame;
                    ws.root
                        .find_frame(frame_id)
                        .and_then(|frame| frame.active_window())
                        .map(|win_ref| win_ref.window_id)
                };

                if let Some(wid) = floating_target.or_else(tiled_target)
                    && let Some(win) = self.windows.iter_mut().find(|w| w.id == wid)
                {
                    if win.fullscreen {
                        win.proxy.exit_fullscreen();
                        win.proxy.inform_not_fullscreen();
                        win.fullscreen = false;
                        if win.floating
                            && let Some((fx, fy, fw, fh)) = win.pre_fullscreen_float.take()
                        {
                            win.float_x = fx;
                            win.float_y = fy;
                            win.float_positioned = true;
                            if fw > 0 && fh > 0 {
                                win.proxy.propose_dimensions(fw, fh);
                                win.last_proposed_width = fw;
                                win.last_proposed_height = fh;
                            }
                        }
                        log::info!("Exiting fullscreen for window {wid}");
                    } else {
                        let output_id = if win.floating {
                            let cx = win.float_x + win.width / 2;
                            let cy = win.float_y + win.height / 2;
                            self.workspaces
                                .outputs
                                .iter()
                                .find(|output| {
                                    !output.removed
                                        && cx >= output.x
                                        && cx < output.x + output.width
                                        && cy >= output.y
                                        && cy < output.y + output.height
                                })
                                .map(|output| output.id)
                                .or_else(|| {
                                    self.workspaces.workspaces[self.workspaces.focused_workspace.0]
                                        .active_output
                                })
                        } else {
                            self.workspaces.workspaces[self.workspaces.focused_workspace.0]
                                .active_output
                        };
                        let output_proxy = output_id.and_then(|oid| river_outputs.get(&oid.0));
                        if let Some(output) = output_proxy {
                            if win.floating
                                && let Some(output_info) =
                                    output_id.and_then(|oid| self.workspaces.output(oid))
                            {
                                win.pre_fullscreen_float =
                                    Some((win.float_x, win.float_y, win.width, win.height));
                                win.float_x = output_info.x;
                                win.float_y = output_info.y;
                                win.float_positioned = true;
                                if win.last_proposed_width != output_info.width
                                    || win.last_proposed_height != output_info.height
                                {
                                    win.proxy.propose_dimensions(
                                        output_info.width,
                                        output_info.height,
                                    );
                                    win.last_proposed_width = output_info.width;
                                    win.last_proposed_height = output_info.height;
                                }
                            }
                            if win.last_bounds_width != 0 || win.last_bounds_height != 0 {
                                win.proxy.set_dimension_bounds(0, 0);
                                win.last_bounds_width = 0;
                                win.last_bounds_height = 0;
                            }
                            win.proxy.fullscreen(output);
                            win.proxy.inform_fullscreen();
                            win.fullscreen = true;
                            log::info!("Entering fullscreen for window {wid}");
                        }
                    }
                }
            }

            Action::BindApp => {
                // Toggle: add binding if not here, remove if already here
                let ws_idx = self.workspaces.focused_workspace.0;
                let ws = &self.workspaces.workspaces[ws_idx];
                let frame_id = ws.focused_frame;
                if let Some(frame) = ws.root.find_frame(frame_id)
                    && let Some(win_ref) = frame.active_window()
                    && !win_ref.app_id.is_empty()
                    && let Some(fi) = crate::app_bindings::AppBindings::frame_index(
                        &self.workspaces,
                        ws.id,
                        frame_id,
                    )
                {
                    self.app_bindings
                        .toggle_binding(&win_ref.app_id, &ws.name, fi);
                    self.enforce_app_bindings();
                }
            }

            Action::ToggleBindApp => {
                // Exclusive: clear all other bindings, keep only this frame
                let ws_idx = self.workspaces.focused_workspace.0;
                let ws = &self.workspaces.workspaces[ws_idx];
                let frame_id = ws.focused_frame;
                if let Some(frame) = ws.root.find_frame(frame_id)
                    && let Some(win_ref) = frame.active_window()
                    && !win_ref.app_id.is_empty()
                    && let Some(fi) = crate::app_bindings::AppBindings::frame_index(
                        &self.workspaces,
                        ws.id,
                        frame_id,
                    )
                {
                    self.app_bindings
                        .bind_exclusive(&win_ref.app_id, &ws.name, fi);
                    self.enforce_app_bindings();
                }
            }

            Action::ToggleFloat => {
                let ws_idx = self.workspaces.focused_workspace.0;
                let frame_id = self.workspaces.workspaces[ws_idx].focused_frame;

                // If a floating window is focused, unfloat it into the focused frame.
                if let Some(wid) = self.focused_floating.take()
                    && let Some(win) = self
                        .windows
                        .iter_mut()
                        .find(|w| w.id == wid && w.floating && !w.closed)
                {
                    win.floating = false;
                    win.float_positioned = false;
                    win.pre_fullscreen_float = None;
                    win.frame_id = Some(frame_id);
                    win.proxy.use_ssd();
                    win.proxy.set_tiled(
                        crate::protocol::river_window_v1::Edges::Left
                            | crate::protocol::river_window_v1::Edges::Right
                            | crate::protocol::river_window_v1::Edges::Top
                            | crate::protocol::river_window_v1::Edges::Bottom,
                    );
                    let win_ref = crate::layout::WindowRef {
                        window_id: win.id,
                        app_id: win.app_id.clone(),
                        title: win.title.clone(),
                    };
                    if let Some(frame) = self.workspaces.workspaces[ws_idx]
                        .root
                        .find_frame_mut(frame_id)
                    {
                        frame.add_window(win_ref);
                    }
                    log::info!("Unfloated window {wid} into frame {frame_id:?}");
                    return;
                }

                // Otherwise, detach the active tiled window from its frame and float it.
                let active_wid = self.workspaces.workspaces[ws_idx]
                    .root
                    .find_frame(frame_id)
                    .and_then(|f| f.active_window())
                    .map(|w| w.window_id);
                if let Some(wid) = active_wid {
                    if let Some(frame) = self.workspaces.workspaces[ws_idx]
                        .root
                        .find_frame_mut(frame_id)
                    {
                        frame.remove_window(wid);
                    }
                    if let Some(win) = self.windows.iter_mut().find(|w| w.id == wid) {
                        win.floating = true;
                        win.float_positioned = false;
                        win.frame_id = Some(frame_id);
                        win.proxy
                            .set_tiled(crate::protocol::river_window_v1::Edges::None);
                        win.last_proposed_width = -1;
                        win.last_proposed_height = -1;
                        self.focused_floating = Some(wid);
                        log::info!("Floated window {wid} from frame {frame_id:?}");
                    }
                }
            }

            Action::FocusDirection(dir) => {
                let ws_idx = self.workspaces.focused_workspace.0;
                let ws = &self.workspaces.workspaces[ws_idx];
                let frame_id = ws.focused_frame;
                let gap = self.config.general.gap as i32;

                if let Some(output_id) = ws.active_output
                    && let Some(output) = self.workspaces.output(output_id)
                {
                    let area = output.usable_rect();
                    if let Some(neighbor) = ws.root.find_neighbor(frame_id, dir, area, gap) {
                        // Neighbor within same workspace
                        log::info!("FocusDirection {dir:?}: {frame_id:?} -> {neighbor:?}");
                        let ws_mut = &mut self.workspaces.workspaces[ws_idx];
                        ws_mut.focused_frame = neighbor;
                    } else if let Some(sibling) = ws.root.floating_sibling(frame_id) {
                        // No geometric neighbour in this direction. In a floating
                        // split the halves may overlap, so direction navigation
                        // still reaches the sibling half.
                        log::info!(
                            "FocusDirection {dir:?}: floating sibling {frame_id:?} -> {sibling:?}"
                        );
                        let ws_mut = &mut self.workspaces.workspaces[ws_idx];
                        ws_mut.focused_frame = sibling;
                    } else {
                        // No neighbor in this workspace — try adjacent monitor
                        let frame_rect = ws
                            .root
                            .calculate_layout(area, gap)
                            .into_iter()
                            .find(|(id, _)| *id == frame_id)
                            .map(|(_, r)| r);

                        if let Some(src_rect) = frame_rect {
                            let target =
                                self.find_cross_monitor_target(output_id, dir, src_rect, gap);
                            if let Some((target_ws_id, target_frame_id)) = target {
                                log::info!(
                                    "FocusDirection {dir:?}: cross-monitor to ws {} frame {target_frame_id:?}",
                                    self.workspaces.workspaces[target_ws_id.0].name
                                );
                                self.workspaces.workspaces[target_ws_id.0].focused_frame =
                                    target_frame_id;
                                self.workspaces.focused_workspace = target_ws_id;
                            } else {
                                log::info!(
                                    "FocusDirection {dir:?}: no neighbor or adjacent monitor"
                                );
                            }
                        }
                    }
                }
            }

            Action::FocusNextTab => {
                let ws = &mut self.workspaces.workspaces[self.workspaces.focused_workspace.0];
                let frame_id = ws.focused_frame;
                if let Some(frame) = ws.root.find_frame_mut(frame_id) {
                    frame.next_tab();
                }
            }

            Action::FocusPrevTab => {
                let ws = &mut self.workspaces.workspaces[self.workspaces.focused_workspace.0];
                let frame_id = ws.focused_frame;
                if let Some(frame) = ws.root.find_frame_mut(frame_id) {
                    frame.prev_tab();
                }
            }

            Action::FocusParent => {
                // TODO: implement focus parent for nested container navigation
            }

            Action::MoveDirection(dir) => {
                let ws_idx = self.workspaces.focused_workspace.0;
                let frame_id = self.workspaces.workspaces[ws_idx].focused_frame;
                let gap = self.config.general.gap as i32;

                // Try same-workspace neighbor first
                let same_ws_neighbor = {
                    let ws = &self.workspaces.workspaces[ws_idx];
                    ws.active_output.and_then(|oid| {
                        self.workspaces.output(oid).and_then(|output| {
                            let area = output.usable_rect();
                            ws.root.find_neighbor(frame_id, dir, area, gap)
                        })
                    })
                };

                if let Some(target_frame_id) = same_ws_neighbor {
                    // Move within same workspace
                    let ws = &mut self.workspaces.workspaces[ws_idx];
                    if let Some(frame) = ws.root.find_frame(frame_id)
                        && let Some(win_ref) = frame.active_window().cloned()
                    {
                        let wid = win_ref.window_id;
                        if let Some(src) = ws.root.find_frame_mut(frame_id) {
                            src.remove_window(wid);
                        }
                        if let Some(dst) = ws.root.find_frame_mut(target_frame_id) {
                            dst.add_window(win_ref);
                        }
                        if let Some(win) = self.windows.iter_mut().find(|w| w.id == wid) {
                            win.frame_id = Some(target_frame_id);
                        }
                        self.workspaces.workspaces[ws_idx].focused_frame = target_frame_id;
                    }
                } else {
                    // Try cross-monitor move
                    let cross = {
                        let ws = &self.workspaces.workspaces[ws_idx];
                        let output_id = match ws.active_output {
                            Some(oid) => oid,
                            None => return,
                        };
                        let output = match self.workspaces.output(output_id) {
                            Some(o) => o,
                            None => return,
                        };
                        let area = output.usable_rect();
                        let frame_rect = ws
                            .root
                            .calculate_layout(area, gap)
                            .into_iter()
                            .find(|(id, _)| *id == frame_id)
                            .map(|(_, r)| r);
                        frame_rect.and_then(|src_rect| {
                            self.find_cross_monitor_target(output_id, dir, src_rect, gap)
                        })
                    };

                    if let Some((target_ws_id, target_frame_id)) = cross {
                        // Get the window ref from source
                        let win_ref = self.workspaces.workspaces[ws_idx]
                            .root
                            .find_frame(frame_id)
                            .and_then(|f| f.active_window().cloned());

                        if let Some(win_ref) = win_ref {
                            let wid = win_ref.window_id;
                            // Remove from source
                            if let Some(src) = self.workspaces.workspaces[ws_idx]
                                .root
                                .find_frame_mut(frame_id)
                            {
                                src.remove_window(wid);
                            }
                            // Add to target on other monitor
                            if let Some(dst) = self.workspaces.workspaces[target_ws_id.0]
                                .root
                                .find_frame_mut(target_frame_id)
                            {
                                dst.add_window(win_ref);
                            }
                            if let Some(win) = self.windows.iter_mut().find(|w| w.id == wid) {
                                win.frame_id = Some(target_frame_id);
                            }
                            // Focus follows the window
                            self.workspaces.workspaces[target_ws_id.0].focused_frame =
                                target_frame_id;
                            self.workspaces.focused_workspace = target_ws_id;
                            log::info!(
                                "Cross-monitor move to ws '{}' frame {:?}",
                                self.workspaces.workspaces[target_ws_id.0].name,
                                target_frame_id
                            );
                        }
                    }
                }
            }

            Action::MoveToWorkspace(name) => {
                let src_ws_idx = self.workspaces.focused_workspace.0;
                // Validate target workspace and its focused frame BEFORE removing
                // the window from the source frame so we never orphan a window.
                let Some((target_ws_idx, target_frame)) = self
                    .workspaces
                    .workspaces
                    .iter()
                    .enumerate()
                    .find(|(_, ws)| ws.name == name)
                    .and_then(|(idx, ws)| {
                        ws.root
                            .find_frame(ws.focused_frame)
                            .map(|_| (idx, ws.focused_frame))
                    })
                else {
                    log::warn!("MoveToWorkspace: target workspace '{name}' not found");
                    return;
                };
                if target_ws_idx == src_ws_idx {
                    return;
                }

                // If a floating window is focused, move its workspace anchor.
                if let Some(wid) = self.focused_floating
                    && let Some(win) = self
                        .windows
                        .iter_mut()
                        .find(|w| w.id == wid && w.floating && !w.closed)
                {
                    if win.fullscreen {
                        win.proxy.exit_fullscreen();
                        win.proxy.inform_not_fullscreen();
                        win.fullscreen = false;
                        win.pre_fullscreen_float = None;
                    }
                    win.frame_id = Some(target_frame);
                    self.focused_floating = None;
                    return;
                }

                let src_frame_id = self.workspaces.workspaces[src_ws_idx].focused_frame;
                let win_ref = self.workspaces.workspaces[src_ws_idx]
                    .root
                    .find_frame(src_frame_id)
                    .and_then(|frame| frame.active_window().cloned());

                if let Some(win_ref) = win_ref {
                    let wid = win_ref.window_id;
                    if let Some(src) = self.workspaces.workspaces[src_ws_idx]
                        .root
                        .find_frame_mut(src_frame_id)
                    {
                        src.remove_window(wid);
                    }
                    if let Some(dst) = self.workspaces.workspaces[target_ws_idx]
                        .root
                        .find_frame_mut(target_frame)
                    {
                        dst.add_window(win_ref);
                    }
                    if let Some(win) = self.windows.iter_mut().find(|w| w.id == wid) {
                        if win.fullscreen {
                            win.proxy.exit_fullscreen();
                            win.proxy.inform_not_fullscreen();
                            win.fullscreen = false;
                        }
                        win.frame_id = Some(target_frame);
                    }
                }
            }

            Action::SplitHorizontal => {
                self.perform_split(Orientation::Horizontal);
            }

            Action::SplitVertical => {
                self.perform_split(Orientation::Vertical);
            }

            Action::Unsplit => {
                self.perform_unsplit();
            }

            Action::ToggleSplit => {
                let ws = &mut self.workspaces.workspaces[self.workspaces.focused_workspace.0];
                let frame_id = ws.focused_frame;
                if ws.root.toggle_orientation(frame_id) {
                    log::info!("Toggled split orientation for frame {frame_id:?}");
                }
            }

            Action::ToggleFloatingSplit => {
                self.toggle_floating_split();
            }

            Action::SwitchWorkspace(name) => {
                self.switch_workspace_hiding_hidden_windows(&name);
            }

            Action::EnterResizeMode => {
                self.mode = InputMode::Resize;
                self.resize_mode_frames.clear();
                log::info!("Entering resize mode");
            }

            Action::ExitResizeMode => {
                self.mode = InputMode::Normal;
                self.resize_mode_frames.clear();
                log::info!("Exiting resize mode");
            }

            Action::Resize(dir) => {
                let delta = 0.05; // 5% per resize step
                let ws = &mut self.workspaces.workspaces[self.workspaces.focused_workspace.0];
                let frame_id = ws.focused_frame;
                if !self.resize_mode_frames.contains(&frame_id) {
                    self.resize_mode_frames.clear();
                }
                let affected = ws.root.resize_frame_affected(frame_id, dir, delta);
                for fid in affected {
                    if !self.resize_mode_frames.contains(&fid) {
                        self.resize_mode_frames.push(fid);
                    }
                }
            }

            Action::MoveWorkspaceToOutput(output) => {
                if let Err(error) = self.move_workspace_to_output(None, &output, river_outputs) {
                    log::warn!("move_workspace_to_output: {error}");
                }
            }

            Action::SpawnTerminal => {
                let cmd = self.config.commands.terminal.clone();
                spawn_command(&[&cmd]);
            }

            Action::SpawnLauncher => {
                let args: Vec<String> = self.config.commands.launcher.clone();
                let refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
                spawn_command(&refs);
            }

            Action::Spawn(args) => {
                let refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
                spawn_command(&refs);
            }

            Action::Exit => {
                wm_proxy.exit_session();
            }

            Action::Restart => {
                log::info!("Restarting WM — saving state");
                crate::state::save_state(&self.workspaces, &self.windows);
                drop(self.control.take());
                std::process::exit(0);
            }

            Action::ReloadConfig => {
                self.config = crate::config::Config::load();
                self.colors = self.config.appearance.colors();
                self.decorations.invalidate_all();
                self.empty_frames.invalidate_all();
                log::info!("Configuration and appearance colors reloaded");
            }
        }
    }

    pub(crate) fn switch_workspace_hiding_hidden_windows(&mut self, name: &str) {
        self.workspaces.switch_workspace(name);
        self.hide_hidden_workspace_windows();
    }

    pub(crate) fn move_workspace_to_output(
        &mut self,
        name: Option<&str>,
        output: &str,
        river_outputs: &std::collections::HashMap<
            u64,
            crate::protocol::river_output_v1::RiverOutputV1,
        >,
    ) -> Result<(), String> {
        let source = name.and_then(|name| self.workspaces.workspace_by_name(name))
            .unwrap_or_else(|| self.workspaces.focused_workspace())
            .active_output.and_then(|id| self.workspaces.output(id))
            .map(|output| output.usable_rect());
        self.workspaces.move_workspace_to_output(name, output)?;
        let workspace = self.workspaces.focused_workspace();
        let focused_frame = workspace.focused_frame;
        let frames = workspace.root.all_frame_ids();
        let destination_output = workspace.active_output.and_then(|id| self.workspaces.output(id))
            .expect("a successful move has a connected output");
        let destination = destination_output.usable_rect();
        for win in &mut self.windows {
            if !win.frame_id.is_some_and(|id| frames.contains(&id)) {
                continue;
            }
            if win.fullscreen {
                if let Some(proxy) = river_outputs.get(&destination_output.id.0) {
                    win.proxy.fullscreen(proxy);
                }
                if win.floating {
                    win.float_x = destination_output.x;
                    win.float_y = destination_output.y;
                    win.proxy.propose_dimensions(destination_output.width, destination_output.height);
                    win.last_proposed_width = destination_output.width;
                    win.last_proposed_height = destination_output.height;
                }
            } else if win.floating {
                if let Some(source) = source {
                    win.float_x = (win.float_x + destination.x - source.x)
                        .clamp(destination.x, destination.x + (destination.width - win.width).max(0));
                    win.float_y = (win.float_y + destination.y - source.y)
                        .clamp(destination.y, destination.y + (destination.height - win.height).max(0));
                } else {
                    win.position_floating(destination);
                }
            }
        }
        self.hide_hidden_workspace_windows();
        if self.config.general.cursor_follows_focus {
            self.warp_cursor_to_frame(focused_frame);
        }
        Ok(())
    }

    pub(crate) fn hide_hidden_workspace_windows(&mut self) {
        let visible_frame_ids: std::collections::HashSet<FrameId> = self
            .workspaces
            .visible_workspaces()
            .iter()
            .flat_map(|ws| ws.root.all_frame_ids())
            .collect();

        for win in &mut self.windows {
            let visible = win
                .frame_id
                .is_some_and(|frame_id| visible_frame_ids.contains(&frame_id));
            if !visible {
                if win.fullscreen {
                    win.proxy.exit_fullscreen();
                    win.proxy.inform_not_fullscreen();
                    win.fullscreen = false;
                }
                win.proxy.hide();
            }
        }

        if self.focused_floating.is_some_and(|fid| {
            self.windows.iter().find(|w| w.id == fid).is_some_and(|w| {
                w.frame_id
                    .is_none_or(|frame_id| !visible_frame_ids.contains(&frame_id))
            })
        }) {
            self.focused_floating = None;
        }
    }

    /// Find the best frame on an adjacent monitor when focus crosses a monitor boundary.
    /// Returns (WorkspaceId, FrameId) of the target, matching the source position.
    pub(crate) fn find_cross_monitor_target(
        &self,
        current_output: OutputId,
        dir: crate::layout::Direction,
        src_rect: crate::layout::Rect,
        gap: i32,
    ) -> Option<(crate::workspace::WorkspaceId, FrameId)> {
        use crate::layout::Direction;

        let cur = self.workspaces.output(current_output)?;
        let cur_rect = cur.usable_rect();

        // Pick the nearest output whose center lies in the requested direction.
        // This is more robust than requiring edges to line up exactly.
        let cur_center_x = cur_rect.x + cur_rect.width / 2;
        let cur_center_y = cur_rect.y + cur_rect.height / 2;
        let target_output = self
            .workspaces
            .outputs
            .iter()
            .filter(|o| o.id != current_output && !o.removed)
            .filter_map(|o| {
                let r = o.usable_rect();
                let center_x = r.x + r.width / 2;
                let center_y = r.y + r.height / 2;
                match dir {
                    Direction::Right => {
                        if center_x > cur_center_x {
                            let overlap = crate::layout::vertical_overlap(cur_rect, r);
                            return Some((
                                o,
                                center_x - cur_center_x,
                                (center_y - cur_center_y).abs(),
                                -overlap,
                            ));
                        }
                        None
                    }
                    Direction::Left => {
                        if center_x < cur_center_x {
                            let overlap = crate::layout::vertical_overlap(cur_rect, r);
                            return Some((
                                o,
                                cur_center_x - center_x,
                                (center_y - cur_center_y).abs(),
                                -overlap,
                            ));
                        }
                        None
                    }
                    Direction::Down => {
                        if center_y > cur_center_y {
                            let overlap = crate::layout::horizontal_overlap(cur_rect, r);
                            return Some((
                                o,
                                center_y - cur_center_y,
                                (center_x - cur_center_x).abs(),
                                -overlap,
                            ));
                        }
                        None
                    }
                    Direction::Up => {
                        if center_y < cur_center_y {
                            let overlap = crate::layout::horizontal_overlap(cur_rect, r);
                            return Some((
                                o,
                                cur_center_y - center_y,
                                (center_x - cur_center_x).abs(),
                                -overlap,
                            ));
                        }
                        None
                    }
                }
            })
            .min_by_key(|(_, primary_distance, secondary_distance, neg_overlap)| {
                (*primary_distance, *secondary_distance, *neg_overlap)
            })
            .map(|(o, _, _, _)| o)?;

        let target_oid = target_output.id;
        let target_area = target_output.usable_rect();

        // Find the visible workspace on that output
        let target_ws = self
            .workspaces
            .workspaces
            .iter()
            .find(|ws| ws.active_output == Some(target_oid))?;

        // Calculate frame layouts on the target workspace
        let layouts = target_ws.root.calculate_layout(target_area, gap);

        // Find the frame on the entry edge that best matches our vertical/horizontal position
        let src_center_x = src_rect.x + src_rect.width / 2;
        let src_center_y = src_rect.y + src_rect.height / 2;

        let best_frame = match dir {
            Direction::Right => {
                // Entering from the left edge of target — find leftmost frame matching Y
                layouts
                    .iter()
                    .filter(|(_, r)| r.x <= target_area.x + gap)
                    .min_by_key(|(_, r)| {
                        let frame_center_y = r.y + r.height / 2;
                        (frame_center_y - src_center_y).abs()
                    })
            }
            Direction::Left => {
                // Entering from the right edge — find rightmost frame matching Y
                layouts
                    .iter()
                    .filter(|(_, r)| r.x + r.width >= target_area.x + target_area.width - gap)
                    .min_by_key(|(_, r)| {
                        let frame_center_y = r.y + r.height / 2;
                        (frame_center_y - src_center_y).abs()
                    })
            }
            Direction::Down => {
                // Entering from the top — find topmost frame matching X
                layouts
                    .iter()
                    .filter(|(_, r)| r.y <= target_area.y + gap)
                    .min_by_key(|(_, r)| {
                        let frame_center_x = r.x + r.width / 2;
                        (frame_center_x - src_center_x).abs()
                    })
            }
            Direction::Up => {
                // Entering from the bottom — find bottommost frame matching X
                layouts
                    .iter()
                    .filter(|(_, r)| r.y + r.height >= target_area.y + target_area.height - gap)
                    .min_by_key(|(_, r)| {
                        let frame_center_x = r.x + r.width / 2;
                        (frame_center_x - src_center_x).abs()
                    })
            }
        };

        best_frame.map(|(fid, _)| (target_ws.id, *fid))
    }

    /// Toggle floating mode for the split containing the focused frame.
    pub(crate) fn toggle_floating_split(&mut self) {
        let ws_idx = self.workspaces.focused_workspace.0;
        let frame_id = self.workspaces.workspaces[ws_idx].focused_frame;
        let gap = self.config.general.gap as i32;
        if let Some(output_id) = self.workspaces.workspaces[ws_idx].active_output
            && let Some(output) = self.workspaces.output(output_id)
        {
            let area = output.usable_rect();
            if self.workspaces.workspaces[ws_idx]
                .root
                .toggle_floating(frame_id, area, gap)
            {
                log::info!("Toggled floating split for frame {frame_id:?}");
            }
        }
    }

    pub(crate) fn perform_split(&mut self, orientation: Orientation) {
        let ratio = self.config.general.default_split_ratio;
        let ws_idx = self.workspaces.focused_workspace.0;
        let frame_id = self.workspaces.workspaces[ws_idx].focused_frame;

        // Check if the frame has multiple windows — if so, move active window to new frame
        let active_win = self.workspaces.workspaces[ws_idx]
            .root
            .find_frame(frame_id)
            .and_then(|f| {
                if f.windows.len() > 1 {
                    f.active_window().cloned()
                } else {
                    None
                }
            });

        if let Some(new_id) =
            self.workspaces.workspaces[ws_idx]
                .root
                .split_frame(frame_id, orientation, ratio)
        {
            let dir = if orientation == Orientation::Horizontal {
                "horizontally"
            } else {
                "vertically"
            };
            log::info!("Split frame {frame_id:?} {dir}, new frame {new_id:?}");

            // Move active window to the new frame
            if let Some(win_ref) = active_win {
                let wid = win_ref.window_id;
                if let Some(src) = self.workspaces.workspaces[ws_idx]
                    .root
                    .find_frame_mut(frame_id)
                {
                    src.remove_window(wid);
                }
                if let Some(dst) = self.workspaces.workspaces[ws_idx]
                    .root
                    .find_frame_mut(new_id)
                {
                    dst.add_window(win_ref);
                }
                if let Some(win) = self.windows.iter_mut().find(|w| w.id == wid) {
                    win.frame_id = Some(new_id);
                }
                // Focus follows the window to the new frame
                self.workspaces.workspaces[ws_idx].focused_frame = new_id;
            }
        }
    }

    pub(crate) fn perform_unsplit(&mut self) {
        let ws = &mut self.workspaces.workspaces[self.workspaces.focused_workspace.0];
        let frame_id = ws.focused_frame;

        // Only unsplit if frame is empty
        if let Some(frame) = ws.root.find_frame(frame_id)
            && !frame.is_empty()
        {
            log::info!("Cannot unsplit non-empty frame");
            return;
        }

        // Get all frame IDs before removal to find a new focus target
        let all_ids = ws.root.all_frame_ids();
        if all_ids.len() <= 1 {
            log::info!("Cannot unsplit the last frame");
            return;
        }

        if ws.root.remove_frame(frame_id) {
            // Focus the first remaining frame and reparent any floating windows
            // that were anchored to the removed frame so they aren't hidden.
            let replacement = ws.root.first_frame_id();
            ws.focused_frame = replacement;
            for win in &mut self.windows {
                if win.floating && win.frame_id == Some(frame_id) {
                    win.frame_id = Some(replacement);
                }
            }
            log::info!("Removed frame {frame_id:?}");
        }
    }
}

// ── Helpers ──────────────────────────────────────────────────────────────

fn spawn_command(args: &[&str]) {
    if args.is_empty() {
        return;
    }
    match std::process::Command::new(args[0]).args(&args[1..]).spawn() {
        Ok(_) => log::info!("Spawned: {}", args.join(" ")),
        Err(e) => log::error!("Failed to spawn {}: {e}", args[0]),
    }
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
    use std::collections::HashMap;
    use wayland_client::Proxy;

    fn make_wm_and_proxies(
        root: SplitNode,
    ) -> (
        WindowManager,
        RiverWindowManagerV1,
        wayland_backend::client::WeakBackend,
    ) {
        let (socket, _peer) = std::os::unix::net::UnixStream::pair().unwrap();
        let conn = wayland_client::Connection::from_socket(socket).unwrap();
        let backend = conn.backend().downgrade();
        let wm_proxy = RiverWindowManagerV1::inert(backend.clone());

        let config = Config::default();
        let mut wm = WindowManager::new(config);
        wm.workspaces = WorkspaceManager::new(&wm.config.workspaces, 0.5);
        wm.workspaces.outputs.clear();
        let mut out = Output::new(OutputId(1));
        out.width = 1920;
        out.height = 1080;
        wm.workspaces.outputs.push(out);
        let ws = &mut wm.workspaces.workspaces[0];
        ws.active_output = Some(OutputId(1));
        ws.focused_frame = root.first_frame_id();
        ws.root = root;
        wm.workspaces.focused_workspace = ws.id;
        wm.app_bindings.bindings.clear();
        (wm, wm_proxy, backend)
    }

    fn dummy_window(
        backend: &wayland_backend::client::WeakBackend,
        id: u64,
        frame_id: FrameId,
        floating: bool,
    ) -> ManagedWindow {
        ManagedWindow {
            proxy: RiverWindowV1::inert(backend.clone()),
            node: RiverNodeV1::inert(backend.clone()),
            id,
            app_id: "foot".into(),
            title: "term".into(),
            identifier: None,
            width: 800,
            height: 600,
            last_proposed_width: 800,
            last_proposed_height: 600,
            last_bounds_width: 0,
            last_bounds_height: 0,
            needs_post_map_repropose: false,
            new: false,
            closed: false,
            frame_id: Some(frame_id),
            floating,
            fullscreen: false,
            capture_sessions: 0,
            prefers_ssd: false,
            floating_kind: FloatingKind::Dialog,
            float_x: 100,
            float_y: 100,
            pre_fullscreen_float: None,
            float_positioned: true,
            pointer_move_requested: None,
            pointer_resize_requested: None,
            pointer_resize_requested_edges: crate::protocol::river_window_v1::Edges::None,
        }
    }

    #[test]
    fn toggle_float_detaches_and_reattaches_cleanly() {
        let mut root = SplitNode::single_frame();
        let fid = root.first_frame_id();
        root.find_frame_mut(fid).unwrap().add_window(WindowRef {
            window_id: 10,
            app_id: "foot".into(),
            title: "term".into(),
        });
        let (mut wm, wm_proxy, backend) = make_wm_and_proxies(root);
        wm.windows.push(dummy_window(&backend, 10, fid, false));

        // Float the active tiled window: removed from frame, marked floating & focused.
        wm.perform_action(Action::ToggleFloat, &wm_proxy, &HashMap::new());
        assert!(wm.windows[0].floating);
        assert_eq!(wm.focused_floating, Some(10));
        assert!(wm.workspaces.workspaces[0]
            .root
            .find_frame(fid)
            .unwrap()
            .is_empty());

        // Toggle again: unfloats back into the focused frame.
        wm.perform_action(Action::ToggleFloat, &wm_proxy, &HashMap::new());
        assert!(!wm.windows[0].floating);
        assert_eq!(wm.focused_floating, None);
        assert_eq!(
            wm.workspaces.workspaces[0]
                .root
                .find_frame(fid)
                .unwrap()
                .windows
                .len(),
            1
        );
    }

    #[test]
    fn move_to_missing_workspace_does_not_orphan_window() {
        let mut root = SplitNode::single_frame();
        let fid = root.first_frame_id();
        root.find_frame_mut(fid).unwrap().add_window(WindowRef {
            window_id: 20,
            app_id: "foot".into(),
            title: "term".into(),
        });
        let (mut wm, wm_proxy, backend) = make_wm_and_proxies(root);
        wm.windows.push(dummy_window(&backend, 20, fid, false));

        wm.perform_action(
            Action::MoveToWorkspace("does-not-exist".into()),
            &wm_proxy,
            &HashMap::new(),
        );
        assert_eq!(
            wm.workspaces.workspaces[0]
                .root
                .find_frame(fid)
                .unwrap()
                .windows
                .len(),
            1
        );
    }

    #[test]
    fn unsplit_reparents_anchored_floating_windows() {
        let root = SplitNode::hsplit(0.5);
        let ids = root.all_frame_ids();
        let left = ids[0];
        let right = ids[1];
        let (mut wm, _wm_proxy, backend) = make_wm_and_proxies(root);
        wm.workspaces.workspaces[0].focused_frame = right;
        wm.windows.push(dummy_window(&backend, 30, right, true));

        wm.perform_unsplit();
        assert_eq!(wm.windows[0].frame_id, Some(left));
    }
}
