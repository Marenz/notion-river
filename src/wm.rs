use std::collections::HashMap;

use wayland_backend::client::ObjectId;
use wayland_client::{Proxy, QueueHandle};

use wayland_client::protocol::{wl_compositor::WlCompositor, wl_shm::WlShm};

use crate::actions::Action;
use crate::bindings::{get_profile_bindings, parse_all_bindings, Binding, Leaders};
use crate::config::Config;
use crate::decorations::{DecorationManager, EmptyFrameManager};
use crate::layout::{FloatRect, FrameId, Rect, WindowRef};
use crate::workspace::{OutputId, WorkspaceId, WorkspaceManager};

use crate::protocol::{
    river_node_v1::RiverNodeV1,
    river_pointer_binding_v1::RiverPointerBindingV1,
    river_seat_v1::{Modifiers, RiverSeatV1},
    river_window_manager_v1::RiverWindowManagerV1,
    river_window_v1::{Edges, RiverWindowV1},
    river_xkb_binding_v1::RiverXkbBindingV1,
    river_xkb_bindings_seat_v1::RiverXkbBindingsSeatV1,
    river_xkb_bindings_v1::RiverXkbBindingsV1,
};

/// Top-level application state.
#[derive(Debug)]
pub struct AppData {
    pub river_wm: Option<RiverWindowManagerV1>,
    pub wm_unavailable: bool,
    pub river_xkb: Option<RiverXkbBindingsV1>,
    /// Negotiated river_xkb_bindings_v1 protocol version.
    pub river_xkb_version: Option<u32>,
    pub river_layer_shell: Option<crate::protocol::river_layer_shell_v1::RiverLayerShellV1>,
    pub wl_compositor: Option<WlCompositor>,
    pub wl_shm: Option<WlShm>,
    pub wp_viewporter: Option<crate::protocol::wp_viewporter::WpViewporter>,
    /// Map from wl_output global name (u32) to river OutputId.
    pub wl_output_map: std::collections::HashMap<u32, OutputId>,
    /// Map from OutputId to river_output_v1 proxy (for fullscreen etc).
    pub river_outputs:
        std::collections::HashMap<u64, crate::protocol::river_output_v1::RiverOutputV1>,
    /// Map from wl_output global name (u32) to connector name string.
    pub wl_output_names: std::collections::HashMap<u32, String>,
    /// Buffered wl_output mode data for globals that arrived before the
    /// river_output_v1 → wl_output mapping was established.
    pub wl_output_modes: std::collections::HashMap<u32, (i32, i32)>,
    /// Buffered wl_output scale data (same race condition as modes).
    pub wl_output_scales: std::collections::HashMap<u32, i32>,
    /// Buffered wl_output transform data.
    pub wl_output_transforms: std::collections::HashMap<u32, i32>,
    /// Buffered wl_output description data (EDID make/model/serial).
    pub wl_output_descriptions: std::collections::HashMap<u32, String>,
    /// wl_seat global name (for binding wl_pointer).
    pub wl_seat_name: Option<u32>,
    /// Pointer created only while wl_seat advertises pointer capability.
    pub wl_pointer: Option<wayland_client::protocol::wl_pointer::WlPointer>,
    /// Pending tab click: (workspace_index, frame_id, tab_index) from decoration click
    pub pending_tab_click: Option<(usize, FrameId, usize)>,
    /// Current wl_pointer surface (protocol id) and surface-local x
    pub wl_pointer_surface: Option<u32>,
    pub wl_pointer_surface_x: f64,
    pub wm: WindowManager,
    pub monitors: crate::monitors::Monitors,
    pub output_head_proxies: std::collections::HashMap<
        u64,
        crate::protocol::zwlr_output_head_v1::ZwlrOutputHeadV1,
    >,
    pub output_mode_proxies: std::collections::HashMap<
        u64,
        crate::protocol::zwlr_output_mode_v1::ZwlrOutputModeV1,
    >,
}

impl Default for AppData {
    fn default() -> Self {
        Self {
            river_wm: None,
            wm_unavailable: false,
            river_xkb: None,
            river_xkb_version: None,
            river_layer_shell: None,
            wl_compositor: None,
            wl_shm: None,
            wp_viewporter: None,
            wl_output_map: std::collections::HashMap::new(),
            river_outputs: std::collections::HashMap::new(),
            wl_output_names: std::collections::HashMap::new(),
            wl_output_modes: std::collections::HashMap::new(),
            wl_output_scales: std::collections::HashMap::new(),
            wl_output_transforms: std::collections::HashMap::new(),
            wl_output_descriptions: std::collections::HashMap::new(),
            wl_seat_name: None,
            wl_pointer: None,
            pending_tab_click: None,
            wl_pointer_surface: None,
            wl_pointer_surface_x: 0.0,
            wm: WindowManager::new(Config::load()),
            monitors: crate::monitors::Monitors::load(),
            output_head_proxies: std::collections::HashMap::new(),
            output_mode_proxies: std::collections::HashMap::new(),
        }
    }
}

/// Input mode (normal or resize).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputMode {
    Normal,
    Resize,
}

/// The window manager state.
#[derive(Debug)]
pub struct WindowManager {
    pub config: Config,
    /// Pre-parsed ARGB8888 decoration colors.
    #[allow(dead_code)]
    pub colors: crate::config::Colors,
    pub workspaces: WorkspaceManager,
    pub windows: Vec<ManagedWindow>,
    pub seats: HashMap<ObjectId, Seat>,
    pub mode: InputMode,

    /// Normal mode bindings (parsed, ready to register).
    pub normal_bindings: Vec<Binding>,
    /// Resize mode bindings.
    pub resize_bindings: Vec<Binding>,
    /// Modifier mask for the move (LMB) / resize (RMB) pointer bindings:
    /// the configured leader. Fixed at startup, like the key bindings.
    pub pointer_modifiers: u32,
    /// Configured leader/secondary-leader definitions, fixed at startup.
    pub leaders: Leaders,
    /// Whether River's xkb bindings protocol supports modifiers_watch (v3).
    modifiers_supported: bool,
    /// Decoration manager for tab bars.
    pub decorations: DecorationManager,
    /// Empty frame indicator manager.
    pub empty_frames: EmptyFrameManager,
    /// Saved state for window matching on restart.
    pub saved_state: Option<crate::state::SavedState>,
    /// Manage cycles since last new window (for state restore timeout).
    pub restore_cycles_without_new: u32,
    /// Saved tab order and active window identities to apply during restore.
    pub saved_tabs: std::collections::HashMap<FrameId, crate::state::SavedFrameTabs>,
    /// One-time runtime output selection snapshot; separate from monitor memory.
    pub saved_output_workspaces: Vec<(String, String)>,
    /// Suppress WindowInteraction for one manage cycle (after tab click).
    pub suppress_interaction: bool,
    /// Whether the session is currently locked (disables WM keybindings).
    pub session_locked: bool,
    /// Last `(mode, session_locked)` applied to seat XKB bindings, avoiding
    /// redundant enable/disable requests on every manage cycle.
    last_applied_binding_mode: Option<(InputMode, bool)>,
    /// Whether a layer-shell surface (e.g. rofi overlay) has keyboard focus.
    pub layer_shell_has_focus: bool,
    /// IPC state for waybar workspace display.
    pub ipc: Option<crate::ipc::IpcState>,
    /// App-to-frame bindings for window placement.
    pub app_bindings: crate::app_bindings::AppBindings,
    /// Drag preview overlay.
    pub drag_preview: crate::decorations::DragPreview,
    pub resize_highlight_h: crate::decorations::ResizeHighlight,
    pub resize_highlight_v: crate::decorations::ResizeHighlight,
    /// Window size badges displayed while resizing frames.
    pub resize_size_overlays: crate::decorations::ResizeSizeManager,
    /// Frames whose split was resized during the current keyboard resize mode.
    pub resize_mode_frames: Vec<FrameId>,
    /// Per-output-config workspace assignment memory.

    /// Control socket state for window/workspace switching.
    pub control: Option<crate::control::ControlState>,
    /// Currently focused floating window, if any. Takes priority over tiled focus.
    pub focused_floating: Option<u64>,
    /// Pointer hover state on decoration surfaces (for tab hover highlight).
    pub hover_surface_id: Option<u32>,
    pub hover_surface_x: f64,
    /// Set by ControlRequest::SaveMonitors. AppData snapshots live monitor
    /// state into `monitors.profiles` and persists it after the manage cycle.
    pub save_monitors_pending: bool,
    /// Set by ControlRequest::ForgetMonitors. AppData removes the saved
    /// profile for the current monitor set after the manage cycle.
    pub forget_monitors_pending: bool,
}

/// A window tracked by the WM.
#[derive(Debug)]
pub struct ManagedWindow {
    pub proxy: RiverWindowV1,
    pub node: RiverNodeV1,
    /// Unique ID derived from the proxy's ObjectId.
    pub id: u64,
    pub app_id: String,
    pub title: String,
    /// Stable identifier from River (persists across WM reconnects).
    pub identifier: Option<String>,
    pub width: i32,
    pub height: i32,
    /// Last dimensions proposed to the client via propose_dimensions.
    pub last_proposed_width: i32,
    pub last_proposed_height: i32,
    /// Last dimension bounds sent to the client via set_dimension_bounds.
    pub last_bounds_width: i32,
    pub last_bounds_height: i32,
    /// Set once when a tiled window maps far from its proposed dimensions
    /// (e.g. Qt6 clamping to primaryScreen before wl_surface.enter).
    pub needs_post_map_repropose: bool,
    pub new: bool,
    pub closed: bool,
    /// Tiled frame, or workspace-owning frame for a floating window.
    pub frame_id: Option<FrameId>,
    /// Whether this window is floating.
    pub floating: bool,
    pub fullscreen: bool,
    /// Number of active screen-capture sessions involving this window.
    pub capture_sessions: u32,
    /// Whether the window prefers server-side decorations.
    pub prefers_ssd: bool,
    /// How this floating window should be positioned and focused.
    pub floating_kind: FloatingKind,
    /// Floating position.
    pub float_x: i32,
    pub float_y: i32,
    /// Saved floating geometry before entering fullscreen, restored on exit.
    pub pre_fullscreen_float: Option<(i32, i32, i32, i32)>,
    /// Whether this floating window has been positioned with its real dimensions.
    pub float_positioned: bool,
    pub pointer_move_requested: Option<RiverSeatV1>,
    pub pointer_resize_requested: Option<RiverSeatV1>,
    pub pointer_resize_requested_edges: Edges,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FloatingKind {
    #[default]
    Dialog,
    Notification,
}

impl FloatingKind {
    pub fn should_auto_focus(self) -> bool {
        !matches!(self, Self::Notification)
    }
}

/// Per-seat state.
#[derive(Debug)]
pub struct Seat {
    pub proxy: RiverSeatV1,
    pub new: bool,
    pub removed: bool,
    #[allow(dead_code)]
    pub focused_window: Option<RiverWindowV1>,
    pub hovered: Option<RiverWindowV1>,
    pub interacted: Option<RiverWindowV1>,
    pub xkb_bindings: HashMap<ObjectId, XkbBindingEntry>,
    pub xkb_seat: Option<RiverXkbBindingsSeatV1>,
    pub last_modifier_watch: u32,
    pub pointer_bindings: HashMap<ObjectId, PointerBindingEntry>,
    pub pending_action: Action,
    pub op: SeatOp,
    pub op_dx: i32,
    pub op_dy: i32,
    /// Previous frame's dx/dy for computing per-frame deltas.
    pub op_prev_dx: i32,
    pub op_prev_dy: i32,
    pub op_release: bool,
    /// Pointer position at the start of the current op (for absolute positioning).
    pub op_start_pointer_x: i32,
    pub op_start_pointer_y: i32,
    /// Current absolute pointer position (from pointer_position event).
    pub pointer_x: i32,
    pub pointer_y: i32,
    /// Windows currently informed of an interactive resize (`inform_resize_start`)
    /// on this seat, so `inform_resize_end` is guaranteed for every affected window.
    pub resizing_windows: Vec<u64>,
}

#[derive(Debug)]
pub struct XkbBindingEntry {
    pub proxy: RiverXkbBindingV1,
    pub action: Action,
    pub mode: InputMode,
}

#[derive(Debug)]
#[allow(dead_code)]
pub struct PointerBindingEntry {
    pub proxy: RiverPointerBindingV1,
    pub action: Action,
    pub is_move: bool,
}

#[derive(Debug, Clone)]
pub enum SeatOp {
    None,
    Move {
        window_id: u64,
        #[allow(dead_code)]
        start_x: i32,
        #[allow(dead_code)]
        start_y: i32,
    },
    #[allow(dead_code)]
    Resize {
        workspace_id: WorkspaceId,
        window_id: u64,
        #[allow(dead_code)]
        start_x: i32,
        #[allow(dead_code)]
        start_y: i32,
        #[allow(dead_code)]
        start_width: i32,
        #[allow(dead_code)]
        start_height: i32,
        #[allow(dead_code)]
        edges: Edges,
        /// Which axes to resize (determined by proximity to split boundaries).
        resize_h: bool,
        resize_v: bool,
        /// Path to the horizontal split boundary grabbed at drag start.
        h_boundary_path: Option<Vec<bool>>,
        /// Path to the vertical split boundary grabbed at drag start.
        v_boundary_path: Option<Vec<bool>>,
    },
    /// Resize split boundary from an empty frame area.
    #[allow(dead_code)]
    ResizeEmpty {
        workspace_id: WorkspaceId,
        frame_id: FrameId,
        resize_h: bool,
        resize_v: bool,
        /// Path to the horizontal split boundary grabbed at drag start.
        h_boundary_path: Option<Vec<bool>>,
        /// Path to the vertical split boundary grabbed at drag start.
        v_boundary_path: Option<Vec<bool>>,
    },
    /// Resize one half of a floating split by dragging its edges.
    ResizeFloat {
        /// Workspace owning the floating split.
        workspace_id: WorkspaceId,
        /// Frame the resize drag started on.
        frame_id: FrameId,
        /// Path (from the owning workspace root) to the floating split.
        split_path: Vec<bool>,
        /// Which half is being resized.
        first_half: bool,
        /// Which edges follow the pointer.
        grab_left: bool,
        grab_right: bool,
        grab_top: bool,
        grab_bottom: bool,
        /// The half's fractional rect at drag start.
        start_rect: FloatRect,
        /// The floating split's area at drag start, to normalize the pointer.
        start_area: Rect,
    },
}

impl WindowManager {
    pub fn new(config: Config) -> Self {
        let leaders = Leaders::from_config(&config);
        let (normal_cfgs, resize_cfgs) = get_profile_bindings(&config, &leaders);
        let physical = config.general.physical_keys;
        let layout_idx = config.general.physical_layout_index;

        let normal_bindings = parse_all_bindings(&normal_cfgs, physical, layout_idx);
        let resize_bindings = parse_all_bindings(&resize_cfgs, physical, layout_idx);

        let mut workspaces =
            WorkspaceManager::new(&config.workspaces, config.general.default_split_ratio);

        // Try to restore saved state (from previous restart)
        let saved_state = crate::state::load_state();
        let saved_tabs = if let Some(ref state) = saved_state {
            crate::state::restore_layout(&mut workspaces, state)
        } else {
            std::collections::HashMap::new()
        };
        let saved_output_workspaces = saved_state
            .as_ref()
            .map(|state| state.output_workspaces.clone())
            .unwrap_or_default();

        let colors = config.appearance.colors();
        Self {
            config,
            colors,
            workspaces,
            windows: Vec::new(),
            seats: HashMap::new(),
            mode: InputMode::Normal,
            normal_bindings,
            resize_bindings,
            pointer_modifiers: leaders.leader_mask(),
            leaders,
            modifiers_supported: false,
            decorations: DecorationManager::new(),
            empty_frames: EmptyFrameManager::new(),
            saved_state,
            restore_cycles_without_new: 0,
            saved_tabs,
            saved_output_workspaces,
            suppress_interaction: false,
            session_locked: false,
            last_applied_binding_mode: None,
            layer_shell_has_focus: false,
            ipc: None,
            app_bindings: crate::app_bindings::AppBindings::load(),
            drag_preview: crate::decorations::DragPreview::default(),
            resize_highlight_h: crate::decorations::ResizeHighlight::default(),
            resize_highlight_v: crate::decorations::ResizeHighlight::default(),
            resize_size_overlays: crate::decorations::ResizeSizeManager::default(),
            resize_mode_frames: Vec::new(),
            control: None,
            focused_floating: None,
            hover_surface_id: None,
            hover_surface_x: 0.0,
            save_monitors_pending: false,
            forget_monitors_pending: false,
        }
    }

    pub fn start_services(&mut self, modifiers_supported: bool) -> std::io::Result<()> {
        self.modifiers_supported = modifiers_supported;
        let ipc = crate::ipc::IpcState::new();
        let control = crate::control::ControlState::new(
            std::sync::Arc::clone(&ipc.subscribers),
            self.leaders.clone(),
            modifiers_supported,
        )?;
        self.ipc = Some(ipc);
        self.control = Some(control);
        Ok(())
    }

    /// Update the watched modifier mask on all seats during a manage cycle.
    fn sync_modifier_watch(
        &mut self,
        river_xkb: &RiverXkbBindingsV1,
        qh: &QueueHandle<AppData>,
    ) {
        if !self.modifiers_supported {
            return;
        }
        let desired = self
            .ipc
            .as_ref()
            .map(|ipc| {
                ipc.subscribers
                    .lock()
                    .expect("ipc subscribers poisoned")
                    .iter()
                    .filter_map(|sub| match &sub.kind {
                        crate::ipc::SubscriptionKind::Modifiers(triggers) => {
                            Some(triggers.iter().fold(0u32, |mask, t| mask | t.mask))
                        }
                        _ => None,
                    })
                    .fold(0u32, |a, b| a | b)
            })
            .unwrap_or(0);
        for seat in self.seats.values_mut() {
            if seat.xkb_seat.is_none() {
                seat.xkb_seat = Some(river_xkb.get_seat(
                    &seat.proxy,
                    qh,
                    seat.proxy.id(),
                ));
            }
            if seat.last_modifier_watch != desired {
                if let Some(xkb_seat) = seat.xkb_seat.as_ref() {
                    xkb_seat.modifiers_watch(Modifiers::from_bits_truncate(desired));
                }
                seat.last_modifier_watch = desired;
            }
        }
    }

    /// Deliver modifier transitions from a seat to modifier subscribers.
    pub fn handle_modifiers_update(&mut self, old: u32, new: u32) {
        if old == new {
            return;
        }
        if let Some(ipc) = self.ipc.as_ref() {
            ipc.notify_modifiers(old, new);
        }
    }

    // ── Manage/Render cycle ──────────────────────────────────────────────

    pub fn handle_manage_start(
        &mut self,
        proxy: &RiverWindowManagerV1,
        river_xkb: &RiverXkbBindingsV1,
        river_outputs: &std::collections::HashMap<
            u64,
            crate::protocol::river_output_v1::RiverOutputV1,
        >,
        qh: &QueueHandle<AppData>,
    ) {
        let manage_t0 = std::time::Instant::now();
        let prev_focused_frame = self.workspaces.focused_workspace().focused_frame;

        self.remove_closed_outputs();
        self.remove_closed_windows();
        self.remove_closed_seats();
        if crate::state::restore_output_workspaces(&mut self.workspaces, &self.saved_output_workspaces) {
            self.saved_output_workspaces.clear();
        }
        self.sync_window_titles();
        self.init_new_windows();
        self.init_new_seats(river_xkb, qh);
        self.sync_modifier_watch(river_xkb, qh);
        let t_init = manage_t0.elapsed();

        // Check if any keyboard action is pending (before handle_pending_actions consumes it)
        let has_keyboard_action = self
            .seats
            .values()
            .any(|s| !matches!(s.pending_action, Action::None));

        self.handle_pending_actions(proxy, river_outputs);
        let t_actions = manage_t0.elapsed();
        self.handle_control_requests(river_outputs);
        let t_control = manage_t0.elapsed();
        // Apply live pointer resize/move deltas during manage (including any
        // final delta arriving in the same cycle as OpRelease) so
        // `apply_window_management` proposes the updated dimensions on the
        // same frame (eliminating the 1-frame lag vs borders/size badges).
        self.handle_seat_ops();
        self.finish_released_seat_ops();
        self.enforce_app_bindings();
        let t_bindings = manage_t0.elapsed();
        self.apply_window_management(proxy);
        let t_wm = manage_t0.elapsed();
        self.update_binding_modes();

        // Cursor follows focus: only warp when a keyboard action changed focus,
        // not when focus-follows-mouse did (to avoid feedback loops)
        let new_focused_frame = self.workspaces.focused_workspace().focused_frame;
        if self.config.general.cursor_follows_focus
            && new_focused_frame != prev_focused_frame
            && has_keyboard_action
        {
            self.warp_cursor_to_frame(new_focused_frame);
        }

        // Output layout is fully owned by the monitors module via
        // wlr-output-management. We just clear the legacy flag here so the
        // workspace reassignment path stays consistent.
        if self.workspaces.outputs_changed {
            self.workspaces.outputs_changed = false;
        }
        let t_profile = manage_t0.elapsed();
        let t_hook = manage_t0.elapsed();

        // Update waybar workspace display via FIFO
        if let Some(ipc) = self.ipc.as_mut() {
            ipc.update(&self.workspaces, &self.config.appearance);
        }
        let t_ipc = manage_t0.elapsed();
        if let Some(control) = self.control.as_ref() {
            control.update_snapshot(crate::control::build_snapshot(self));
        }

        let manage_elapsed = manage_t0.elapsed();
        if manage_elapsed.as_millis() > 100 {
            log::warn!(
                "SLOW manage cycle: {:?} (init={:?} actions={:?} control={:?} bindings={:?} wm={:?} profile={:?} hook={:?} ipc={:?})",
                manage_elapsed, t_init, t_actions, t_control, t_bindings, t_wm, t_profile, t_hook, t_ipc
            );
        } else {
            log::debug!("manage cycle: {:?}", manage_elapsed);
        }

        proxy.manage_finish();
    }

    /// Enforce app bindings by moving bound windows into a visible bound frame
    /// whenever one exists and the window is not already in any visible bound
    /// frame for its app (supports exact and wildcard patterns).
    pub(crate) fn enforce_app_bindings(&mut self) {
        // Collect moves to avoid borrow issues: (window_id, src_frame_id, dst_ws_idx, dst_frame_id)
        let mut moves: Vec<(u64, crate::layout::FrameId, usize, crate::layout::FrameId)> =
            Vec::new();

        for win in &self.windows {
            if win.floating || win.closed || win.app_id.is_empty() {
                continue;
            }
            let Some(locations) = self.app_bindings.locations_for(&win.app_id) else {
                continue;
            };
            // Resolve all currently visible bound frames for this app.
            let visible_targets: Vec<(usize, crate::layout::FrameId)> = locations
                .iter()
                .filter_map(|loc| {
                    let ws = self
                        .workspaces
                        .workspaces
                        .iter()
                        .find(|w| w.name == loc.workspace)?;
                    ws.active_output?;
                    let frame_ids = ws.root.all_frame_ids();
                    let fid = *frame_ids.get(loc.frame_index)?;
                    Some((ws.id.0, fid))
                })
                .collect();

            let Some(&(dst_ws_idx, dst_fid)) = visible_targets.first() else {
                continue;
            };

            let current = self.workspaces.workspaces.iter().find_map(|ws| {
                ws.root
                    .find_frame_with_window(win.id)
                    .map(|fid| (ws.id.0, fid))
            });
            let Some((current_ws_idx, current_frame)) = current else {
                continue;
            };

            // If the window is already in ANY visible bound frame for its app, leave it there.
            if !visible_targets.contains(&(current_ws_idx, current_frame)) {
                moves.push((win.id, current_frame, dst_ws_idx, dst_fid));
            }
        }

        // Execute moves
        for (wid, src_fid, dst_ws_idx, dst_fid) in moves {
            // Get window ref
            let win_ref = self.workspaces.workspaces.iter().find_map(|ws| {
                ws.root
                    .find_frame(src_fid)
                    .and_then(|f| f.windows.iter().find(|w| w.window_id == wid).cloned())
            });

            if let Some(win_ref) = win_ref {
                // Remove from source
                for ws in &mut self.workspaces.workspaces {
                    if let Some(frame) = ws.root.find_frame_mut(src_fid) {
                        frame.remove_window(wid);
                    }
                }
                // Add to destination
                if let Some(frame) = self.workspaces.workspaces[dst_ws_idx]
                    .root
                    .find_frame_mut(dst_fid)
                {
                    frame.add_window(win_ref);
                }
                if let Some(win) = self.windows.iter_mut().find(|w| w.id == wid) {
                    win.frame_id = Some(dst_fid);
                }
                log::info!("Auto-moved bound window {wid} to its visible bound frame");
            }
        }
    }

    fn handle_control_requests(
        &mut self,
        river_outputs: &std::collections::HashMap<
            u64,
            crate::protocol::river_output_v1::RiverOutputV1,
        >,
    ) {
        let requests = self
            .control
            .as_ref()
            .map(crate::control::ControlState::take_pending)
            .unwrap_or_default();
        for req in requests {
            match req {
                crate::control::ControlRequest::FocusWindow(id) => {
                    self.focus_window_by_id(id);
                }
                crate::control::ControlRequest::FocusWindowByIdentifier(identifier) => {
                    self.focus_window_by_identifier(&identifier);
                }
                crate::control::ControlRequest::SwitchWorkspace(name) => {
                    self.switch_workspace_hiding_hidden_windows(&name);
                }
                crate::control::ControlRequest::MoveWorkspace { name, output, reply } => {
                    let result = self.move_workspace_to_output(name.as_deref(), &output, river_outputs);
                    let _ = reply.send(result);
                }
                crate::control::ControlRequest::Bind {
                    app_id,
                    workspace,
                    frame_index,
                    dimensions,
                } => {
                    use crate::app_bindings::BoundLocation;
                    let loc = BoundLocation {
                        workspace: workspace.clone(),
                        frame_index,
                        fixed_dimensions: dimensions,
                    };
                    self.app_bindings.bindings.insert(app_id.clone(), vec![loc]);
                    self.app_bindings.save();
                    log::info!(
                        "Bound '{}' to {} frame #{} dims={:?}",
                        app_id,
                        workspace,
                        frame_index,
                        dimensions
                    );
                }
                crate::control::ControlRequest::Unbind(app_id) => {
                    self.app_bindings.bindings.remove(&app_id);
                    self.app_bindings.save();
                    log::info!("Unbound '{}'", app_id);
                }
                crate::control::ControlRequest::SaveMonitors => {
                    // Snapshot live monitor state into the saved profile for
                    // the current monitor set. AppData handles the actual
                    // snapshot+save in `flush_save_monitors_request` because
                    // `Monitors` lives on AppData, not on WindowManager.
                    self.save_monitors_pending = true;
                }
                crate::control::ControlRequest::ForgetMonitors => {
                    self.forget_monitors_pending = true;
                }
                crate::control::ControlRequest::ToggleFloatingSplit => {
                    self.toggle_floating_split();
                }
                crate::control::ControlRequest::SetFixedDimensions(app_id, dims) => {
                    // Apply to all current bindings for this app
                    if let Some(locs) = self.app_bindings.bindings.get(&app_id) {
                        let locs: Vec<_> = locs
                            .iter()
                            .map(|l| (l.workspace.clone(), l.frame_index))
                            .collect();
                        for (ws, fi) in locs {
                            self.app_bindings
                                .set_fixed_dimensions(&app_id, &ws, fi, dims);
                        }
                    }
                    log::info!(
                        "Set fixed dimensions {:?} for all bindings of '{}'",
                        dims,
                        app_id
                    );
                }
            }
        }
    }

    fn focus_window_by_identifier(&mut self, identifier: &str) {
        let Some(id) = self
            .windows
            .iter()
            .find(|w| w.identifier.as_deref() == Some(identifier))
            .map(|w| w.id)
        else {
            log::warn!("focus-window-by-identifier: no window with identifier {identifier}");
            return;
        };
        self.focus_window_by_id(id);
    }

    fn focus_window_by_id(&mut self, id: u64) {
        // Handle floating windows (not stored in frame.windows).
        if let Some(win) = self.windows.iter().find(|w| w.id == id && w.floating) {
            let owner_ws = win.frame_id.and_then(|fid| {
                self.workspaces
                    .workspaces
                    .iter()
                    .find(|ws| ws.root.find_frame(fid).is_some())
                    .map(|ws| (ws.id, ws.name.clone(), ws.active_output.is_some()))
            });
            if let Some((ws_id, ws_name, was_visible)) = owner_ws {
                if !was_visible {
                    self.switch_workspace_hiding_hidden_windows(&ws_name);
                }
                self.workspaces.focused_workspace = ws_id;
            }
            self.focused_floating = Some(id);
            return;
        }

        for idx in 0..self.workspaces.workspaces.len() {
            let (ws_id, ws_name, frame_id, was_visible) = {
                let ws = &self.workspaces.workspaces[idx];
                let Some(frame_id) = ws.root.find_frame_with_window(id) else {
                    continue;
                };
                (ws.id, ws.name.clone(), frame_id, ws.active_output.is_some())
            };

            if !was_visible {
                self.switch_workspace_hiding_hidden_windows(&ws_name);
            }

            if let Some(ws) = self.workspaces.workspaces.get_mut(ws_id.0) {
                if let Some(frame) = ws.root.find_frame_mut(frame_id)
                    && let Some(tab_idx) = frame.windows.iter().position(|w| w.window_id == id)
                {
                    frame.set_active_tab(tab_idx);
                }
                ws.focused_frame = frame_id;
            }

            self.focused_floating = None;
            self.workspaces.focused_workspace = ws_id;
            return;
        }
    }

    pub fn handle_render_start(
        &mut self,
        proxy: &RiverWindowManagerV1,
        shm: Option<&WlShm>,
        compositor: Option<&WlCompositor>,
        viewporter: Option<&crate::protocol::wp_viewporter::WpViewporter>,
        qh: &QueueHandle<AppData>,
    ) {
        let render_t0 = std::time::Instant::now();
        self.handle_seat_ops();
        self.apply_layout_positions(proxy, shm, compositor, viewporter, qh);

        // Show/hide drag preview and resize overlays
        if let (Some(shm), Some(compositor)) = (shm, compositor) {
            self.update_drag_preview(proxy, shm, compositor, qh);
            self.update_resize_highlight(proxy, shm, compositor, qh);
            self.update_resize_size_overlays(proxy, shm, compositor, viewporter, qh);
        }

        let render_elapsed = render_t0.elapsed();
        if render_elapsed.as_millis() > 100 {
            log::warn!("SLOW render cycle: {:?}", render_elapsed);
        } else {
            log::debug!("render cycle: {:?}", render_elapsed);
        }

        proxy.render_finish();
    }

    fn update_drag_preview(
        &mut self,
        wm_proxy: &RiverWindowManagerV1,
        shm: &WlShm,
        compositor: &WlCompositor,
        qh: &QueueHandle<AppData>,
    ) {
        // Check if there's an active move drag on a tiled window
        let drag_pos: Option<(i32, i32)> = self.seats.values().find_map(|s| {
            if s.op_release {
                return None;
            }
            match &s.op {
                SeatOp::Move { window_id, .. } => {
                    // Only show drop preview for tiled windows, not floating
                    let is_floating = self
                        .windows
                        .iter()
                        .find(|w| w.id == *window_id)
                        .is_some_and(|w| w.floating);
                    if is_floating {
                        None
                    } else {
                        Some((s.pointer_x, s.pointer_y))
                    }
                }
                _ => None,
            }
        });

        if let Some((px, py)) = drag_pos {
            let gap = self.config.general.gap as i32;
            let target = crate::pointer_ops::find_drop_target(&self.workspaces, px, py, gap);
            if let Some((_ws_id, _frame_id, rect, zone)) = target {
                let ratio = self.config.general.default_split_ratio;
                let area = zone.preview_rect(&rect, ratio, gap);
                self.drag_preview
                    .show(&area, &zone, compositor, wm_proxy, shm, qh);
                return;
            }
        }

        self.drag_preview.hide();
    }

    fn update_resize_highlight(
        &mut self,
        wm_proxy: &RiverWindowManagerV1,
        shm: &WlShm,
        compositor: &WlCompositor,
        qh: &QueueHandle<AppData>,
    ) {
        // Find active resize op's boundary paths (both axes)
        #[allow(clippy::type_complexity)]
        let active_paths: Option<(WorkspaceId, Option<Vec<bool>>, Option<Vec<bool>>)> =
            self.seats.values().find_map(|s| {
                if s.op_release {
                    return None;
                }
                match &s.op {
                    SeatOp::Resize {
                        workspace_id,
                        h_boundary_path,
                        v_boundary_path,
                        ..
                    }
                    | SeatOp::ResizeEmpty {
                        workspace_id,
                        h_boundary_path,
                        v_boundary_path,
                        ..
                    } => Some((
                        *workspace_id,
                        h_boundary_path.clone(),
                        v_boundary_path.clone(),
                    )),
                    _ => None,
                }
            });

        let mut showed_h = false;
        let mut showed_v = false;

        if let Some((ws_id, h_path, v_path)) = active_paths
            && let Some(ws) = self.workspaces.workspaces.get(ws_id.0)
        {
            let gap = self.config.general.gap as i32;
            if let Some(area) = ws
                .active_output
                .and_then(|oid| self.workspaces.output(oid))
                .map(|o| o.usable_rect())
            {
                let color =
                    crate::config::hex_to_argb(&self.config.appearance.resize_highlight);

                // Show H boundary highlight (reads current boundary pos from the tree,
                // which reflects the already-adjusted ratio — no lag)
                if let Some(ref hp) = h_path
                    && let Some((pos, orient)) = ws.root.boundary_at_path(area, hp, gap)
                {
                    self.resize_highlight_h.show(
                        &orient, pos, &area, color, 4, compositor, wm_proxy, shm, qh,
                    );
                    showed_h = true;
                }

                // Show V boundary highlight
                if let Some(ref vp) = v_path
                    && let Some((pos, orient)) = ws.root.boundary_at_path(area, vp, gap)
                {
                    self.resize_highlight_v.show(
                        &orient, pos, &area, color, 4, compositor, wm_proxy, shm, qh,
                    );
                    showed_v = true;
                }
            }
        }

        if !showed_h {
            self.resize_highlight_h.hide();
        }
        if !showed_v {
            self.resize_highlight_v.hide();
        }
    }

    /// Collect all frames whose live window dimensions should be displayed
    /// during the current pointer or keyboard resize.
    pub(crate) fn collect_resize_size_targets(&self) -> Vec<crate::decorations::ResizeSizeTarget> {
        let gap = self.config.general.gap as i32;
        let border = self.config.general.border_width as i32;

        let pointer_target: Option<(WorkspaceId, Vec<FrameId>)> =
            self.seats.values().find_map(|s| {
                if s.op_release {
                    return None;
                }
                match &s.op {
                    SeatOp::Resize {
                        workspace_id,
                        window_id,
                        h_boundary_path,
                        v_boundary_path,
                        ..
                    } => {
                        let ws = self.workspaces.workspaces.get(workspace_id.0)?;
                        let mut ids = Vec::new();
                        if let Some(hp) = h_boundary_path {
                            ids.extend(ws.root.frame_ids_at_path(hp));
                        }
                        if let Some(vp) = v_boundary_path {
                            ids.extend(ws.root.frame_ids_at_path(vp));
                        }
                        if ids.is_empty()
                            && let Some(fid) = ws.root.find_frame_with_window(*window_id)
                        {
                            ids.push(fid);
                        }
                        Some((*workspace_id, ids))
                    }
                    SeatOp::ResizeEmpty {
                        workspace_id,
                        frame_id,
                        h_boundary_path,
                        v_boundary_path,
                        ..
                    } => {
                        let ws = self.workspaces.workspaces.get(workspace_id.0)?;
                        let mut ids = Vec::new();
                        if let Some(hp) = h_boundary_path {
                            ids.extend(ws.root.frame_ids_at_path(hp));
                        }
                        if let Some(vp) = v_boundary_path {
                            ids.extend(ws.root.frame_ids_at_path(vp));
                        }
                        if ids.is_empty() {
                            ids.push(*frame_id);
                        }
                        Some((*workspace_id, ids))
                    }
                    SeatOp::ResizeFloat {
                        workspace_id,
                        frame_id,
                        split_path,
                        first_half,
                        ..
                    } => {
                        let ws = self.workspaces.workspaces.get(workspace_id.0)?;
                        let mut ids = ws.root.frame_ids_in_half(split_path, *first_half);
                        if ids.is_empty() {
                            ids.push(*frame_id);
                        }
                        Some((*workspace_id, ids))
                    }
                    _ => None,
                }
            });

        let (ws_id, frame_ids, accent_color) = if let Some((ws_id, ids)) = pointer_target {
            let accent = crate::config::hex_to_argb(&self.config.appearance.active_border);
            (ws_id, ids, accent)
        } else if self.mode == InputMode::Resize {
            let ws_id = self.workspaces.focused_workspace;
            let Some(ws) = self.workspaces.workspaces.get(ws_id.0) else {
                return Vec::new();
            };
            let mut ids = vec![ws.focused_frame];
            // Only show previously resized split siblings while focus remains
            // inside that split; focusing another frame resets the visible set.
            if self.resize_mode_frames.contains(&ws.focused_frame) {
                ids.extend(self.resize_mode_frames.iter().copied());
            }
            let accent = crate::config::hex_to_argb(crate::rendering::RESIZE_MODE_BORDER_HEX);
            (ws_id, ids, accent)
        } else {
            return Vec::new();
        };

        let Some(ws) = self.workspaces.workspaces.get(ws_id.0) else {
            return Vec::new();
        };
        let Some(output) = ws.active_output.and_then(|oid| self.workspaces.output(oid)) else {
            return Vec::new();
        };
        let area = output.usable_rect();
        let fractional_scale = output.fractional_scale();

        let target_set: std::collections::HashSet<FrameId> = frame_ids.into_iter().collect();
        if target_set.is_empty() {
            return Vec::new();
        }

        let layouts = ws.root.calculate_layout(area, gap);
        let all_ids = ws.root.all_frame_ids();
        let mut targets = Vec::new();

        for (frame_id, rect) in layouts {
            if !target_set.contains(&frame_id) {
                continue;
            }
            let active_win = ws
                .root
                .find_frame(frame_id)
                .and_then(|f| f.active_window());
            // Don't draw a tiled-size badge on top of a fullscreen window.
            if let Some(w) = active_win
                && self
                    .windows
                    .iter()
                    .any(|mw| mw.id == w.window_id && mw.fullscreen)
            {
                continue;
            }
            let fixed = active_win.and_then(|w| {
                let fi = all_ids.iter().position(|id| *id == frame_id)?;
                self.app_bindings
                    .fixed_dimensions_for(&w.app_id, &ws.name, fi)
            });
            let (width, height) =
                crate::rendering::tiled_window_dimensions(rect, border, fixed);

            let anchor = if active_win.is_some() {
                Rect::new(
                    rect.x + border,
                    rect.y + border + crate::decorations::TAB_BAR_HEIGHT,
                    (rect.width - border * 2).max(1),
                    (rect.height - border * 2 - crate::decorations::TAB_BAR_HEIGHT).max(1),
                )
            } else {
                rect
            };

            targets.push(crate::decorations::ResizeSizeTarget {
                frame_id,
                anchor,
                bounds: area,
                width,
                height,
                accent_color,
                fractional_scale,
            });
        }

        targets
    }

    fn update_resize_size_overlays(
        &mut self,
        wm_proxy: &RiverWindowManagerV1,
        shm: &WlShm,
        compositor: &WlCompositor,
        viewporter: Option<&crate::protocol::wp_viewporter::WpViewporter>,
        qh: &QueueHandle<AppData>,
    ) {
        let targets = self.collect_resize_size_targets();
        if targets.is_empty() {
            self.resize_size_overlays.hide_all();
        } else {
            self.resize_size_overlays.show_targets(
                &targets,
                &self.colors,
                compositor,
                wm_proxy,
                shm,
                viewporter,
                qh,
            );
        }
    }

    // ── Window lifecycle ─────────────────────────────────────────────────

    fn remove_closed_windows(&mut self) {
        let closed_ids: Vec<u64> = self
            .windows
            .iter()
            .filter(|w| w.closed)
            .map(|w| w.id)
            .collect();

        for id in &closed_ids {
            // Remove from frame
            for ws in &mut self.workspaces.workspaces {
                if let Some(frame) = ws
                    .root
                    .find_frame_with_window(*id)
                    .and_then(|fid| ws.root.find_frame_mut(fid))
                {
                    frame.remove_window(*id);
                }
            }

            // Cancel any seat ops referencing this window
            let mut end_resize_ids: Vec<u64> = Vec::new();
            for seat in self.seats.values_mut() {
                seat.resizing_windows.retain(|wid| *wid != *id);
                match &seat.op {
                    SeatOp::Move { window_id, .. } | SeatOp::Resize { window_id, .. }
                        if *window_id == *id =>
                    {
                        end_resize_ids.append(&mut seat.resizing_windows);
                        seat.op = SeatOp::None;
                        seat.op_release = false;
                        seat.proxy.op_end();
                    }
                    _ => {}
                }
            }
            for wid in end_resize_ids {
                if let Some(win) = self.windows.iter_mut().find(|w| w.id == wid && !w.closed) {
                    win.proxy.inform_resize_end();
                    win.last_proposed_width = 0;
                    win.last_proposed_height = 0;
                }
            }
        }

        // Explicitly destroy River protocol objects for closed windows so they
        // do not leak server-side resources.
        for win in &self.windows {
            if win.closed {
                win.node.destroy();
                win.proxy.destroy();
            }
        }

        self.windows.retain(|w| !w.closed);
    }

    fn remove_closed_outputs(&mut self) {
        let removed: Vec<OutputId> = self
            .workspaces
            .outputs
            .iter()
            .filter(|o| o.removed)
            .map(|o| o.id)
            .collect();
        if removed.is_empty() {
            return;
        }
        for id in &removed {
            self.workspaces.remove_output(*id);
        }
        // After a disconnect, the remaining outputs' assignments are still
        // valid — workspaces that lost their monitor are simply invisible.
        // Re-run the algorithm so any unplaced workspaces with matching
        // preferences can move into freed slots if appropriate.
        self.workspaces.maybe_reassign_outputs();
        // Make sure focus lands on something visible.
        let focused_visible = self
            .workspaces
            .workspaces
            .get(self.workspaces.focused_workspace.0)
            .is_some_and(|ws| ws.active_output.is_some());
        if !focused_visible
            && let Some(ws) = self
                .workspaces
                .workspaces
                .iter()
                .find(|ws| ws.active_output.is_some())
        {
            self.workspaces.focused_workspace = ws.id;
        }
    }

    fn sync_window_titles(&mut self) {
        for win in &self.windows {
            for ws in &mut self.workspaces.workspaces {
                if let Some(frame_id) = ws.root.find_frame_with_window(win.id)
                    && let Some(frame) = ws.root.find_frame_mut(frame_id)
                    && let Some(wref) = frame.windows.iter_mut().find(|w| w.window_id == win.id)
                    && (wref.title != win.title || wref.app_id != win.app_id)
                {
                    wref.title = win.title.clone();
                    wref.app_id = win.app_id.clone();
                }
            }
        }
    }

    fn remove_closed_seats(&mut self) {
        self.seats.retain(|_, seat| {
            if seat.removed {
                for entry in seat.xkb_bindings.values() {
                    entry.proxy.destroy();
                }
                if let Some(xkb_seat) = seat.xkb_seat.take() {
                    xkb_seat.destroy();
                }
                for entry in seat.pointer_bindings.values() {
                    entry.proxy.destroy();
                }
                seat.proxy.destroy();
                false
            } else {
                true
            }
        });
    }

    fn init_new_windows(&mut self) {
        let had_new_windows = self.windows.iter().any(|window| window.new);
        let existing_app_ids: Vec<String> = self.windows.iter()
            .filter(|w| !w.new)
            .map(|w| w.app_id.clone())
            .collect();

        let mut revealed_bound_ws = false;
        for window in self.windows.iter_mut().filter(|w| w.new) {
            let title_preview: String = window.title.chars().take(40).collect();
            log::info!(
                "Placing window '{}' (id={}, identifier={:?}, title='{}')",
                window.app_id,
                window.id,
                window.identifier.as_deref().unwrap_or("none"),
                title_preview,
            );

            // Auto-float windows that look like popups/notifications:
            // - Already floating (from parent/dimensions_hint in dispatch)
            // - Window has no title but another window with same app_id exists
            //   (catches Thunderbird notifications, dialog popups, etc.)
            if !window.floating
                && !window.app_id.is_empty()
                && window.title.is_empty()
                && existing_app_ids.contains(&window.app_id)
            {
                window.floating = true;
                window.floating_kind = FloatingKind::Notification;
                log::info!("Auto-floating popup {} (untitled, app '{}' already open)", window.id, window.app_id);
            }

            // Note: when find_target returns AlreadyPlaced, the window is placed
            // as a tab in the bound frame (see below). We don't auto-float here
            // because we can't reliably distinguish dialogs from legitimate
            // second windows (e.g. Vivaldi's multiple browser windows).

            if window.floating {
                if window.frame_id.is_none() {
                    let focused_ws = &self.workspaces.workspaces[self.workspaces.focused_workspace.0];
                    window.frame_id = Some(focused_ws.focused_frame);
                }
                // River requires propose_dimensions() for new windows to render.
                let (fw, fh) = if window.width > 0 && window.height > 0 {
                    (window.width, window.height)
                } else {
                    (0, 0)
                };
                window.proxy.propose_dimensions(fw, fh);

                // Position floating window on the focused output.
                // Notifications go to top-right, dialogs go to center.
                let focused_ws = &self.workspaces.workspaces[self.workspaces.focused_workspace.0];
                if let Some(output) = focused_ws
                    .active_output
                    .and_then(|oid| self.workspaces.output(oid))
                {
                    let area = output.usable_rect();
                    window.position_floating(area);
                    // Mark as positioned only if we used real dimensions
                    window.float_positioned = fw > 0 && fh > 0;
                }

                window.new = false;
                continue;
            }

            // Try to restore window to its saved position
            let restored = self.saved_state.as_mut().and_then(|state| {
                crate::state::match_window_to_saved_frame(
                    &self.workspaces,
                    state,
                    &window.app_id,
                    &window.title,
                    window.identifier.as_deref(),
                )
            });

            let binding_target = self
                .app_bindings
                .find_target(&window.app_id, &self.workspaces);

            // Track whether placement came from an app binding (vs. restore or
            // default). Bound apps launching onto a hidden workspace should
            // auto-switch so the user actually sees them — otherwise a window
            // silently lands at 0x0 on an off-screen workspace and the only
            // way to find it is `notion-ctl focus-window-by-identifier`.
            // Restores are exempt (they preserve the user's last on-screen
            // view at startup); the default branch targets the focused
            // workspace which is already visible.
            let from_binding = restored.is_none()
                && matches!(
                    &binding_target,
                    crate::app_bindings::FindTargetResult::Target(_, _)
                        | crate::app_bindings::FindTargetResult::AlreadyPlaced(_, _)
                );

            let (target_ws_idx, frame_id) = if let Some((ws_id, fid)) = restored {
                log::info!(
                    "Restoring window '{}' to workspace '{}' frame {:?}",
                    window.app_id,
                    self.workspaces.workspaces[ws_id.0].name,
                    fid
                );
                (ws_id.0, fid)
            } else if let crate::app_bindings::FindTargetResult::Target(ws_id, fid)
            | crate::app_bindings::FindTargetResult::AlreadyPlaced(ws_id, fid) =
                binding_target
            {
                log::info!(
                    "Placing window '{}' in bound frame on workspace '{}'",
                    window.app_id,
                    self.workspaces.workspaces[ws_id.0].name,
                );
                (ws_id.0, fid)
            } else {
                // Default: place in focused frame of focused workspace
                let ws_idx = self.workspaces.focused_workspace.0;
                (ws_idx, self.workspaces.workspaces[ws_idx].focused_frame)
            };

            // Reveal the target workspace if the binding placed this window on
            // a hidden one. Without this, a bound app launched from the
            // keyboard/launcher vanishes onto an off-screen workspace — the
            // window gets 0x0 dimensions and rofi sees it but cannot surface
            // it (single-instance apps like KeePassXC won't even spawn a new
            // window to retarget). Switching here mirrors what
            // `focus-window-by-identifier` does manually.
            //
            // The decision is a pure predicate so the policy can be unit-tested
            // without spinning up Wayland proxies (see
            // [`should_reveal_bound_workspace`]).
            if should_reveal_bound_workspace(
                restored.is_some(),
                from_binding,
                self.workspaces.workspaces[target_ws_idx]
                    .active_output
                    .is_some(),
            ) {
                let ws_name = self.workspaces.workspaces[target_ws_idx].name.clone();
                log::info!(
                    "Bound target workspace '{}' is hidden; switching to reveal newly placed window",
                    ws_name
                );
                self.workspaces.switch_workspace(&ws_name);
                revealed_bound_ws = true;
            }

            if let Some(frame) = self.workspaces.workspaces[target_ws_idx]
                .root
                .find_frame_mut(frame_id)
            {
                let win_ref = WindowRef {
                    window_id: window.id,
                    app_id: window.app_id.clone(),
                    title: window.title.clone(),
                };
                // Use quiet add during restore to preserve saved active_tab
                if restored.is_some() {
                    frame.add_window_quiet(win_ref);
                } else {
                    frame.add_window(win_ref);
                }
                window.frame_id = Some(frame_id);
            }

            // Set initial properties
            window.proxy.use_ssd();
            window
                .proxy
                .set_tiled(Edges::Left | Edges::Right | Edges::Top | Edges::Bottom);
            window.new = false;
        }
        if revealed_bound_ws {
            self.hide_hidden_workspace_windows();
        }

        // Restore by identity, not by the compositor's reconnect announcement
        // order. Keep new/unmatched windows after the restored tabs.
        if !self.saved_tabs.is_empty() {
            let identifiers = self.windows.iter()
                .filter_map(|window| Some((window.id, window.identifier.as_deref()?)))
                .collect();
            for (frame_id, tabs) in &self.saved_tabs {
                for ws in &mut self.workspaces.workspaces {
                    if let Some(frame) = ws.root.find_frame_mut(*frame_id) {
                        tabs.restore(frame, &identifiers);
                    }
                }
            }
        }

        if let Some(ref state) = self.saved_state {
            // Clear saved state after 2 cycles with no new windows
            if had_new_windows {
                self.restore_cycles_without_new = 0;
            } else {
                self.restore_cycles_without_new += 1;
            }
            if !crate::state::has_remaining_matches(state) || self.restore_cycles_without_new > 2 {
                log::info!("All saved windows restored, clearing saved state");
                self.saved_state = None;
                self.saved_tabs.clear();
                // Keep saved_output_workspaces until outputs have stable
                // identity and restore_output_workspaces has had a chance to
                // run (avoids dropping it on ManageStart #1 before wl_output
                // descriptions arrive).
                if self.workspaces.all_outputs_have_geometry()
                    && self.workspaces.all_outputs_have_stable_identity()
                {
                    self.saved_output_workspaces.clear();
                }
            }
        }
    }

    fn init_new_seats(&mut self, river_xkb: &RiverXkbBindingsV1, qh: &QueueHandle<AppData>) {
        for seat in self.seats.values_mut() {
            if !seat.new {
                continue;
            }

            log::info!(
                "Initializing seat, registering {} normal + {} resize bindings",
                self.normal_bindings.len(),
                self.resize_bindings.len()
            );
            // Register normal mode bindings
            for binding in &self.normal_bindings {
                let mods = Modifiers::from_bits_truncate(binding.modifiers);
                let proxy = river_xkb.get_xkb_binding(
                    &seat.proxy,
                    binding.keysym,
                    mods,
                    qh,
                    seat.proxy.id(),
                );

                if let Some(layout) = binding.layout_override {
                    proxy.set_layout_override(layout);
                }
                if !self.session_locked && self.mode == InputMode::Normal {
                    proxy.enable();
                }

                seat.xkb_bindings.insert(
                    proxy.id(),
                    XkbBindingEntry {
                        proxy,
                        action: binding.action.clone(),
                        mode: InputMode::Normal,
                    },
                );
            }

            // Register resize mode bindings (start disabled)
            for binding in &self.resize_bindings {
                let mods = Modifiers::from_bits_truncate(binding.modifiers);
                let proxy = river_xkb.get_xkb_binding(
                    &seat.proxy,
                    binding.keysym,
                    mods,
                    qh,
                    seat.proxy.id(),
                );

                if let Some(layout) = binding.layout_override {
                    proxy.set_layout_override(layout);
                }
                // Resize bindings start disabled

                seat.xkb_bindings.insert(
                    proxy.id(),
                    XkbBindingEntry {
                        proxy,
                        action: binding.action.clone(),
                        mode: InputMode::Resize,
                    },
                );
            }

            // Register pointer bindings (Mod+Left=move, Mod+Right=resize)
            {
                const BTN_LEFT: u32 = 0x110;
                const BTN_RIGHT: u32 = 0x111;

                // Use the configured leader (Super by default) for
                // Leader+LMB move / Leader+RMB resize rather than inferring
                // from normal_bindings[0] (which could be an unmodified media
                // key in a custom profile).
                let pointer_mods = Modifiers::from_bits_truncate(self.pointer_modifiers);

                let move_proxy =
                    seat.proxy
                        .get_pointer_binding(BTN_LEFT, pointer_mods, qh, seat.proxy.id());
                move_proxy.enable();
                seat.pointer_bindings.insert(
                    move_proxy.id(),
                    PointerBindingEntry {
                        proxy: move_proxy,
                        action: Action::ToggleFloat, // marker: this is the move binding
                        is_move: true,
                    },
                );

                let resize_proxy =
                    seat.proxy
                        .get_pointer_binding(BTN_RIGHT, pointer_mods, qh, seat.proxy.id());
                resize_proxy.enable();
                seat.pointer_bindings.insert(
                    resize_proxy.id(),
                    PointerBindingEntry {
                        proxy: resize_proxy,
                        action: Action::None,
                        is_move: false,
                    },
                );
            }

            seat.new = false;
            self.last_applied_binding_mode = None;
        }
    }

    // ── Action dispatch ──────────────────────────────────────────────────

    fn handle_pending_actions(
        &mut self,
        wm_proxy: &RiverWindowManagerV1,
        river_outputs: &std::collections::HashMap<
            u64,
            crate::protocol::river_output_v1::RiverOutputV1,
        >,
    ) {
        // Collect actions from all seats first — we need to know if there's
        // a keyboard action before applying focus-follows-mouse
        let actions: Vec<(Action, Option<u64>)> = self
            .seats
            .values_mut()
            .map(|seat| {
                let action = std::mem::replace(&mut seat.pending_action, Action::None);
                (
                    action,
                    seat.interacted.take().map(|w| w.id().protocol_id() as u64),
                )
            })
            .collect();

        if self.session_locked {
            return;
        }
        let has_keyboard_action = actions.iter().any(|(a, _)| !matches!(a, Action::None));

        // Handle window interactions (click-to-focus, tab switching)
        // Skip if a tab click was just processed (would override the tab switch)
        let suppress = self.suppress_interaction;
        self.suppress_interaction = false;
        for (_, interacted_id) in &actions {
            if suppress {
                break;
            }
            if let Some(wid) = interacted_id {
                // Check if this is a floating window
                let is_floating = self
                    .windows
                    .iter()
                    .find(|w| w.id == *wid)
                    .is_some_and(|w| w.floating);

                if is_floating {
                    self.focused_floating = Some(*wid);
                    // Switch to the parent app's workspace if it's on a hidden workspace
                    if let Some(float_win) = self.windows.iter().find(|w| w.id == *wid) {
                        let app_id = float_win.app_id.clone();
                        // Find a tiled window with the same app_id
                        let parent_ws = self.windows.iter().find_map(|w| {
                            if w.id != *wid && w.app_id == app_id && !w.floating {
                                w.frame_id.and_then(|fid| {
                                    self.workspaces
                                        .workspaces
                                        .iter()
                                        .find(|ws| ws.root.find_frame(fid).is_some())
                                        .map(|ws| ws.id)
                                })
                            } else {
                                None
                            }
                        });
                        if let Some(ws_id) = parent_ws {
                            let ws = &self.workspaces.workspaces[ws_id.0];
                            if ws.active_output.is_none() {
                                // Hidden workspace — switch to it
                                let ws_name = ws.name.clone();
                                self.switch_workspace_hiding_hidden_windows(&ws_name);
                                log::info!(
                                    "Floating click: switched to workspace '{ws_name}' for parent app '{app_id}'",
                                );
                            }
                        }
                    }
                } else {
                    // Clicking a tiled window clears floating focus
                    self.focused_floating = None;
                    // Suppress tab switching during move/drop — the move handler
                    // will set focus after placing the window
                    let has_active_move = self.seats.values().any(|s| {
                        matches!(s.op, SeatOp::Move { .. }) || s.op_release
                    });
                    if !has_active_move {
                        // Find which frame this window is in and make it the active tab
                        for ws in &mut self.workspaces.workspaces {
                            if let Some(frame_id) = ws.root.find_frame_with_window(*wid) {
                                if let Some(frame) = ws.root.find_frame_mut(frame_id)
                                    && let Some(tab_idx) =
                                        frame.windows.iter().position(|w| w.window_id == *wid)
                                {
                                    frame.set_active_tab(tab_idx);
                                }
                                ws.focused_frame = frame_id;
                                self.workspaces.focused_workspace = ws.id;
                                break;
                            }
                        }
                    }
                }
            }
        }

        // Focus-follows-mouse (including floating windows).
        // Pause FFM while a pointer drag/resize op is active or a layer-shell
        // surface (e.g. rofi) holds keyboard focus so focus isn't stolen mid-op.
        let has_active_seat_op = self
            .seats
            .values()
            .any(|s| !matches!(s.op, SeatOp::None) || s.op_release);
        if self.config.general.focus_follows_mouse
            && !has_keyboard_action
            && !has_active_seat_op
            && !self.layer_shell_has_focus
        {
            // Check if pointer is hovering a floating window
            let hovered_floating: Option<u64> = self.seats.values().find_map(|seat| {
                let wid = seat.hovered.as_ref().map(|w| w.id().protocol_id() as u64)?;
                let is_floating = self
                    .windows
                    .iter()
                    .find(|w| w.id == wid)
                    .is_some_and(|w| w.floating);
                is_floating.then_some(wid)
            });

            if let Some(fid) = hovered_floating {
                self.focused_floating = Some(fid);
            } else {
                // Pointer is over a tiled area — clear floating focus
                self.focused_floating = None;

                let inputs: Vec<crate::focus::FocusInput> = self
                    .seats
                    .values()
                    .map(|seat| crate::focus::FocusInput {
                        hovered_window_id: seat
                            .hovered
                            .as_ref()
                            .map(|w| w.id().protocol_id() as u64),
                        pointer_x: seat.pointer_x,
                        pointer_y: seat.pointer_y,
                    })
                    .collect();
                self.apply_focus_follows_mouse(&inputs);
            }
        }

        for (action, _) in actions {
            self.perform_action(action, wm_proxy, river_outputs);
        }
    }

    /// Active tiled window IDs affected by a pointer resize op.
    pub(crate) fn active_windows_for_resize_op(&self, op: &SeatOp) -> Vec<u64> {
        let collect_boundary_frames = |ws_id: WorkspaceId,
                                       h_path: &Option<Vec<bool>>,
                                       v_path: &Option<Vec<bool>>|
         -> Vec<FrameId> {
            let Some(ws) = self.workspaces.workspaces.get(ws_id.0) else {
                return Vec::new();
            };
            let mut ids = Vec::new();
            if let Some(hp) = h_path {
                ids.extend(ws.root.frame_ids_at_path(hp));
            }
            if let Some(vp) = v_path {
                ids.extend(ws.root.frame_ids_at_path(vp));
            }
            ids
        };

        let (ws_id, frame_ids, fallback_window_id) = match op {
            SeatOp::Resize {
                workspace_id,
                window_id,
                h_boundary_path,
                v_boundary_path,
                ..
            } => (
                *workspace_id,
                collect_boundary_frames(*workspace_id, h_boundary_path, v_boundary_path),
                Some(*window_id),
            ),
            SeatOp::ResizeEmpty {
                workspace_id,
                h_boundary_path,
                v_boundary_path,
                ..
            } => (
                *workspace_id,
                collect_boundary_frames(*workspace_id, h_boundary_path, v_boundary_path),
                None,
            ),
            SeatOp::ResizeFloat {
                workspace_id,
                split_path,
                first_half,
                ..
            } => {
                let ids = self
                    .workspaces
                    .workspaces
                    .get(workspace_id.0)
                    .map(|ws| ws.root.frame_ids_in_half(split_path, *first_half))
                    .unwrap_or_default();
                (*workspace_id, ids, None)
            }
            _ => return Vec::new(),
        };

        let mut win_ids = Vec::new();
        if let Some(ws) = self.workspaces.workspaces.get(ws_id.0) {
            for fid in frame_ids {
                if let Some(active) = ws.root.find_frame(fid).and_then(|f| f.active_window())
                    && !win_ids.contains(&active.window_id)
                {
                    win_ids.push(active.window_id);
                }
            }
        }
        if let Some(wid) = fallback_window_id
            && !win_ids.contains(&wid)
        {
            win_ids.push(wid);
        }
        win_ids
    }

    /// End interactive resize on `window_ids` and force `apply_window_management`
    /// to re-propose their authoritative final dimensions alongside `resizing=false`.
    pub(crate) fn end_resize_for_windows(&mut self, window_ids: &[u64]) {
        for &wid in window_ids {
            if let Some(win) = self.windows.iter_mut().find(|w| w.id == wid && !w.closed) {
                win.proxy.inform_resize_end();
                win.last_proposed_width = 0;
                win.last_proposed_height = 0;
            }
        }
    }

    /// Finalize released pointer ops after `handle_seat_ops` has applied any
    /// final `OpDelta` from the release cycle.
    pub(crate) fn finish_released_seat_ops(&mut self) {
        // First collect move-drop data before clearing ops (tiled windows only)
        let move_drops: Vec<(u64, i32, i32)> = self
            .seats
            .values()
            .filter(|s| s.op_release)
            .filter_map(|s| match &s.op {
                SeatOp::Move { window_id, .. } => {
                    // Only do frame-drop for tiled windows
                    let is_floating = self
                        .windows
                        .iter()
                        .find(|w| w.id == *window_id)
                        .is_some_and(|w| w.floating);
                    if is_floating {
                        None
                    } else {
                        Some((*window_id, s.pointer_x, s.pointer_y))
                    }
                }
                _ => None,
            })
            .collect();

        // Process move drops (tiled only)
        let gap = self.config.general.gap as i32;
        for (window_id, drop_x, drop_y) in move_drops {
            self.handle_move_drop(window_id, drop_x, drop_y, gap);
        }

        // Now clear the ops and end interactive resize on every affected window
        let mut ended_resize_ids: Vec<u64> = Vec::new();
        for seat in self.seats.values_mut() {
            if seat.op_release {
                ended_resize_ids.append(&mut seat.resizing_windows);
                if let SeatOp::Resize { window_id, .. } = &seat.op
                    && !ended_resize_ids.contains(window_id)
                {
                    ended_resize_ids.push(*window_id);
                }
                seat.proxy.op_end();
                seat.op = SeatOp::None;
                seat.op_release = false;
            }
        }
        self.end_resize_for_windows(&ended_resize_ids);
    }

    /// Apply focus-follows-mouse logic. Extracted for testability.
    pub fn apply_focus_follows_mouse(&mut self, inputs: &[crate::focus::FocusInput]) {
        let gap = self.config.general.gap as i32;
        let margin = 0; // no margin — focus changes at the exact frame boundary

        for input in inputs {
            if let Some(result) = crate::focus::compute_focus(input, &self.workspaces, gap, margin)
            {
                self.workspaces.workspaces[result.workspace.0].focused_frame = result.frame;
                self.workspaces.focused_workspace = result.workspace;
            }
        }
    }

    fn update_binding_modes(&mut self) {
        let desired = (self.mode, self.session_locked);
        if self.last_applied_binding_mode == Some(desired) {
            return;
        }
        for seat in self.seats.values() {
            for entry in seat.xkb_bindings.values() {
                if self.session_locked {
                    entry.proxy.disable();
                } else {
                    match (self.mode, entry.mode) {
                        (InputMode::Normal, InputMode::Normal) => entry.proxy.enable(),
                        (InputMode::Normal, InputMode::Resize) => entry.proxy.disable(),
                        (InputMode::Resize, InputMode::Resize) => entry.proxy.enable(),
                        (InputMode::Resize, InputMode::Normal) => entry.proxy.disable(),
                    }
                }
            }
        }
        self.last_applied_binding_mode = Some(desired);
    }
}

// ── Type constructors ────────────────────────────────────────────────────

impl Seat {
    pub fn new(proxy: RiverSeatV1) -> Self {
        Self {
            proxy,
            new: true,
            removed: false,
            focused_window: None,
            hovered: None,
            interacted: None,
            xkb_bindings: HashMap::new(),
            xkb_seat: None,
            last_modifier_watch: 0,
            pointer_bindings: HashMap::new(),
            pending_action: Action::None,
            op: SeatOp::None,
            op_dx: 0,
            op_dy: 0,
            op_prev_dx: 0,
            op_prev_dy: 0,
            op_release: false,
            op_start_pointer_x: 0,
            op_start_pointer_y: 0,
            pointer_x: 0,
            pointer_y: 0,
            resizing_windows: Vec::new(),
        }
    }
}

impl ManagedWindow {
    pub fn new(proxy: RiverWindowV1, qh: &QueueHandle<AppData>) -> Self {
        let id = proxy.id().protocol_id() as u64;
        let node = proxy.get_node(qh, ());
        Self {
            proxy,
            node,
            id,
            app_id: String::new(),
            title: String::new(),
            identifier: None,
            width: 0,
            height: 0,
            last_proposed_width: 0,
            last_proposed_height: 0,
            last_bounds_width: 0,
            last_bounds_height: 0,
            needs_post_map_repropose: false,
            new: true,
            closed: false,
            frame_id: None,
            floating: false,
            fullscreen: false,
            capture_sessions: 0,
            prefers_ssd: false,
            floating_kind: FloatingKind::Dialog,
            float_x: 100,
            float_y: 100,
            pre_fullscreen_float: None,
            float_positioned: false,
            pointer_move_requested: None,
            pointer_resize_requested: None,
            pointer_resize_requested_edges: Edges::None,
        }
    }

    fn floating_dimensions(&self) -> (i32, i32) {
        let win_w = if self.width > 0 { self.width } else { 640 };
        let win_h = if self.height > 0 { self.height } else { 480 };
        (win_w, win_h)
    }

    pub fn position_floating(&mut self, area: Rect) {
        let (win_w, win_h) = self.floating_dimensions();
        match self.floating_kind {
            FloatingKind::Notification => {
                self.float_x = area.x + area.width - win_w - 20;
                self.float_y = area.y + 20;
            }
            FloatingKind::Dialog => {
                self.float_x = area.x + (area.width - win_w) / 2;
                self.float_y = area.y + (area.height - win_h) / 2;
            }
        }
    }
}

/// Decide whether a newly placed bound window should trigger a workspace
/// switch to reveal its target frame.
///
/// Returns `true` only when *all* of:
/// - placement came from an app binding (`from_binding`), not a state
///   restore or the default focused-frame path,
/// - there is no saved-state restore taking precedence,
/// - the target workspace is currently hidden (no active output).
///
/// Exposing this as a pure predicate keeps the policy unit-testable without
/// standing up a live WindowManager + Wayland proxies.
pub(crate) fn should_reveal_bound_workspace(
    restored: bool,
    from_binding: bool,
    target_visible: bool,
) -> bool {
    from_binding && !restored && !target_visible
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decorations::TAB_BAR_HEIGHT;
    use crate::layout::{Direction, Orientation, SplitNode};
    use crate::workspace::{Output, OutputId, WorkspaceManager};

    fn make_test_wm(root: SplitNode) -> WindowManager {
        let mut wm = WindowManager::new(Config::default());
        wm.config.general.gap = 4;
        wm.config.general.border_width = 2;
        wm.workspaces = WorkspaceManager::new(&wm.config.workspaces, 0.5);
        wm.workspaces.outputs.clear();
        let mut out = Output::new(OutputId(1));
        out.width = 1920;
        out.height = 1080;
        out.scale = 2;
        wm.workspaces.outputs.push(out);
        let ws = &mut wm.workspaces.workspaces[0];
        ws.active_output = Some(OutputId(1));
        ws.focused_frame = root.first_frame_id();
        ws.root = root;
        wm.workspaces.focused_workspace = ws.id;
        wm.app_bindings.bindings.clear();
        wm
    }

    fn insert_inert_seat(wm: &mut WindowManager, op: SeatOp, op_release: bool) {
        let (socket, _peer) = std::os::unix::net::UnixStream::pair().unwrap();
        let conn = wayland_client::Connection::from_socket(socket).unwrap();
        let backend = conn.backend().downgrade();
        let proxy = RiverSeatV1::inert(backend);
        let id = proxy.id();
        let mut seat = Seat::new(proxy);
        seat.op = op;
        seat.op_release = op_release;
        wm.seats.insert(id, seat);
    }

    #[test]
    fn reveal_bound_only_when_hidden_and_not_restored() {
        // Bound app landing on a hidden workspace -> reveal it.
        assert!(should_reveal_bound_workspace(false, true, false));
        // Already visible: nothing to do.
        assert!(!should_reveal_bound_workspace(false, true, true));
        // Restore path: never reveal, even if hidden (preserves startup view).
        assert!(!should_reveal_bound_workspace(true, true, false));
        // Default placement (not from a binding): never reveal.
        assert!(!should_reveal_bound_workspace(false, false, false));
        assert!(!should_reveal_bound_workspace(false, false, true));
    }

    #[test]
    fn resize_size_targets_empty_when_not_resizing() {
        let wm = make_test_wm(SplitNode::hsplit(0.5));
        assert!(wm.collect_resize_size_targets().is_empty());
    }

    #[test]
    fn resize_size_targets_pointer_split_shows_both_affected_frames_only() {
        // [ left | (top_right / bottom_right) ]
        let mut tree = SplitNode::hsplit(0.5);
        let ids = tree.all_frame_ids();
        let left = ids[0];
        let top_right = ids[1];
        let bottom_right = tree
            .split_frame(top_right, Orientation::Vertical, 0.5)
            .unwrap();

        // Put a window in top_right so we also verify occupied vs empty anchor rects.
        tree.find_frame_mut(top_right)
            .unwrap()
            .add_window(WindowRef {
                window_id: 42,
                app_id: "foot".into(),
                title: "term".into(),
            });

        let mut wm = make_test_wm(tree);
        // Dragging only the vertical split on the right half (path = [false])
        insert_inert_seat(
            &mut wm,
            SeatOp::Resize {
                workspace_id: WorkspaceId(0),
                window_id: 42,
                start_x: 0,
                start_y: 0,
                start_width: 0,
                start_height: 0,
                edges: Edges::Right | Edges::Bottom,
                resize_h: false,
                resize_v: true,
                h_boundary_path: None,
                v_boundary_path: Some(vec![false]),
            },
            false,
        );

        let targets = wm.collect_resize_size_targets();
        let target_ids: Vec<FrameId> = targets.iter().map(|t| t.frame_id).collect();
        assert_eq!(target_ids, vec![top_right, bottom_right]);
        assert!(!target_ids.contains(&left));

        // 1920 wide with gap=4, ratio=0.5 => left=958, right=958.
        // Right split vertically (1080 tall, gap=4, ratio=0.5) => top=538, bottom=538.
        // Client size = frame - 2*border(4) horizontally, frame - 2*border(4) - TAB_BAR_HEIGHT(24) vertically.
        assert_eq!((targets[0].width, targets[0].height), (958 - 4, 538 - 4 - TAB_BAR_HEIGHT));
        assert_eq!((targets[1].width, targets[1].height), (958 - 4, 538 - 4 - TAB_BAR_HEIGHT));
        // Occupied top_right anchors below its tab bar; empty bottom_right anchors to full frame rect.
        assert_eq!(targets[0].anchor.y, 2 + TAB_BAR_HEIGHT);
        assert_eq!(targets[1].anchor.y, 538 + 4);
        assert_eq!(targets[0].fractional_scale, 2.0);

        // Once pointer is released, overlays must disappear immediately.
        for seat in wm.seats.values_mut() {
            seat.op_release = true;
        }
        assert!(wm.collect_resize_size_targets().is_empty());
    }

    #[test]
    fn resize_size_targets_floating_split_shows_only_dragged_half() {
        let area = Rect::new(0, 0, 1920, 1080);
        let mut tree = SplitNode::hsplit(0.5);
        let ids = tree.all_frame_ids();
        let left = ids[0];
        let right = ids[1];
        assert!(tree.toggle_floating(left, area, 4));

        let mut wm = make_test_wm(tree);
        insert_inert_seat(
            &mut wm,
            SeatOp::ResizeFloat {
                workspace_id: WorkspaceId(0),
                frame_id: left,
                split_path: vec![],
                first_half: true,
                grab_left: false,
                grab_right: true,
                grab_top: false,
                grab_bottom: true,
                start_rect: FloatRect::full(),
                start_area: area,
            },
            false,
        );

        let targets = wm.collect_resize_size_targets();
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].frame_id, left);
        assert_ne!(targets[0].frame_id, right);
    }

    #[test]
    fn resize_size_targets_pointer_uses_dragged_workspace_not_focused_workspace() {
        let mut wm = make_test_wm(SplitNode::hsplit(0.5));
        let mut out2 = Output::new(OutputId(2));
        out2.x = 1920;
        out2.width = 2560;
        out2.height = 1440;
        out2.scale = 1;
        wm.workspaces.outputs.push(out2);

        let ws2_tree = SplitNode::hsplit(0.5);
        let ws2_ids = ws2_tree.all_frame_ids();
        let ws2 = &mut wm.workspaces.workspaces[1];
        ws2.active_output = Some(OutputId(2));
        ws2.focused_frame = ws2_ids[0];
        ws2.root = ws2_tree;

        // Focused workspace stays WorkspaceId(0), but pointer resize is on WorkspaceId(1).
        wm.workspaces.focused_workspace = WorkspaceId(0);
        insert_inert_seat(
            &mut wm,
            SeatOp::ResizeEmpty {
                workspace_id: WorkspaceId(1),
                frame_id: ws2_ids[0],
                resize_h: true,
                resize_v: false,
                h_boundary_path: Some(vec![]),
                v_boundary_path: None,
            },
            false,
        );

        let targets = wm.collect_resize_size_targets();
        let target_ids: Vec<FrameId> = targets.iter().map(|t| t.frame_id).collect();
        assert_eq!(target_ids, ws2_ids);
        assert_eq!(targets[0].bounds, Rect::new(1920, 0, 2560, 1440));
    }

    #[test]
    fn resize_size_targets_keyboard_resize_mode_and_fixed_dimensions() {
        let mut tree = SplitNode::hsplit(0.5);
        let ids = tree.all_frame_ids();
        let left = ids[0];
        let right = ids[1];
        tree.find_frame_mut(left).unwrap().add_window(WindowRef {
            window_id: 7,
            app_id: "steam_app_123".into(),
            title: "Game".into(),
        });

        let mut wm = make_test_wm(tree);
        let ws_name = wm.workspaces.workspaces[0].name.clone();
        wm.app_bindings.bindings.insert(
            "steam_app_123".into(),
            vec![crate::app_bindings::BoundLocation {
                workspace: ws_name,
                frame_index: 0,
                fixed_dimensions: Some((1280, 720)),
            }],
        );

        // Entering resize mode shows focused frame immediately (with fixed dimensions respected).
        wm.mode = InputMode::Resize;
        let targets = wm.collect_resize_size_targets();
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].frame_id, left);
        assert_eq!((targets[0].width, targets[0].height), (1280, 720));
        assert_eq!(
            targets[0].accent_color,
            crate::config::hex_to_argb(crate::rendering::RESIZE_MODE_BORDER_HEX)
        );

        // After stepping the split in resize mode, both affected frames are shown.
        let affected = wm.workspaces.workspaces[0]
            .root
            .resize_frame_affected(left, Direction::Right, 0.05);
        wm.resize_mode_frames = affected;
        let targets = wm.collect_resize_size_targets();
        let target_ids: Vec<FrameId> = targets.iter().map(|t| t.frame_id).collect();
        assert_eq!(target_ids, vec![left, right]);
        // Right frame shrunk from 0.50 to 0.45 of (1920 - 4) = 1916 => left=1053, right=863.
        assert_eq!((targets[1].width, targets[1].height), (863 - 4, 1080 - 4 - TAB_BAR_HEIGHT));
    }

    #[test]
    fn active_windows_for_resize_op_collects_both_sides_of_split() {
        let mut tree = SplitNode::hsplit(0.5);
        let ids = tree.all_frame_ids();
        tree.find_frame_mut(ids[0]).unwrap().add_window(WindowRef {
            window_id: 10,
            app_id: "contour".into(),
            title: "term".into(),
        });
        tree.find_frame_mut(ids[1]).unwrap().add_window(WindowRef {
            window_id: 20,
            app_id: "vivaldi-stable".into(),
            title: "browser".into(),
        });

        let wm = make_test_wm(tree);
        let op = SeatOp::Resize {
            workspace_id: WorkspaceId(0),
            window_id: 20,
            start_x: 0,
            start_y: 0,
            start_width: 0,
            start_height: 0,
            edges: Edges::Right | Edges::Bottom,
            resize_h: true,
            resize_v: false,
            h_boundary_path: Some(vec![]),
            v_boundary_path: None,
        };
        assert_eq!(wm.active_windows_for_resize_op(&op), vec![10, 20]);
    }

    #[test]
    fn pointer_resize_applies_final_delta_on_release_and_resets_proposed_dims() {
        let (socket, _peer) = std::os::unix::net::UnixStream::pair().unwrap();
        let conn = wayland_client::Connection::from_socket(socket).unwrap();
        let backend = conn.backend().downgrade();

        let mut tree = SplitNode::hsplit(0.5);
        let ids = tree.all_frame_ids();
        tree.find_frame_mut(ids[0]).unwrap().add_window(WindowRef {
            window_id: 10,
            app_id: "contour".into(),
            title: "term".into(),
        });
        tree.find_frame_mut(ids[1]).unwrap().add_window(WindowRef {
            window_id: 20,
            app_id: "vivaldi-stable".into(),
            title: "browser".into(),
        });

        let mut wm = make_test_wm(tree);
        for (wid, fid) in [(10, ids[0]), (20, ids[1])] {
            wm.windows.push(ManagedWindow {
                proxy: RiverWindowV1::inert(backend.clone()),
                node: RiverNodeV1::inert(backend.clone()),
                id: wid,
                app_id: "test".into(),
                title: "test".into(),
                identifier: None,
                width: 954,
                height: 1052,
                last_proposed_width: 954,
                last_proposed_height: 1052,
                last_bounds_width: 954,
                last_bounds_height: 1052,
                needs_post_map_repropose: false,
                new: false,
                closed: false,
                frame_id: Some(fid),
                floating: false,
                fullscreen: false,
                capture_sessions: 0,
                prefers_ssd: true,
                floating_kind: FloatingKind::Dialog,
                float_x: 0,
                float_y: 0,
                pre_fullscreen_float: None,
                float_positioned: false,
                pointer_move_requested: None,
                pointer_resize_requested: None,
                pointer_resize_requested_edges: Edges::None,
            });
        }

        let op = SeatOp::Resize {
            workspace_id: WorkspaceId(0),
            window_id: 20,
            start_x: 0,
            start_y: 0,
            start_width: 0,
            start_height: 0,
            edges: Edges::Right | Edges::Bottom,
            resize_h: true,
            resize_v: false,
            h_boundary_path: Some(vec![]),
            v_boundary_path: None,
        };
        insert_inert_seat(&mut wm, op, true);
        for seat in wm.seats.values_mut() {
            seat.op_start_pointer_x = 960;
            seat.op_start_pointer_y = 540;
            seat.op_dx = 200; // final delta arriving in the same cycle as OpRelease
            seat.op_dy = 0;
            seat.resizing_windows = vec![10, 20];
        }

        wm.handle_seat_ops();
        wm.finish_released_seat_ops();

        // Final delta moved the split right from ~960 to ~1160.
        let layouts = wm.workspaces.workspaces[0]
            .root
            .calculate_layout(Rect::new(0, 0, 1920, 1080), 4);
        assert!(
            layouts[0].1.width > 1100,
            "expected final OpDelta to apply on release, got left width {}",
            layouts[0].1.width
        );
        // Both resized windows had last_proposed_* reset so apply_window_management
        // re-proposes the authoritative final dimensions alongside resizing=false.
        for win in &wm.windows {
            assert_eq!((win.last_proposed_width, win.last_proposed_height), (0, 0));
        }
        for seat in wm.seats.values() {
            assert!(matches!(seat.op, SeatOp::None));
            assert!(!seat.op_release);
            assert!(seat.resizing_windows.is_empty());
        }
    }

    #[test]
    fn closing_sibling_window_mid_resize_removes_it_from_resizing_windows() {
        let (socket, _peer) = std::os::unix::net::UnixStream::pair().unwrap();
        let conn = wayland_client::Connection::from_socket(socket).unwrap();
        let backend = conn.backend().downgrade();

        let mut tree = SplitNode::hsplit(0.5);
        let ids = tree.all_frame_ids();
        tree.find_frame_mut(ids[0]).unwrap().add_window(WindowRef {
            window_id: 10,
            app_id: "contour".into(),
            title: "term".into(),
        });
        tree.find_frame_mut(ids[1]).unwrap().add_window(WindowRef {
            window_id: 20,
            app_id: "vivaldi-stable".into(),
            title: "browser".into(),
        });

        let mut wm = make_test_wm(tree);
        for (wid, fid, closed) in [(10, ids[0], true), (20, ids[1], false)] {
            wm.windows.push(ManagedWindow {
                proxy: RiverWindowV1::inert(backend.clone()),
                node: RiverNodeV1::inert(backend.clone()),
                id: wid,
                app_id: "test".into(),
                title: "test".into(),
                identifier: None,
                width: 954,
                height: 1052,
                last_proposed_width: 954,
                last_proposed_height: 1052,
                last_bounds_width: 954,
                last_bounds_height: 1052,
                needs_post_map_repropose: false,
                new: false,
                closed,
                frame_id: Some(fid),
                floating: false,
                fullscreen: false,
                capture_sessions: 0,
                prefers_ssd: true,
                floating_kind: FloatingKind::Dialog,
                float_x: 0,
                float_y: 0,
                pre_fullscreen_float: None,
                float_positioned: false,
                pointer_move_requested: None,
                pointer_resize_requested: None,
                pointer_resize_requested_edges: Edges::None,
            });
        }

        // Resize op is anchored on window 20; sibling window 10 closes mid-drag.
        insert_inert_seat(
            &mut wm,
            SeatOp::Resize {
                workspace_id: WorkspaceId(0),
                window_id: 20,
                start_x: 0,
                start_y: 0,
                start_width: 0,
                start_height: 0,
                edges: Edges::Right | Edges::Bottom,
                resize_h: true,
                resize_v: false,
                h_boundary_path: Some(vec![]),
                v_boundary_path: None,
            },
            false,
        );
        for seat in wm.seats.values_mut() {
            seat.resizing_windows = vec![10, 20];
        }

        wm.remove_closed_windows();
        let seat = wm.seats.values().next().unwrap();
        // Resize op stays active for surviving window 20, while closed sibling 10 is removed.
        assert!(matches!(seat.op, SeatOp::Resize { window_id: 20, .. }));
        assert_eq!(seat.resizing_windows, vec![20]);
        assert_eq!(wm.windows.len(), 1);
        assert_eq!(wm.windows[0].id, 20);
    }

    #[test]
    fn end_resize_for_windows_skips_closed_and_resets_open_windows() {
        let (socket, _peer) = std::os::unix::net::UnixStream::pair().unwrap();
        let conn = wayland_client::Connection::from_socket(socket).unwrap();
        let backend = conn.backend().downgrade();

        let tree = SplitNode::single_frame();
        let fid = tree.first_frame_id();
        let mut wm = make_test_wm(tree);
        for (wid, closed) in [(10, false), (20, true)] {
            wm.windows.push(ManagedWindow {
                proxy: RiverWindowV1::inert(backend.clone()),
                node: RiverNodeV1::inert(backend.clone()),
                id: wid,
                app_id: "test".into(),
                title: "test".into(),
                identifier: None,
                width: 800,
                height: 600,
                last_proposed_width: 800,
                last_proposed_height: 600,
                last_bounds_width: 800,
                last_bounds_height: 600,
                needs_post_map_repropose: false,
                new: false,
                closed,
                frame_id: Some(fid),
                floating: false,
                fullscreen: false,
                capture_sessions: 0,
                prefers_ssd: true,
                floating_kind: FloatingKind::Dialog,
                float_x: 0,
                float_y: 0,
                pre_fullscreen_float: None,
                float_positioned: false,
                pointer_move_requested: None,
                pointer_resize_requested: None,
                pointer_resize_requested_edges: Edges::None,
            });
        }

        wm.end_resize_for_windows(&[10, 20]);
        // Open window 10 has last_proposed_* reset so it re-proposes; closed window 20 is untouched.
        assert_eq!((wm.windows[0].last_proposed_width, wm.windows[0].last_proposed_height), (0, 0));
        assert_eq!((wm.windows[1].last_proposed_width, wm.windows[1].last_proposed_height), (800, 600));
    }
}
