//! Wayland protocol dispatch implementations.
//!
//! Each River protocol interface needs a `Dispatch` impl that handles
//! events from the compositor. This follows the same pattern as tinyrwm.

use wayland_backend::client::ObjectId;
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle,
    protocol::{
        wl_buffer::WlBuffer, wl_compositor::WlCompositor, wl_output::WlOutput, wl_registry,
        wl_seat::WlSeat, wl_shm::WlShm, wl_shm_pool::WlShmPool, wl_surface::WlSurface,
    },
};

use crate::protocol::{
    river_decoration_v1::RiverDecorationV1, river_node_v1::RiverNodeV1,
    river_output_v1::RiverOutputV1, river_pointer_binding_v1::RiverPointerBindingV1,
    river_seat_v1::RiverSeatV1, river_shell_surface_v1::RiverShellSurfaceV1,
    river_window_manager_v1::RiverWindowManagerV1, river_window_v1::RiverWindowV1,
    river_xkb_binding_v1::RiverXkbBindingV1, river_xkb_bindings_v1::RiverXkbBindingsV1,
    zwlr_output_configuration_v1::ZwlrOutputConfigurationV1,
    zwlr_output_configuration_head_v1::ZwlrOutputConfigurationHeadV1,
    zwlr_output_head_v1::ZwlrOutputHeadV1, zwlr_output_manager_v1::ZwlrOutputManagerV1,
    zwlr_output_mode_v1::ZwlrOutputModeV1,
};

use crate::wm::{AppData, ManagedWindow, Seat, SeatOp};
use crate::workspace::{Output, OutputId};

impl AppData {
    /// Snapshot live monitor state and persist it as the saved profile for
    /// the current monitor set. Triggered by `notion-ctl save-monitors`.
    pub fn flush_save_monitors_request(&mut self) {
        let Some((set_key, snap)) =
            crate::monitors::snapshot(&self.monitors.heads, &self.monitors.modes)
        else {
            log::warn!("save-monitors: live monitor state is not yet stable; ignored");
            return;
        };
        if self.monitors.profiles.insert(set_key.clone(), snap) {
            self.monitors.profiles.save();
            log::info!("save-monitors: saved current live state for set '{set_key}'");
        } else {
            log::info!(
                "save-monitors: current live state already matches saved for set '{set_key}'"
            );
        }
        // Whatever we just saved is, by definition, what the user wants;
        // clear any failure state so future divergence will trigger reapply
        // again, and drop any pending apply that would fight the user. Also
        // lift any flap quarantine: an explicit save is a deliberate override.
        self.monitors.clear_failure(&set_key);
        self.monitors.clear_flap(&set_key);
        self.monitors.clear_pending_apply();
    }

    /// Forget the saved profile for the current monitor set. After this the
    /// next Done event with no profile will follow the "stay out of the way"
    /// path: do not apply, do not save. The user can then configure the
    /// layout via wdisplays and run `notion-ctl save-monitors`.
    pub fn flush_forget_monitors_request(&mut self) {
        let set_key = crate::monitors::snapshot(&self.monitors.heads, &self.monitors.modes)
            .map(|(k, _)| k)
            .or_else(|| self.monitors.last_set_key.clone());
        let Some(set_key) = set_key else {
            log::warn!("forget-monitors: no current monitor set known yet; ignored");
            return;
        };
        if self.monitors.profiles.map.remove(&set_key).is_some() {
            self.monitors.profiles.save();
            self.monitors.clear_failure(&set_key);
            self.monitors.clear_flap(&set_key);
            self.monitors.clear_pending_apply();
            log::info!("forget-monitors: removed saved profile for set '{set_key}'");
        } else {
            log::info!("forget-monitors: no saved profile for set '{set_key}'");
        }
    }

    /// Apply a saved profile (`edid -> SavedHead`) to the live heads via
    /// wlr-output-management.
    fn apply_monitor_profile(
        &mut self,
        target: &std::collections::HashMap<String, crate::monitors::SavedHead>,
        qh: &QueueHandle<Self>,
    ) -> Result<(), &'static str> {
        let manager = self.monitors.manager.as_ref().ok_or("no output manager")?;
        let serial = self.monitors.serial.ok_or("no output serial")?;
        if self.monitors.apply_in_flight {
            return Err("output config already in flight");
        }
        // Don't hand the compositor an underspecified config: every head that
        // is enabled (or will be enabled by `target`) must have advertised its
        // modes so `set_mode` can be called.
        if !crate::monitors::heads_have_apply_modes_for_target(&self.monitors.heads, target) {
            return Err("monitor modes not yet available");
        }

        // Resolve every head's config *before* touching the wire. Enabling a
        // head without a valid mode makes wlroots try to prepare a swapchain
        // with no dimensions, which aborts the compositor (it takes the whole
        // session down). A saved profile carried over from a different monitor
        // (e.g. an LG panel whose EDID serial changed behind an MST dock) will
        // name a mode that does not exist on the live head — detect that here
        // and refuse to apply rather than send a config we know will crash
        // River.
        enum Plan<'a> {
            Disable(&'a crate::protocol::zwlr_output_head_v1::ZwlrOutputHeadV1),
            Enable {
                head: &'a crate::protocol::zwlr_output_head_v1::ZwlrOutputHeadV1,
                mode: Option<crate::protocol::zwlr_output_mode_v1::ZwlrOutputModeV1>,
                pos: (i32, i32),
                scale: f64,
                transform: i32,
            },
        }

        let mut plans: Vec<Plan> = Vec::new();
        for (id, head_live) in &self.monitors.heads {
            let Some(head_proxy) = self.output_head_proxies.get(id) else {
                continue;
            };
            let key = crate::monitors::monitor_key(
                head_live.name.as_deref(),
                head_live.description.as_deref(),
            );
            let target_head = key.as_deref().and_then(|k| target.get(k));

            let Some(target_head) = target_head else {
                plans.push(Plan::Disable(head_proxy));
                continue;
            };
            if !target_head.enabled {
                plans.push(Plan::Disable(head_proxy));
                continue;
            }

            // Pick the wl_output mode for this head: prefer exact match
            // (w+h+refresh, refresh from the live head's current mode), then
            // fall back to the preferred or highest-refresh mode matching w+h.
            let target_refresh = head_live
                .current_mode_id
                .and_then(|m| self.monitors.modes.get(&m))
                .map(|m| m.refresh_mhz)
                .unwrap_or(0);
            let mode_proxy = head_live
                .mode_ids
                .iter()
                .find_map(|mid| {
                    let mode = self.monitors.modes.get(mid)?;
                    if mode.w == target_head.mode_w
                        && mode.h == target_head.mode_h
                        && target_refresh > 0
                        && mode.refresh_mhz == target_refresh
                    {
                        self.output_mode_proxies.get(mid)
                    } else {
                        None
                    }
                })
                .or_else(|| {
                    head_live
                        .mode_ids
                        .iter()
                        .filter_map(|mid| {
                            let mode = self.monitors.modes.get(mid)?;
                            if mode.w == target_head.mode_w && mode.h == target_head.mode_h {
                                let proxy = self.output_mode_proxies.get(mid)?;
                                Some((mode.preferred, mode.refresh_mhz, proxy))
                            } else {
                                None
                            }
                        })
                        .max_by_key(|(preferred, refresh, _)| (*preferred, *refresh))
                        .map(|(_, _, proxy)| proxy)
                });

            // Never enable a head without an explicit mode proxy — wlroots
            // aborts if a head is enabled with no mode.
            if mode_proxy.is_none() {
                self.monitors.apply_in_flight = false;
                return Err("saved profile mode not available on live head");
            }

            plans.push(Plan::Enable {
                head: head_proxy,
                mode: mode_proxy.cloned(),
                pos: (target_head.position_x, target_head.position_y),
                scale: target_head.scale.max(0.1),
                transform: target_head.transform,
            });
        }

        self.monitors.apply_in_flight = true;
        let config = manager.create_configuration(serial, qh, ());
        for plan in &plans {
            match plan {
                Plan::Disable(head) => config.disable_head(head),
                Plan::Enable {
                    head,
                    mode,
                    pos,
                    scale,
                    transform,
                } => {
                    let head_config = config.enable_head(head, qh, ());
                    if let Some(mp) = mode {
                        head_config.set_mode(mp);
                    }
                    head_config.set_position(pos.0, pos.1);
                    head_config.set_scale(*scale);
                    if let Some(t) = output_transform(*transform) {
                        head_config.set_transform(t);
                    }
                }
            }
        }

        config.apply();
        Ok(())
    }

    /// Fire a debounced monitor-profile apply if one is pending, its settle
    /// deadline has passed, and the live topology still matches the pending
    /// set. Called from the main loop. Returns the deadline of any still-
    /// pending apply so the caller can size its poll timeout.
    pub fn maybe_fire_pending_apply(
        &mut self,
        qh: &QueueHandle<Self>,
    ) -> Option<std::time::Instant> {
        let now = std::time::Instant::now();
        let pending = self.monitors.pending_apply.as_ref()?;

        // Not yet time: report the deadline so the loop can wake up for it.
        if now < pending.deadline {
            return Some(pending.deadline);
        }

        // An apply is already in flight; wait for its ack/failure. Re-check
        // shortly.
        if self.monitors.apply_in_flight {
            return Some(now + std::time::Duration::from_millis(100));
        }

        // Hard quiet-gate: never fire while the topology is still moving. An
        // MST dock emits a burst of output add/remove during enumeration;
        // applying mid-burst fails *and* perturbs the half-built topology,
        // which kicks off another burst — a self-sustaining flash loop. Only
        // act once nothing has changed for SETTLE_DELAY. Independent of the
        // per-apply deadline so reschedules can't bypass it.
        if !self
            .monitors
            .topology_quiet_for(crate::monitors::SETTLE_DELAY, now)
        {
            return Some(
                self.monitors
                    .last_topology_change
                    .map(|t| t + crate::monitors::SETTLE_DELAY)
                    .unwrap_or(now + crate::monitors::SETTLE_DELAY),
            );
        }

        // Confirm the live topology still matches the pending set; if the
        // topology shifted out from under us, drop the stale apply.
        let live = crate::monitors::snapshot(&self.monitors.heads, &self.monitors.modes);
        let pending = self.monitors.pending_apply.clone()?;
        match live {
            Some((live_key, _)) if live_key == pending.set_key => {}
            _ => {
                self.monitors.clear_pending_apply();
                return None;
            }
        }

        self.monitors.clear_pending_apply();
        self.monitors.pending_self_apply = Some((pending.set_key.clone(), now));
        match self.apply_monitor_profile(&pending.target, qh) {
            Ok(()) => {
                log::info!("Applying saved profile for set '{}'", pending.set_key);
                None
            }
            Err(err) => {
                self.monitors.apply_in_flight = false;
                self.monitors.pending_self_apply = None;
                // Modes simply not ready yet is transient: reschedule without
                // counting it as a real failure.
                if err == "monitor modes not yet available" {
                    self.monitors
                        .schedule_apply(pending.set_key.clone(), pending.target, now);
                    log::debug!(
                        "Deferring apply for set '{}': {err}",
                        pending.set_key
                    );
                    return self.monitors.pending_apply.as_ref().map(|p| p.deadline);
                }
                let more = self.monitors.note_apply_failure(&pending.set_key, now);
                log::warn!(
                    "Failed to apply saved profile for set '{}': {err}{}",
                    pending.set_key,
                    if more { " (will retry)" } else { " (giving up for this session)" }
                );
                if more {
                    self.monitors
                        .schedule_apply(pending.set_key.clone(), pending.target, now);
                    return self.monitors.pending_apply.as_ref().map(|p| p.deadline);
                }
                None
            }
        }
    }
}

fn output_transform(value: i32) -> Option<wayland_client::protocol::wl_output::Transform> {
    use wayland_client::protocol::wl_output::Transform;
    match value {
        0 => Some(Transform::Normal),
        1 => Some(Transform::_90),
        2 => Some(Transform::_180),
        3 => Some(Transform::_270),
        4 => Some(Transform::Flipped),
        5 => Some(Transform::Flipped90),
        6 => Some(Transform::Flipped180),
        7 => Some(Transform::Flipped270),
        _ => None,
    }
}

// ── Registry ─────────────────────────────────────────────────────────────

impl Dispatch<wl_registry::WlRegistry, ()> for AppData {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _data: &(),
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            const WM_MIN_VERSION: u32 = 4;
            const WM_VERSION: u32 = 5;
            const XKB_MIN_VERSION: u32 = 2;
            const XKB_VERSION: u32 = 3;
            match interface.as_str() {
                "river_window_manager_v1" => {
                    if version < WM_MIN_VERSION {
                        log::error!(
                            "river_window_manager_v1 v{version}, need >= v{WM_MIN_VERSION}"
                        );
                        std::process::exit(1);
                    }
                    let wm = registry.bind::<RiverWindowManagerV1, _, _>(
                        name,
                        version.min(WM_VERSION),
                        qh,
                        (),
                    );
                    state.river_wm = Some(wm);
                }
                "river_xkb_bindings_v1" => {
                    if version < XKB_MIN_VERSION {
                        log::error!("river_xkb_bindings_v1 v{version}, need >= v{XKB_MIN_VERSION}");
                        std::process::exit(1);
                    }
                    let xkb = registry.bind::<RiverXkbBindingsV1, _, _>(
                        name,
                        version.min(XKB_VERSION),
                        qh,
                        (),
                    );
                    state.river_xkb = Some(xkb);
                }
                "river_layer_shell_v1" => {
                    use crate::protocol::river_layer_shell_v1::RiverLayerShellV1;
                    let ls = registry.bind::<RiverLayerShellV1, _, _>(name, version.min(1), qh, ());
                    log::info!("Bound river_layer_shell_v1");
                    state.river_layer_shell = Some(ls);
                }
                "wl_output" => {
                    let _output = registry.bind::<WlOutput, _, _>(name, version.min(4), qh, name);
                }
                "wl_seat" => {
                    let _seat = registry.bind::<WlSeat, _, _>(name, version.min(8), qh, ());
                }
                "wl_compositor" => {
                    let comp = registry.bind::<WlCompositor, _, _>(name, version.min(6), qh, ());
                    state.wl_compositor = Some(comp);
                }
                "wl_shm" => {
                    let shm = registry.bind::<WlShm, _, _>(name, version.min(1), qh, ());
                    state.wl_shm = Some(shm);
                }
                "wp_viewporter" => {
                    use crate::protocol::wp_viewporter::WpViewporter;
                    let vp = registry.bind::<WpViewporter, _, _>(name, version.min(1), qh, ());
                    log::info!("Bound wp_viewporter");
                    state.wp_viewporter = Some(vp);
                }
                "zwlr_output_manager_v1" => {
                    // Vendored protocol XML is v1; binding at a higher version
                    // would decode unknown v2+ events as malformed messages.
                    let om = registry.bind::<ZwlrOutputManagerV1, _, _>(name, 1, qh, ());
                    log::info!("Bound zwlr_output_manager_v1 (v1)");
                    state.monitors.manager = Some(om);
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<WlSeat, ()> for AppData {
    fn event(
        state: &mut Self,
        proxy: &WlSeat,
        event: <WlSeat as Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        use wayland_client::protocol::wl_seat::{Capability, Event};

        match event {
            Event::Capabilities { capabilities } => {
                let has_pointer = capabilities
                    .into_result()
                    .is_ok_and(|value| value.contains(Capability::Pointer));
                if has_pointer && state.wl_pointer.is_none() {
                    state.wl_pointer = Some(proxy.get_pointer(qh, ()));
                    log::info!("wl_seat pointer capability added");
                } else if !has_pointer && let Some(pointer) = state.wl_pointer.take() {
                    pointer.release();
                    state.wl_pointer_surface = None;
                    log::info!("wl_seat pointer capability removed");
                }
            }
            Event::Name { name } => log::debug!("wl_seat name: {name}"),
            _ => {}
        }
    }
}

// ── Window Manager ───────────────────────────────────────────────────────

impl Dispatch<RiverWindowManagerV1, ()> for AppData {
    fn event(
        state: &mut Self,
        proxy: &RiverWindowManagerV1,
        event: <RiverWindowManagerV1 as Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        use crate::protocol::river_window_manager_v1::Event;
        match event {
            Event::Unavailable => {
                state.wm_unavailable = true;
            }
            Event::Finished => {
                log::info!("Compositor finished, saving state and exiting");
                crate::state::save_state(&state.wm.workspaces, &state.wm.windows);
                drop(state.wm.control.take());
                std::process::exit(0);
            }
            Event::ManageStart => {
                // Process pending tab click before manage
                if let Some((ws_idx, frame_id, tab_index)) = state.pending_tab_click.take() {
                    if let Some(ws) = state.wm.workspaces.workspaces.get_mut(ws_idx) {
                        if let Some(frame) = ws.root.find_frame_mut(frame_id)
                            && tab_index < frame.windows.len()
                        {
                            log::info!("Tab click: frame {:?} tab {}", frame_id, tab_index);
                            frame.set_active_tab(tab_index);
                        }
                        ws.focused_frame = frame_id;
                        state.wm.workspaces.focused_workspace = ws.id;
                    }
                    // Suppress WindowInteraction for this manage cycle
                    // so it doesn't override the tab switch
                    state.wm.suppress_interaction = true;
                }

                let river_xkb = state
                    .river_xkb
                    .as_ref()
                    .expect("river_xkb_bindings_v1 missing");
                state
                    .wm
                    .handle_manage_start(proxy, river_xkb, &state.river_outputs, qh);
                if state.wm.save_monitors_pending {
                    state.wm.save_monitors_pending = false;
                    state.flush_save_monitors_request();
                }
                if state.wm.forget_monitors_pending {
                    state.wm.forget_monitors_pending = false;
                    state.flush_forget_monitors_request();
                }
            }
            Event::RenderStart => {
                state.wm.handle_render_start(
                    proxy,
                    state.wl_shm.as_ref(),
                    state.wl_compositor.as_ref(),
                    state.wp_viewporter.as_ref(),
                    qh,
                );
            }
            Event::SessionLocked => {
                log::info!("Session locked — disabling WM keybindings");
                state.wm.session_locked = true;
                proxy.manage_dirty();
            }
            Event::SessionUnlocked => {
                log::info!("Session unlocked — restoring WM keybindings");
                state.wm.session_locked = false;
                proxy.manage_dirty();
            }
            Event::Window { id } => {
                let window = ManagedWindow::new(id, qh);
                log::info!("New window: id={}", window.id);
                state.wm.windows.push(window);
            }
            Event::Output { id } => {
                let oid = OutputId(id.id().protocol_id() as u64);
                log::info!("New output: {oid:?}");
                // Topology changed: reset the quiet timer and extend any pending
                // monitor-apply settle window so we don't fire mid-flap during
                // resume/hotplug.
                state
                    .monitors
                    .note_topology_change(std::time::Instant::now());
                state.river_outputs.insert(oid.0, id.clone());
                let output = Output::new(oid);
                state.wm.workspaces.add_output(output);
                // Register layer-shell output for exclusive zone tracking
                if let Some(ref ls) = state.river_layer_shell {
                    let _ls_output = ls.get_output(&id, qh, oid.0);
                    log::info!("Registered layer-shell output for {oid:?}");
                }
            }
            Event::Seat { id } => {
                log::info!("New seat: {:?}", id.id());
                // Register layer-shell seat for focus events
                if let Some(ref ls) = state.river_layer_shell {
                    let _ls_seat = ls.get_seat(&id, qh, ());
                    log::info!("Registered layer-shell seat");
                }
                state.wm.seats.insert(id.id(), Seat::new(id));
            }
        }
    }

    wayland_client::event_created_child!(AppData, RiverWindowManagerV1, [
        crate::protocol::river_window_manager_v1::EVT_WINDOW_OPCODE => (RiverWindowV1, ()),
        crate::protocol::river_window_manager_v1::EVT_OUTPUT_OPCODE => (RiverOutputV1, ()),
        crate::protocol::river_window_manager_v1::EVT_SEAT_OPCODE => (RiverSeatV1, ())
    ]);
}

// ── Window ───────────────────────────────────────────────────────────────

#[cfg(test)]
mod dialog_tests {
    use super::*;
    use crate::layout::WindowRef;
    use crate::protocol::river_window_v1::{Edges, Event};
    use crate::wm::FloatingKind;
    use crate::workspace::WorkspaceManager;

    #[test]
    fn late_dialog_metadata_keeps_workspace_and_focuses_dialog() {
        let (socket, _peer) = std::os::unix::net::UnixStream::pair().unwrap();
        let conn = Connection::from_socket(socket).unwrap();
        let queue = conn.new_event_queue::<AppData>();
        let qh = queue.handle();
        let backend = conn.backend().downgrade();
        let proxy = RiverWindowV1::inert(backend.clone());
        let events = [
            Event::Parent {
                parent: Some(proxy.clone()),
            },
            Event::DimensionsHint {
                min_width: 400,
                min_height: 300,
                max_width: 400,
                max_height: 300,
            },
            Event::AppId {
                app_id: Some("gcr-prompter".into()),
            },
        ];

        for event in events {
            let mut state = AppData::default();
            state.wm.workspaces = WorkspaceManager::new(&state.wm.config.workspaces, 0.5);
            let ws = &mut state.wm.workspaces.workspaces[0];
            ws.active_output = Some(OutputId(1));
            let frame_id = ws.focused_frame;
            let frame = ws.root.find_frame_mut(frame_id).unwrap();
            for id in [1, 2] {
                frame.add_window(WindowRef {
                    window_id: id,
                    app_id: "test".into(),
                    title: "test".into(),
                });
            }
            let mut output = Output::new(OutputId(1));
            output.width = 1920;
            output.height = 1080;
            state.wm.workspaces.outputs.push(output);
            state.wm.windows.push(ManagedWindow {
                proxy: proxy.clone(),
                node: RiverNodeV1::inert(backend.clone()),
                id: 2,
                app_id: "xdg-desktop-portal-gtk".into(),
                title: "Choose extension directory".into(),
                identifier: None,
                width: 800,
                height: 600,
                last_proposed_width: 800,
                last_proposed_height: 600,
                new: false,
                closed: false,
                frame_id: Some(frame_id),
                floating: false,
                fullscreen: false,
                capture_sessions: 0,
                prefers_ssd: false,
                floating_kind: FloatingKind::Dialog,
                float_x: 0,
                float_y: 0,
                pre_fullscreen_float: None,
                float_positioned: false,
                pointer_move_requested: None,
                pointer_resize_requested: None,
                pointer_resize_requested_edges: Edges::None,
            });
            // The window was rendered as a tiled tab before its dialog
            // metadata arrived. That decoration must not follow it floating.
            let surface = WlSurface::inert(backend.clone());
            state.wm.decorations.surface_to_window.insert(surface.id().protocol_id(), 2);
            state.wm.decorations.decorations.insert(
                2,
                crate::decorations::WindowDecoration {
                    surface,
                    decoration: RiverDecorationV1::inert(backend.clone()),
                    viewport: None,
                    buffer: None,
                    pool: None,
                    last_width: 1920,
                    last_hash: 0,
                    last_scale: 1,
                },
            );

            <AppData as Dispatch<RiverWindowV1, ()>>::event(
                &mut state,
                &proxy,
                event,
                &(),
                &conn,
                &qh,
            );

            let window = &state.wm.windows[0];
            assert!(window.floating);
            assert_eq!(window.frame_id, Some(frame_id));
            let frame = state.wm.workspaces.workspaces[0]
                .root
                .find_frame(frame_id)
                .unwrap();
            assert_eq!(frame.windows.len(), 1);
            assert_eq!(frame.active_window().unwrap().window_id, 1);

            state.wm.apply_window_management(&RiverWindowManagerV1::inert(backend.clone()));
            assert_eq!(state.wm.focused_floating, Some(2));
            let window = &state.wm.windows[0];
            assert_eq!((window.float_x, window.float_y), (560, 240));
            state.wm.apply_layout_positions(
                &RiverWindowManagerV1::inert(backend.clone()),
                None,
                None,
                None,
                &qh,
            );
            assert!(state.wm.decorations.decorations.is_empty());
            assert!(state.wm.decorations.surface_to_window.is_empty());
        }
    }
}

impl Dispatch<RiverWindowV1, ()> for AppData {
    fn event(
        state: &mut Self,
        proxy: &RiverWindowV1,
        event: <RiverWindowV1 as Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        use crate::protocol::river_window_v1::Event;
        let window = match state.wm.windows.iter_mut().find(|w| w.proxy == *proxy) {
            Some(w) => w,
            None => return,
        };
        match event {
            Event::Closed => {
                log::info!("Window closed: id={}", window.id);
                window.closed = true;
            }
            Event::Dimensions { width, height } => {
                window.width = width;
                window.height = height;
            }
            Event::DimensionsHint {
                min_width,
                min_height,
                max_width,
                max_height,
            } => {
                // Auto-float small fixed-size windows (popups, notifications)
                let is_fixed = max_width > 0
                    && max_height > 0
                    && max_width == min_width
                    && max_height == min_height;
                let is_small =
                    max_width > 0 && max_width < 600 && max_height > 0 && max_height < 400;
                if (is_fixed || is_small)
                    && !window.floating
                {
                    window.floating = true;
                    window.floating_kind = crate::wm::FloatingKind::Dialog;
                    // Remove the tiled tab, but retain frame_id as the floating
                    // window's workspace owner (late DimensionsHint).
                    if let Some(frame_id) = window.frame_id {
                        for ws in &mut state.wm.workspaces.workspaces {
                            if let Some(frame) = ws.root.find_frame_mut(frame_id) {
                                frame.remove_window(window.id);
                            }
                        }
                    }
                    log::info!(
                        "Auto-floating window {} ({}x{}-{}x{})",
                        window.id,
                        min_width,
                        min_height,
                        max_width,
                        max_height
                    );
                }
            }
            Event::AppId { app_id } => {
                if let Some(ref id) = app_id {
                    log::info!("Window {} app_id: {id}", window.id);
                }
                window.app_id = app_id.unwrap_or_default();

                // Keyring/password prompts (gcr-prompter) emit neither Parent
                // nor DimensionsHint, so the generic dialog auto-float never
                // fires and they land tiled, hidden behind the active tab,
                // blocking apps (browsers) that wait on the secret. Force such
                // prompts to float as a focused dialog so they are visible.
                if window.app_id == "gcr-prompter" && !window.floating {
                    window.floating = true;
                    window.floating_kind = crate::wm::FloatingKind::Dialog;
                    // A late app_id must not discard floating workspace ownership.
                    if let Some(frame_id) = window.frame_id {
                        for ws in &mut state.wm.workspaces.workspaces {
                            if let Some(frame) = ws.root.find_frame_mut(frame_id) {
                                frame.remove_window(window.id);
                            }
                        }
                    }
                    log::info!("Window {} is gcr-prompter, forcing floating dialog", window.id);
                }
            }
            Event::Title { title } => {
                window.title = title.unwrap_or_default();
            }
            Event::Parent { parent } => {
                if parent.is_some() && !window.floating {
                    // Child windows (dialogs, popups) should float
                    window.floating = true;
                    window.floating_kind = crate::wm::FloatingKind::Dialog;
                    // Remove the tiled tab, but retain frame_id as the floating
                    // window's workspace owner (late Parent event).
                    if let Some(frame_id) = window.frame_id {
                        for ws in &mut state.wm.workspaces.workspaces {
                            if let Some(frame) = ws.root.find_frame_mut(frame_id) {
                                frame.remove_window(window.id);
                            }
                        }
                    }
                    log::info!("Window {} has parent, setting floating", window.id);
                }
            }
            Event::DecorationHint { hint } => {
                log::info!("Window {} decoration_hint: {:?}", window.id, hint);
                if let wayland_client::WEnum::Value(h) = hint {
                    window.prefers_ssd = matches!(
                        h,
                        crate::protocol::river_window_v1::DecorationHint::PrefersSsd
                    );
                }
            }
            Event::PointerMoveRequested { seat } => {
                window.pointer_move_requested = Some(seat);
            }
            Event::PointerResizeRequested { seat, edges } => {
                window.pointer_resize_requested = Some(seat);
                window.pointer_resize_requested_edges = edges
                    .into_result()
                    .unwrap_or(crate::protocol::river_window_v1::Edges::None);
            }
            Event::ShowWindowMenuRequested { .. } => {}
            Event::MaximizeRequested => {}
            Event::UnmaximizeRequested => {}
            Event::FullscreenRequested { .. } => {}
            Event::ExitFullscreenRequested => {}
            Event::MinimizeRequested => {}
            Event::UnreliablePid { .. } => {}
            Event::PresentationHint { .. } => {}
            Event::Identifier { identifier } => {
                log::info!("Window {} identifier: {identifier}", window.id);
                window.identifier = Some(identifier);
            }
            Event::CaptureSessions { count } => {
                if window.capture_sessions != count {
                    log::info!(
                        "Window {} capture sessions: {} -> {count}",
                        window.id,
                        window.capture_sessions
                    );
                    window.capture_sessions = count;
                }
            }
        }
    }
}

// ── Output ───────────────────────────────────────────────────────────────

impl Dispatch<RiverOutputV1, ()> for AppData {
    fn event(
        state: &mut Self,
        proxy: &RiverOutputV1,
        event: <RiverOutputV1 as Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        use crate::protocol::river_output_v1::Event;
        let oid = OutputId(proxy.id().protocol_id() as u64);
        match event {
            Event::Removed => {
                log::info!("Output removed: {oid:?}");
                // Topology changed: reset the quiet timer and extend any pending
                // monitor-apply settle window so we don't fire mid-flap during
                // resume/hotplug.
                state
                    .monitors
                    .note_topology_change(std::time::Instant::now());
                if let Some(output) = state.wm.workspaces.output_mut(oid) {
                    output.removed = true;
                }
                // Destroy and drop the river_output proxy and its wl_output global
                // mapping so they don't accumulate across hotplug cycles.
                if let Some(output_proxy) = state.river_outputs.remove(&oid.0) {
                    output_proxy.destroy();
                }
                state.wl_output_map.retain(|_, mapped| *mapped != oid);
            }
            Event::WlOutput { name: global_name } => {
                log::info!("Output {oid:?} wl_output global name: {global_name}");
                state.wl_output_map.insert(global_name, oid);
                // Apply any buffered wl_output data that arrived before this mapping
                if let Some(connector_name) = state.wl_output_names.get(&global_name).cloned() {
                    log::info!("Output {oid:?} applying stored connector name: {connector_name}");
                    if let Some(output) = state.wm.workspaces.output_mut(oid) {
                        output.name = Some(connector_name);
                    }
                }
                if let Some((pw, ph)) = state.wl_output_modes.remove(&global_name) {
                    log::info!("Output {oid:?} applying buffered mode: {pw}x{ph}");
                    if let Some(output) = state.wm.workspaces.output_mut(oid) {
                        output.physical_width = pw;
                        output.physical_height = ph;
                    }
                }
                if let Some(scale) = state.wl_output_scales.remove(&global_name) {
                    log::info!("Output {oid:?} applying buffered scale: {scale}");
                    if let Some(output) = state.wm.workspaces.output_mut(oid) {
                        output.scale = scale;
                    }
                }
                if let Some(transform) = state.wl_output_transforms.remove(&global_name) {
                    log::info!("Output {oid:?} applying buffered transform: {transform}");
                    if let Some(output) = state.wm.workspaces.output_mut(oid) {
                        output.transform = transform;
                    }
                }
                if let Some(desc) = state.wl_output_descriptions.get(&global_name).cloned() {
                    log::info!("Output {oid:?} applying buffered description: {desc}");
                    if let Some(output) = state.wm.workspaces.output_mut(oid) {
                        output.description = Some(desc);
                    }
                }
                state.wm.workspaces.maybe_reassign_outputs();
            }
            Event::Position { x, y } => {
                if let Some(output) = state.wm.workspaces.output_mut(oid)
                    && (output.x != x || output.y != y) {
                        output.x = x;
                        output.y = y;
                        state.wm.workspaces.outputs_changed = true;
                    }
            }
            Event::Dimensions { width, height } => {
                log::info!("Output {oid:?} dimensions: {width}x{height}");
                if let Some(output) = state.wm.workspaces.output_mut(oid)
                    && (output.width != width || output.height != height) {
                        output.width = width;
                        output.height = height;
                        state.wm.workspaces.outputs_changed = true;
                    }
                // Dimensions can be the last piece of metadata to arrive; if so,
                // this is when reassignment should fire. The maybe_ guard makes
                // it cheap when the connected set hasn't really changed.
                state.wm.workspaces.maybe_reassign_outputs();
            }
            Event::CaptureSessions { count } => {
                if let Some(output) = state.wm.workspaces.output_mut(oid)
                    && output.capture_sessions != count
                {
                    log::info!(
                        "Output {oid:?} capture sessions: {} -> {count}",
                        output.capture_sessions
                    );
                    output.capture_sessions = count;
                }
            }
        }
    }
}

// ── Seat ─────────────────────────────────────────────────────────────────

impl Dispatch<RiverSeatV1, ()> for AppData {
    fn event(
        state: &mut Self,
        proxy: &RiverSeatV1,
        event: <RiverSeatV1 as Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        use crate::protocol::river_seat_v1::Event;
        let seat = match state.wm.seats.get_mut(&proxy.id()) {
            Some(s) => s,
            None => return,
        };
        match event {
            Event::Removed => seat.removed = true,
            Event::WlSeat { name } => {
                log::info!("Seat wl_seat global name: {name}");
                state.wl_seat_name = Some(name);
            }
            Event::PointerEnter { window } => {
                log::debug!("PointerEnter window {:?}", window.id());
                seat.hovered = Some(window);
            }
            Event::PointerLeave => {
                log::debug!("PointerLeave");
                seat.hovered = None;
            }
            Event::WindowInteraction { window } => seat.interacted = Some(window),
            Event::ShellSurfaceInteraction { .. } => {}
            Event::OpDelta { dx, dy } => {
                seat.op_dx = dx;
                seat.op_dy = dy;
            }
            Event::OpRelease => seat.op_release = true,
            Event::PointerPosition { x, y } => {
                log::debug!("PointerPosition ({x}, {y})");
                seat.pointer_x = x;
                seat.pointer_y = y;
            }
        }
    }
}

// ── XKB Bindings ─────────────────────────────────────────────────────────

impl Dispatch<RiverXkbBindingV1, ObjectId> for AppData {
    fn event(
        state: &mut Self,
        proxy: &RiverXkbBindingV1,
        event: <RiverXkbBindingV1 as Proxy>::Event,
        data: &ObjectId,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        use crate::protocol::river_xkb_binding_v1::Event;
        let seat = match state.wm.seats.get_mut(data) {
            Some(s) => s,
            None => return,
        };
        let entry = match seat.xkb_bindings.get(&proxy.id()) {
            Some(e) => e,
            None => return,
        };
        match event {
            Event::Pressed => {
                seat.pending_action = entry.action.clone();
            }
            Event::Released => {}
            Event::StopRepeat => {}
        }
    }
}

// ── Pointer Bindings ─────────────────────────────────────────────────────

impl Dispatch<RiverPointerBindingV1, ObjectId> for AppData {
    fn event(
        state: &mut Self,
        proxy: &RiverPointerBindingV1,
        event: <RiverPointerBindingV1 as Proxy>::Event,
        data: &ObjectId,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        use crate::protocol::river_pointer_binding_v1::Event;

        // Extract what we need from the seat without holding a mutable borrow
        let (is_move, hovered_id, ptr_x, ptr_y) = {
            let seat = match state.wm.seats.get(data) {
                Some(s) => s,
                None => return,
            };
            let binding = match seat.pointer_bindings.get(&proxy.id()) {
                Some(b) => b,
                None => return,
            };
            (
                binding.is_move,
                seat.hovered.as_ref().map(|h| h.id().protocol_id() as u64),
                seat.pointer_x,
                seat.pointer_y,
            )
        };

        match event {
            Event::Pressed => {
                // Check if the click is on a tab bar — if so, determine which
                // tab's window to operate on instead of the hovered window.
                let tab_window_id = state.wl_pointer_surface.and_then(|surface_id| {
                    let &decoration_win_id =
                        state.wm.decorations.surface_to_window.get(&surface_id)?;
                    let surface_x = state.wl_pointer_surface_x;
                    // Find the frame this decoration belongs to
                    let (frame, frame_width) =
                        state.wm.workspaces.workspaces.iter().find_map(|ws| {
                            let fid = ws.root.find_frame_with_window(decoration_win_id)?;
                            let frame = ws.root.find_frame(fid)?;
                            let gap = state.wm.config.general.gap as i32;
                            let output = ws
                                .active_output
                                .and_then(|oid| state.wm.workspaces.output(oid))?;
                            let area = output.usable_rect();
                            let layouts = ws.root.calculate_layout(area, gap);
                            let (_, rect) = layouts.iter().find(|(id, _)| *id == fid)?;
                            Some((frame, rect.width))
                        })?;
                    if frame.windows.len() <= 1 {
                        return None; // single tab, use normal hovered window
                    }
                    let scale = state
                        .wm
                        .workspaces
                        .outputs
                        .first()
                        .map(|o| o.fractional_scale())
                        .unwrap_or(1.0)
                        .max(1.0);
                    // Match the fallback used in rendering (decorations.rs):
                    // use 2.0 when scale is unknown to avoid tab index mismatch
                    let scale = if scale > 1.0 { scale } else { 2.0 };
                    let tab_width = (frame_width as f64 * scale) / frame.windows.len() as f64;
                    let tab_idx = (surface_x / tab_width) as usize;
                    let tab_idx = tab_idx.min(frame.windows.len() - 1);
                    Some(frame.windows[tab_idx].window_id)
                });

                // For move operations, always use hovered_id (the active/visible
                // window). Tab-specific resolution only matters for resize where
                // you might want to resize a specific non-active tab's split.
                // For moves, the user wants to drag the window they can see.
                let effective_id = if is_move {
                    hovered_id
                } else {
                    tab_window_id.or(hovered_id)
                };
                let hovered_win =
                    effective_id.and_then(|hid| state.wm.windows.iter().find(|w| w.id == hid));

                // Compute the op to start (all immutable borrows)
                let new_op = if let Some(win) = hovered_win {
                    let gap = state.wm.config.general.gap as i32;
                    let border = state.wm.config.general.border_width as i32;
                    let (sx, sy) = if win.floating {
                        (win.float_x, win.float_y)
                    } else {
                        let pos = state.wm.workspaces.workspaces.iter().find_map(|ws| {
                            let output = ws
                                .active_output
                                .and_then(|oid| state.wm.workspaces.output(oid))?;
                            let area = output.usable_rect();
                            let layouts = ws.root.calculate_layout(area, gap);
                            let fid = ws.root.find_frame_with_window(win.id)?;
                            layouts
                                .into_iter()
                                .find(|(id, _)| *id == fid)
                                .map(|(_, r)| {
                                    (
                                        r.x + border,
                                        r.y + border + crate::decorations::TAB_BAR_HEIGHT,
                                    )
                                })
                        });
                        pos.unwrap_or((win.float_x, win.float_y))
                    };

                    if is_move {
                        log::info!("Pointer move start on window {} at ({},{})", win.id, sx, sy);
                        if win.floating {
                            state.wm.focused_floating = Some(win.id);
                        }
                        Some(SeatOp::Move {
                            window_id: win.id,
                            start_x: sx,
                            start_y: sy,
                        })
                    } else if !win.floating {
                        // Resize only works on tiled windows (split boundary adjustment)
                        let loc = state
                            .wm
                            .workspaces
                            .workspaces
                            .iter()
                            .find_map(|ws| ws.root.find_frame_with_window(win.id).map(|fid| (ws.id, fid)));
                        let (ws_id, frame_id) = match loc {
                            Some((ws_id, fid)) => (ws_id, Some(fid)),
                            None => (state.wm.workspaces.focused_workspace, None),
                        };
                        if let Some(op) = frame_id.and_then(|fid| {
                            state.wm.begin_floating_resize(ws_id, fid, ptr_x, ptr_y)
                        }) {
                            Some(op)
                        } else {
                            let (rh, rv) = frame_id
                                .map(|fid| state.wm.detect_resize_axes(ws_id, fid, ptr_x, ptr_y))
                                .unwrap_or((true, true));
                            // Find the specific split boundaries closest to the pointer per axis
                            let gap = state.wm.config.general.gap as i32;
                            let (h_boundary_path, v_boundary_path) = {
                                state
                                    .wm
                                    .workspaces
                                    .workspaces
                                    .get(ws_id.0)
                                    .and_then(|ws| {
                                        let o = ws
                                            .active_output
                                            .and_then(|oid| state.wm.workspaces.output(oid))?;
                                        let area = o.usable_rect();
                                        let h_path = if rh {
                                            ws.root
                                                .find_closest_boundary_path_for_axis(
                                                    area,
                                                    ptr_x,
                                                    ptr_y,
                                                    gap,
                                                    crate::layout::Orientation::Horizontal,
                                                )
                                                .map(|(p, _)| p)
                                        } else {
                                            None
                                        };
                                        let v_path = if rv {
                                            ws.root
                                                .find_closest_boundary_path_for_axis(
                                                    area,
                                                    ptr_x,
                                                    ptr_y,
                                                    gap,
                                                    crate::layout::Orientation::Vertical,
                                                )
                                                .map(|(p, _)| p)
                                        } else {
                                            None
                                        };
                                        Some((h_path, v_path))
                                    })
                                    .unwrap_or((None, None))
                            };
                            log::info!(
                                "Pointer resize start on window {} (h={}, v={}, h_path={:?}, v_path={:?})",
                                win.id, rh, rv, h_boundary_path, v_boundary_path
                            );
                            let edges = crate::protocol::river_window_v1::Edges::Right
                                | crate::protocol::river_window_v1::Edges::Bottom;
                            win.proxy.inform_resize_start();
                            Some(SeatOp::Resize {
                                workspace_id: ws_id,
                                window_id: win.id,
                                start_x: sx,
                                start_y: sy,
                                start_width: win.width,
                                start_height: win.height,
                                edges,
                                resize_h: rh,
                                resize_v: rv,
                                h_boundary_path,
                                v_boundary_path,
                            })
                        }
                    } else {
                        None // No resize for floating windows (for now)
                    }
                } else if !is_move {
                    // Empty space resize
                    let gap = state.wm.config.general.gap as i32;
                    let frame_at_pointer = state.wm.workspaces.workspaces.iter().find_map(|ws| {
                        let output = ws
                            .active_output
                            .and_then(|oid| state.wm.workspaces.output(oid))?;
                        let area = output.usable_rect();
                        let layouts = ws.root.calculate_layout(area, gap);
                        layouts.into_iter().find_map(|(fid, rect)| {
                            if ptr_x >= rect.x
                                && ptr_x < rect.x + rect.width
                                && ptr_y >= rect.y
                                && ptr_y < rect.y + rect.height
                            {
                                Some((ws.id, fid))
                            } else {
                                None
                            }
                        })
                    });
                    frame_at_pointer.map(|(ws_id, frame_id)| {
                        if let Some(op) =
                            state.wm.begin_floating_resize(ws_id, frame_id, ptr_x, ptr_y)
                        {
                            return op;
                        }
                        let (rh, rv) = state.wm.detect_resize_axes(ws_id, frame_id, ptr_x, ptr_y);
                        let (h_boundary_path, v_boundary_path) = {
                            state
                                .wm
                                .workspaces
                                .workspaces
                                .get(ws_id.0)
                                .and_then(|ws| {
                                    let o = ws
                                        .active_output
                                        .and_then(|oid| state.wm.workspaces.output(oid))?;
                                    let area = o.usable_rect();
                                    let h_path = if rh {
                                        ws.root
                                            .find_closest_boundary_path_for_axis(
                                                area,
                                                ptr_x,
                                                ptr_y,
                                                gap,
                                                crate::layout::Orientation::Horizontal,
                                            )
                                            .map(|(p, _)| p)
                                    } else {
                                        None
                                    };
                                    let v_path = if rv {
                                        ws.root
                                            .find_closest_boundary_path_for_axis(
                                                area,
                                                ptr_x,
                                                ptr_y,
                                                gap,
                                                crate::layout::Orientation::Vertical,
                                            )
                                            .map(|(p, _)| p)
                                    } else {
                                        None
                                    };
                                    Some((h_path, v_path))
                                })
                                .unwrap_or((None, None))
                        };
                        log::info!(
                            "Pointer resize start on empty frame {:?} (h={}, v={}, h_path={:?}, v_path={:?})",
                            frame_id, rh, rv, h_boundary_path, v_boundary_path
                        );
                        SeatOp::ResizeEmpty {
                            workspace_id: ws_id,
                            frame_id,
                            resize_h: rh,
                            resize_v: rv,
                            h_boundary_path,
                            v_boundary_path,
                        }
                    })
                } else {
                    None
                };

                // Now mutably borrow the seat and apply
                if let Some(op) = new_op {
                    let seat = state.wm.seats.get_mut(data).unwrap();
                    seat.proxy.op_start_pointer();
                    seat.op_dx = 0;
                    seat.op_dy = 0;
                    seat.op_prev_dx = 0;
                    seat.op_prev_dy = 0;
                    seat.op_start_pointer_x = seat.pointer_x;
                    seat.op_start_pointer_y = seat.pointer_y;
                    seat.op = op;
                }
            }
            Event::Released => {}
        }
    }
}

// ── WlOutput (for connector name) ────────────────────────────────────────

impl Dispatch<WlOutput, u32> for AppData {
    fn event(
        state: &mut Self,
        _proxy: &WlOutput,
        event: <WlOutput as Proxy>::Event,
        data: &u32,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        use wayland_client::protocol::wl_output::Event;
        match event {
            Event::Name { name } => {
                log::info!("wl_output global {} connector name: {name}", data);
                state.wl_output_names.insert(*data, name.clone());
                if let Some(&oid) = state.wl_output_map.get(data) {
                    if let Some(output) = state.wm.workspaces.output_mut(oid) {
                        output.name = Some(name);
                    }
                    state.wm.workspaces.maybe_reassign_outputs();
                }
            }
            Event::Geometry { transform, .. } => {
                let transform = match transform {
                    wayland_client::WEnum::Value(value) => value as i32,
                    wayland_client::WEnum::Unknown(value) => value as i32,
                };
                log::info!("wl_output global {} geometry transform: {transform}", data);
                if let Some(&oid) = state.wl_output_map.get(data) {
                    if let Some(output) = state.wm.workspaces.output_mut(oid)
                        && output.transform != transform {
                            output.transform = transform;
                            state.wm.workspaces.outputs_changed = true;
                        }
                } else {
                    state.wl_output_transforms.insert(*data, transform);
                }
                if let Some(wm_proxy) = &state.river_wm {
                    wm_proxy.manage_dirty();
                }
            }
            Event::Scale { factor } => {
                log::info!("wl_output global {} scale: {factor}", data);
                if let Some(&oid) = state.wl_output_map.get(data) {
                    if let Some(output) = state.wm.workspaces.output_mut(oid)
                        && output.scale != factor {
                            output.scale = factor;
                            state.wm.workspaces.outputs_changed = true;
                        }
                } else {
                    state.wl_output_scales.insert(*data, factor);
                }
                if let Some(wm_proxy) = &state.river_wm {
                    wm_proxy.manage_dirty();
                }
            }
            Event::Mode {
                flags,
                width,
                height,
                ..
            } => {
                use wayland_client::protocol::wl_output::Mode;
                let is_current = match flags {
                    wayland_client::WEnum::Value(f) => f.contains(Mode::Current),
                    wayland_client::WEnum::Unknown(raw) => (raw & Mode::Current.bits()) != 0,
                };
                if !is_current {
                    return;
                }
                log::info!("wl_output global {} mode: {width}x{height}", data);
                if let Some(&oid) = state.wl_output_map.get(data) {
                    if let Some(output) = state.wm.workspaces.output_mut(oid)
                        && (output.physical_width != width || output.physical_height != height) {
                            output.physical_width = width;
                            output.physical_height = height;
                            state.wm.workspaces.outputs_changed = true;
                        }
                } else {
                    state.wl_output_modes.insert(*data, (width, height));
                }
                if let Some(wm_proxy) = &state.river_wm {
                    wm_proxy.manage_dirty();
                }
            }
            Event::Description { description } => {
                log::info!("wl_output global {} description: {description}", data);
                state.wl_output_descriptions.insert(*data, description.clone());
                if let Some(&oid) = state.wl_output_map.get(data) {
                    if let Some(output) = state.wm.workspaces.output_mut(oid) {
                        output.description = Some(description);
                    }
                    // The description carries the EDID identity, and it is
                    // routinely the LAST piece of metadata to arrive for a
                    // hotplugged monitor. Without reassigning here, the earlier
                    // Dimensions/Name attempts all bail on the stable-identity
                    // gate and nothing ever retries, leaving the monitor with
                    // no workspace.
                    state.wm.workspaces.maybe_reassign_outputs();
                    if let Some(wm_proxy) = &state.river_wm {
                        wm_proxy.manage_dirty();
                    }
                }
            }
            _ => {}
        }
    }
}

// ── Layer Shell ──────────────────────────────────────────────────────────

wayland_client::delegate_noop!(AppData: ignore crate::protocol::river_layer_shell_v1::RiverLayerShellV1);

impl Dispatch<crate::protocol::river_layer_shell_output_v1::RiverLayerShellOutputV1, u64>
    for AppData
{
    fn event(
        state: &mut Self,
        _proxy: &crate::protocol::river_layer_shell_output_v1::RiverLayerShellOutputV1,
        event: <crate::protocol::river_layer_shell_output_v1::RiverLayerShellOutputV1 as Proxy>::Event,
        data: &u64,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        use crate::protocol::river_layer_shell_output_v1::Event;
        let oid = crate::workspace::OutputId(*data);
        match event {
            Event::NonExclusiveArea {
                x,
                y,
                width,
                height,
            } => {
                log::info!(
                    "Layer-shell non-exclusive area for {oid:?}: ({x},{y}) {width}x{height}"
                );
                if let Some(output) = state.wm.workspaces.output_mut(oid) {
                    output.usable_x = x;
                    output.usable_y = y;
                    output.usable_width = width;
                    output.usable_height = height;
                    output.has_exclusive_zone = true;
                }
            }
        }
    }
}

impl Dispatch<crate::protocol::river_layer_shell_seat_v1::RiverLayerShellSeatV1, ()> for AppData {
    fn event(
        state: &mut Self,
        _proxy: &crate::protocol::river_layer_shell_seat_v1::RiverLayerShellSeatV1,
        event: <crate::protocol::river_layer_shell_seat_v1::RiverLayerShellSeatV1 as Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        use crate::protocol::river_layer_shell_seat_v1::Event;
        match event {
            Event::FocusExclusive => {
                log::info!("Layer-shell: exclusive focus");
                state.wm.layer_shell_has_focus = true;
            }
            Event::FocusNonExclusive => {
                log::info!("Layer-shell: non-exclusive focus");
                state.wm.layer_shell_has_focus = true;
            }
            Event::FocusNone => {
                log::info!("Layer-shell: focus none");
                state.wm.layer_shell_has_focus = false;
            }
        }
    }
}

// ── Output Management (wlr-output-management-v1) ─────────────────────────

impl Dispatch<ZwlrOutputManagerV1, ()> for AppData {
    fn event(
        state: &mut Self,
        _proxy: &ZwlrOutputManagerV1,
        event: <ZwlrOutputManagerV1 as Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        use crate::protocol::zwlr_output_manager_v1::Event;
        match event {
            Event::Head { head } => {
                let hid = head.id().protocol_id() as u64;
                log::info!("Output management: new head id={hid}");
                state.monitors.head_membership_changed = true;
                state.output_head_proxies.insert(hid, head);
                state
                    .monitors
                    .heads
                    .insert(hid, crate::monitors::HeadLive::default());
            }
            Event::Done { serial } => {
                state.monitors.serial = Some(serial);
                let now = std::time::Instant::now();

                // Every Done is a topology change signal: reset the quiet timer
                // and push any pending apply's deadline forward so we only act
                // once things have been quiet for SETTLE_DELAY.
                state.monitors.note_topology_change(now);

                let Some((set_key, snap)) =
                    crate::monitors::snapshot(&state.monitors.heads, &state.monitors.modes)
                else {
                    // Metadata still settling; wait for next Done.
                    return;
                };

                let is_reappearance = std::mem::take(&mut state.monitors.head_membership_changed)
                    || state.monitors.last_set_key.as_deref() != Some(set_key.as_str());

                // Case 1: we just issued an apply for this set; this Done is
                // the compositor's ack of our apply. Check this BEFORE feeding
                // the flap detector so a self-apply that recreates a head
                // doesn't trip flap quarantine.
                if state.monitors.take_pending_self_apply(&set_key, now) {
                    state.monitors.last_set_key = Some(set_key.clone());
                    log::info!("Acknowledged self-apply for set '{set_key}'");
                    return;
                }

                // When the live set key changes or head membership shifts, this
                // is a (re)appearance of a monitor set: reset retry budgets,
                // drop any pending apply for the old set, and feed the flap
                // detector.
                let quarantined = if is_reappearance {
                    state.monitors.reset_attempts_except(&set_key);
                    if state
                        .monitors
                        .pending_apply
                        .as_ref()
                        .is_some_and(|p| p.set_key != set_key)
                    {
                        state.monitors.clear_pending_apply();
                    }
                    state.monitors.note_set_appearance(&set_key, now)
                } else {
                    state.monitors.flap_quarantined(&set_key, now)
                };
                state.monitors.last_set_key = Some(set_key.clone());

                if quarantined {
                    // Do not apply, do not save, do not schedule. The link is
                    // unstable; poking it just perpetuates the loop. Wait for it
                    // to settle (quarantine lifts after FLAP_COOLDOWN of quiet).
                    state.monitors.clear_pending_apply();
                    return;
                }

                // Profiles are reconnect defaults. A settings-only Done on the
                // same physical heads is not a request to restore or persist,
                // and must also cancel any queued restore so a live edit during
                // the settle/retry window is never overwritten.
                if let Some(target) = state.monitors.profiles.get(&set_key).cloned() {
                    if target == snap {
                        // Live already matches saved. Nothing to do; clear any
                        // stale failure bookkeeping and drop a pending apply.
                        state.monitors.clear_failure(&set_key);
                        state.monitors.clear_pending_apply();
                    } else if !is_reappearance {
                        state.monitors.clear_pending_apply();
                    } else if state.monitors.attempts_exhausted(&set_key) {
                        // We tried MAX_APPLY_ATTEMPTS times and the compositor
                        // kept rejecting. Stop looping until the topology
                        // changes again (which resets the counter).
                    } else {
                        // Diverged on (re)appearance: schedule a debounced apply.
                        state.monitors.schedule_apply(set_key.clone(), target, now);
                        log::debug!(
                            "Set '{set_key}' diverged from saved profile; scheduling apply after settle"
                        );
                    }
                } else {
                    // Case 3: no saved profile for this set. Stay out of the
                    // way: do not apply, do not save. The user configures the
                    // layout (e.g. via wdisplays) and runs `notion-ctl
                    // save-monitors` to persist it.
                    state.monitors.clear_pending_apply();
                    log::info!(
                        "Monitor set '{set_key}' has no saved profile; not applying. Run 'notion-ctl save-monitors' to persist current live state."
                    );
                }
            }
            Event::Finished => {
                log::info!("Output management: manager finished");
                state.monitors.manager = None;
                state.monitors.serial = None;
                state.monitors.apply_in_flight = false;
                state.monitors.pending_self_apply = None;
                state.monitors.clear_pending_apply();
                state.monitors.heads.clear();
                state.monitors.modes.clear();
                state.output_head_proxies.clear();
                state.output_mode_proxies.clear();
            }
        }
    }

    wayland_client::event_created_child!(AppData, ZwlrOutputManagerV1, [
        crate::protocol::zwlr_output_manager_v1::EVT_HEAD_OPCODE => (ZwlrOutputHeadV1, ()),
    ]);
}

impl Dispatch<ZwlrOutputHeadV1, ()> for AppData {
    fn event(
        state: &mut Self,
        _proxy: &ZwlrOutputHeadV1,
        event: <ZwlrOutputHeadV1 as Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        use crate::protocol::zwlr_output_head_v1::Event;
        use wayland_client::WEnum;
        let hid = _proxy.id().protocol_id() as u64;
        let head = match state.monitors.heads.get_mut(&hid) {
            Some(h) => h,
            None => return,
        };
        match event {
            Event::Name { name } => head.name = Some(name),
            Event::Description { description } => head.description = Some(description),
            Event::PhysicalSize { .. } => {}
            Event::Mode { mode } => {
                let mid = mode.id().protocol_id() as u64;
                head.mode_ids.push(mid);
                state.output_mode_proxies.insert(mid, mode);
            }
            Event::Enabled { enabled } => head.enabled = enabled != 0,
            Event::CurrentMode { mode } => {
                let mid = mode.id().protocol_id() as u64;
                head.current_mode_id = Some(mid);
                if let Some(mode) = state.monitors.modes.get(&mid) {
                    head.mode_w = mode.w;
                    head.mode_h = mode.h;
                    head.mode_refresh_mhz = mode.refresh_mhz;
                }
            }
            Event::Position { x, y } => {
                head.position_x = x;
                head.position_y = y;
            }
            Event::Transform { transform } => {
                if let WEnum::Value(t) = transform {
                    head.transform = t as i32;
                }
            }
            Event::Scale { scale } => head.scale_fixed = (scale * 120_000.0).round() as i32,
            Event::Finished => {
                state.monitors.heads.remove(&hid);
                state.monitors.head_membership_changed = true;
                state.output_head_proxies.remove(&hid);
            }
        }
    }

    wayland_client::event_created_child!(AppData, ZwlrOutputHeadV1, [
        crate::protocol::zwlr_output_head_v1::EVT_MODE_OPCODE => (ZwlrOutputModeV1, ()),
    ]);
}

// ── No-op dispatches for output management child types ──────────────────

wayland_client::delegate_noop!(AppData: ignore ZwlrOutputConfigurationHeadV1);

impl Dispatch<ZwlrOutputModeV1, ()> for AppData {
    fn event(
        state: &mut Self,
        proxy: &ZwlrOutputModeV1,
        event: <ZwlrOutputModeV1 as Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        use crate::protocol::zwlr_output_mode_v1::Event;
        let mid = proxy.id().protocol_id() as u64;
        match event {
            Event::Size { width, height } => {
                let mode = state.monitors.modes.entry(mid).or_default();
                mode.w = width;
                mode.h = height;
                for head in state.monitors.heads.values_mut() {
                    if head.current_mode_id == Some(mid) {
                        head.mode_w = width;
                        head.mode_h = height;
                    }
                }
            }
            Event::Refresh { refresh } => {
                let mode = state.monitors.modes.entry(mid).or_default();
                mode.refresh_mhz = refresh;
                for head in state.monitors.heads.values_mut() {
                    if head.current_mode_id == Some(mid) {
                        head.mode_refresh_mhz = refresh;
                    }
                }
            }
            Event::Preferred => {
                state.monitors.modes.entry(mid).or_default().preferred = true;
            }
            Event::Finished => {
                state.monitors.modes.remove(&mid);
                state.output_mode_proxies.remove(&mid);
                for head in state.monitors.heads.values_mut() {
                    head.mode_ids.retain(|id| *id != mid);
                    if head.current_mode_id == Some(mid) {
                        head.current_mode_id = None;
                    }
                }
            }
        }
    }
}

impl Dispatch<ZwlrOutputConfigurationV1, ()> for AppData {
    fn event(
        state: &mut Self,
        proxy: &ZwlrOutputConfigurationV1,
        event: <ZwlrOutputConfigurationV1 as Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        use crate::protocol::zwlr_output_configuration_v1::Event;
        let now = std::time::Instant::now();
        state.monitors.apply_in_flight = false;
        match event {
            Event::Succeeded => {
                log::info!("Output config applied successfully");
                if let Some((key, _)) = state.monitors.pending_self_apply.clone() {
                    state.monitors.clear_failure(&key);
                }
            }
            Event::Failed => {
                if let Some((key, _)) = state.monitors.pending_self_apply.take() {
                    let more = state.monitors.note_apply_failure(&key, now);
                    if more {
                        log::warn!("Output config failed for set '{key}'; will retry");
                        if let Some(target) = state.monitors.profiles.get(&key).cloned() {
                            state.monitors.schedule_apply(key, target, now);
                        }
                    } else {
                        log::warn!(
                            "Output config failed for set '{key}'; giving up until topology changes"
                        );
                    }
                } else {
                    log::warn!("Output config failed");
                }
            }
            Event::Cancelled => {
                // Cancelled means the serial was stale (topology or settings
                // changed under us). Let the incoming Done decide whether to
                // reschedule — never blindly overwrite a concurrent live edit.
                if let Some((key, _)) = state.monitors.pending_self_apply.take() {
                    log::info!(
                        "Output config cancelled for set '{key}'; waiting for next Done to re-evaluate"
                    );
                } else {
                    log::info!("Output config cancelled");
                }
            }
        }
        proxy.destroy();
    }
}

// ── WlSeat ───────────────────────────────────────────────────────────────


// ── WlPointer (for focus-follows-mouse on shell surfaces) ────────────────

impl Dispatch<wayland_client::protocol::wl_pointer::WlPointer, ()> for AppData {
    fn event(
        state: &mut Self,
        _proxy: &wayland_client::protocol::wl_pointer::WlPointer,
        event: <wayland_client::protocol::wl_pointer::WlPointer as Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        use wayland_client::protocol::wl_pointer::Event;
        match event {
            Event::Motion { surface_x, .. } => {
                state.wl_pointer_surface_x = surface_x;
                state.wm.hover_surface_x = surface_x;

                if let Some(wm_proxy) = &state.river_wm {
                    wm_proxy.manage_dirty();
                }
            }
            Event::Enter {
                surface, surface_x, ..
            } => {
                let sid = surface.id().protocol_id();
                state.wl_pointer_surface = Some(sid);
                state.wl_pointer_surface_x = surface_x;
                state.wm.hover_surface_id = Some(sid);
                state.wm.hover_surface_x = surface_x;
                if let Some(wm_proxy) = &state.river_wm {
                    wm_proxy.manage_dirty();
                }
            }
            Event::Leave { .. } => {
                state.wm.hover_surface_id = None;
                // Don't clear wl_pointer_surface — keep the last known surface
                // so pointer bindings can reference it (River grabs the pointer
                // and sends Leave before the binding event arrives).
            }
            Event::Button {
                button,
                state: btn_state,
                ..
            } => {
                use wayland_client::protocol::wl_pointer::ButtonState;
                const BTN_LEFT: u32 = 0x110;
                if button == BTN_LEFT
                    && btn_state == wayland_client::WEnum::Value(ButtonState::Pressed)
                {
                    // Check if clicking a tab bar decoration
                    if let Some(surface_id) = state.wl_pointer_surface {
                        let surface_x = state.wl_pointer_surface_x;
                        // Find the window and frame for this decoration surface
                        if let Some(&window_id) =
                            state.wm.decorations.surface_to_window.get(&surface_id)
                        {
                            // Find frame containing this window to get tab count and width
                            let tab_info = state.wm.workspaces.workspaces.iter().find_map(|ws| {
                                let frame_id = ws.root.find_frame_with_window(window_id)?;
                                let frame = ws.root.find_frame(frame_id)?;
                                let gap = state.wm.config.general.gap as i32;
                                let output = ws
                                    .active_output
                                    .and_then(|oid| state.wm.workspaces.output(oid))?;
                                let area = output.usable_rect();
                                let layouts = ws.root.calculate_layout(area, gap);
                                let (_, rect) = layouts.iter().find(|(id, _)| *id == frame_id)?;
                                Some((ws.id, frame_id, frame.windows.len(), rect.width))
                            });

                            if let Some((ws_id, frame_id, num_tabs, frame_width)) = tab_info
                                && num_tabs > 0
                            {
                                let tab_width = frame_width as f64 / num_tabs as f64;
                                let tab_index = (surface_x / tab_width) as usize;
                                let tab_index = tab_index.min(num_tabs - 1);
                                state.pending_tab_click = Some((ws_id.0, frame_id, tab_index));
                                if let Some(wm_proxy) = &state.river_wm {
                                    wm_proxy.manage_dirty();
                                }
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

// ── No-op dispatches ─────────────────────────────────────────────────────

wayland_client::delegate_noop!(AppData: ignore RiverXkbBindingsV1);
wayland_client::delegate_noop!(AppData: ignore RiverNodeV1);
wayland_client::delegate_noop!(AppData: ignore RiverDecorationV1);
wayland_client::delegate_noop!(AppData: ignore RiverShellSurfaceV1);
wayland_client::delegate_noop!(AppData: ignore WlCompositor);
wayland_client::delegate_noop!(AppData: ignore WlShm);
wayland_client::delegate_noop!(AppData: ignore WlShmPool);
wayland_client::delegate_noop!(AppData: ignore WlSurface);
wayland_client::delegate_noop!(AppData: ignore wayland_client::protocol::wl_region::WlRegion);
wayland_client::delegate_noop!(AppData: ignore crate::protocol::wp_viewporter::WpViewporter);
wayland_client::delegate_noop!(AppData: ignore crate::protocol::wp_viewport::WpViewport);
wayland_client::delegate_noop!(AppData: ignore WlBuffer);
