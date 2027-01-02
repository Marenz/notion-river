use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crate::bindings::Leaders;
use crate::ipc::Subscriber;
use crate::modifiers::parse_modifier_subscription;

use serde::Serialize;

fn socket_path() -> PathBuf {
    std::env::var("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/tmp"))
        .join("notion-river.sock")
}

#[derive(Debug, Clone)]
pub enum ControlRequest {
    FocusWindow(u64),
    FocusWindowByIdentifier(String),
    SwitchWorkspace(String),
    MoveWorkspace {
        name: Option<String>,
        output: String,
        reply: std::sync::mpsc::Sender<Result<(), String>>,
    },
    SetFixedDimensions(String, Option<(i32, i32)>),
    Bind {
        app_id: String,
        workspace: String,
        frame_index: usize,
        dimensions: Option<(i32, i32)>,
    },
    Unbind(String),
    SaveMonitors,
    ForgetMonitors,
    ToggleFloatingSplit,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct WindowInfo {
    pub id: u64,
    pub workspace: String,
    pub frame_id: u64,
    pub title: String,
    pub app_id: String,
    pub identifier: Option<String>,
    pub focused: bool,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct WorkspaceInfo {
    pub name: String,
    pub output: Option<String>,
    /// The preferred output from config (stable, doesn't change on workspace switch).
    pub preferred_output: Option<String>,
    pub focused: bool,
    pub visible: bool,
    pub has_windows: bool,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct Snapshot {
    pub windows: Vec<WindowInfo>,
    pub workspaces: Vec<WorkspaceInfo>,
}

#[derive(Debug)]
pub struct ControlState {
    pub path: PathBuf,
    pub pending: Arc<Mutex<Vec<ControlRequest>>>,
    pub snapshot: Arc<Mutex<Snapshot>>,
    /// Read end of a self-pipe. Written to when a mutating command arrives,
    /// read by the main loop to trigger manage_dirty.
    pub notify_fd: std::os::fd::RawFd,
}

impl ControlState {
    pub fn new(
        subscribers: Arc<Mutex<Vec<Subscriber>>>,
        leaders: Leaders,
        modifiers_supported: bool,
    ) -> std::io::Result<Self> {
        let path = socket_path();
        let listener = bind_listener(&path)?;

        let pending = Arc::new(Mutex::new(Vec::new()));
        let snapshot = Arc::new(Mutex::new(Snapshot::default()));

        // Self-pipe for signaling the main event loop: O_CLOEXEC prevents child
        // processes from inheriting internal FDs; O_NONBLOCK prevents deadlocks.
        let mut fds = [0i32; 2];
        if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        let read_fd = fds[0];
        let write_fd = fds[1];

        let pending_thread = Arc::clone(&pending);
        let snapshot_thread = Arc::clone(&snapshot);
        let subscribers_thread = Arc::clone(&subscribers);

        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let stream = match stream {
                    Ok(s) => s,
                    Err(e) => {
                        log::warn!("Control socket accept failed: {e}");
                        continue;
                    }
                };
                let should_notify = handle_client(
                    stream,
                    &pending_thread,
                    &snapshot_thread,
                    &subscribers_thread,
                    write_fd,
                    &leaders,
                    modifiers_supported,
                );
                if should_notify {
                    unsafe { libc::write(write_fd, b"x".as_ptr() as _, 1) };
                }
            }
        });

        Ok(Self {
            path,
            pending,
            snapshot,
            notify_fd: read_fd,
        })
    }

    /// Drain the notification pipe completely (call after checking for pending requests).
    pub fn drain_notify(&self) {
        let mut buf = [0u8; 64];
        loop {
            let n = unsafe { libc::read(self.notify_fd, buf.as_mut_ptr() as _, buf.len()) };
            if n <= 0 {
                break;
            }
        }
    }

    pub fn take_pending(&self) -> Vec<ControlRequest> {
        let mut guard = self.pending.lock().expect("control pending poisoned");
        std::mem::take(&mut *guard)
    }

    pub fn update_snapshot(&self, snapshot: Snapshot) {
        let mut guard = self.snapshot.lock().expect("control snapshot poisoned");
        *guard = snapshot;
    }
}

fn bind_listener(path: &std::path::Path) -> std::io::Result<UnixListener> {
    match UnixStream::connect(path) {
        Ok(_) => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AddrInUse,
                format!("a live control socket already exists at {}", path.display()),
            ));
        }
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
            ) => {}
        Err(error) => return Err(error),
    }

    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let listener = UnixListener::bind(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(listener)
}

impl Drop for ControlState {
    fn drop(&mut self) {
        unsafe { libc::close(self.notify_fd) };
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Maximum size of a single control socket command (guards against OOM).
const MAX_CONTROL_CMD_BYTES: u64 = 64 * 1024;

/// Handle one control socket client. Returns `true` if a `ControlRequest` was
/// queued and the main event loop needs to be woken up.
fn handle_client(
    stream: UnixStream,
    pending: &Arc<Mutex<Vec<ControlRequest>>>,
    snapshot: &Arc<Mutex<Snapshot>>,
    subscribers: &Arc<Mutex<Vec<Subscriber>>>,
    notify_fd: std::os::fd::RawFd,
    leaders: &Leaders,
    modifiers_supported: bool,
) -> bool {
    // Try line-based read first (for subscribe-workspaces), fall back to
    // read-to-EOF for legacy clients that shutdown(Write) before we read.
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_millis(100)));
    let _ = stream.set_write_timeout(Some(std::time::Duration::from_millis(100)));

    let mut buf = String::new();
    let stream = {
        let mut reader = BufReader::new(stream.take(MAX_CONTROL_CMD_BYTES));
        match reader.read_line(&mut buf) {
            Ok(0) => {
                let mut stream = reader.into_inner().into_inner();
                let _ = stream.write_all(b"ERR empty\n");
                return false;
            }
            Ok(_) => {} // Got a line
            Err(_) => {
                // Timeout or error — legacy client that shuts down write end.
                let _ = reader.read_to_string(&mut buf);
            }
        }
        reader.into_inner().into_inner()
    };

    let line = buf.trim().to_string();
    if line.is_empty() {
        let mut stream = stream;
        let _ = stream.write_all(b"ERR empty\n");
        return false;
    }

    let mut parts = line.split_whitespace();
    let cmd = parts.next().unwrap_or("");

    // Handle subscribe commands: keep connection open for streaming.
    if cmd == "subscribe-workspaces"
        || cmd == "subscribe-workspace"
        || cmd == "subscribe-output"
        || cmd == "subscribe-modifiers"
    {
        let mut stream = stream;
        let _ = stream.set_read_timeout(None);

        let mut wake_main_loop = false;
        let kind = if cmd == "subscribe-output" {
            let output_name = parts.collect::<Vec<_>>().join(" ");
            if output_name.is_empty() {
                let _ = stream.write_all(b"ERR missing output name\n");
                return false;
            }
            // Send initial state for this output's workspaces.
            let snap = snapshot.lock().expect("control snapshot poisoned").clone();
            let initial = output_ws_json_from_snapshot(&snap, &output_name);
            if stream
                .write_all(format!("{initial}\n").as_bytes())
                .is_err()
            {
                return false;
            }
            crate::ipc::SubscriptionKind::Output(output_name)
        } else if cmd == "subscribe-workspace" {
            let ws_name = parts.collect::<Vec<_>>().join(" ");
            if ws_name.is_empty() {
                let _ = stream.write_all(b"ERR missing workspace name\n");
                return false;
            }
            // Send initial state for this workspace.
            let snap = snapshot.lock().expect("control snapshot poisoned").clone();
            let initial = single_ws_json_from_snapshot(&snap, &ws_name);
            if stream.write_all(format!("{initial}\n").as_bytes()).is_err() {
                return false;
            }
            crate::ipc::SubscriptionKind::SingleWorkspace(ws_name)
        } else if cmd == "subscribe-modifiers" {
            if !modifiers_supported {
                let _ = stream.write_all(
                    b"ERR subscribe-modifiers requires river_xkb_bindings_v1 v3\n",
                );
                return false;
            }
            let spec = parts.collect::<Vec<_>>().join(" ");
            let triggers = match parse_modifier_subscription(&spec, leaders) {
                Ok(triggers) => triggers,
                Err(error) => {
                    let _ = stream.write_all(format!("ERR {error}\n").as_bytes());
                    return false;
                }
            };
            wake_main_loop = true;
            crate::ipc::SubscriptionKind::Modifiers(triggers)
        } else {
            // Send current full state.
            let ipc_path = std::env::var("XDG_RUNTIME_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|_| PathBuf::from("/tmp"))
                .join("notion-river-workspaces");
            if let Ok(current) = std::fs::read_to_string(&ipc_path)
                && stream.write_all(current.as_bytes()).is_err()
            {
                return false;
            }
            crate::ipc::SubscriptionKind::AllWorkspaces
        };

        // Switch subscriber stream to non-blocking so main-thread IPC updates
        // can never stall the Wayland event loop on a wedged consumer.
        if let Err(e) = stream.set_nonblocking(true) {
            log::warn!("Failed to set subscriber stream non-blocking: {e}");
            return false;
        }
        let is_modifier_sub = matches!(kind, crate::ipc::SubscriptionKind::Modifiers(_));
        subscribers.lock().unwrap().push(Subscriber {
            stream,
            kind,
            last_json: String::new(),
            needs_initial_state: is_modifier_sub,
        });
        if is_modifier_sub {
            log::info!("New modifier subscriber connected");
        } else {
            log::info!("New workspace subscriber connected");
        }
        return wake_main_loop;
    }

    // All other commands: write response directly on the stream.
    let mut stream = stream;
    let _ = stream.set_read_timeout(None);

    match cmd {
        "list-windows" => {
            let snap = snapshot.lock().expect("control snapshot poisoned").clone();
            match serde_json::to_string(&snap.windows) {
                Ok(json) => {
                    let _ = stream.write_all(json.as_bytes());
                    let _ = stream.write_all(b"\n");
                }
                Err(_) => {
                    let _ = stream.write_all(b"ERR serialize\n");
                }
            }
            false
        }
        "list-workspaces" => {
            let snap = snapshot.lock().expect("control snapshot poisoned").clone();
            match serde_json::to_string(&snap.workspaces) {
                Ok(json) => {
                    let _ = stream.write_all(json.as_bytes());
                    let _ = stream.write_all(b"\n");
                }
                Err(_) => {
                    let _ = stream.write_all(b"ERR serialize\n");
                }
            }
            false
        }
        "focus-window" => {
            let Some(id_str) = parts.next() else {
                let _ = stream.write_all(b"ERR missing id\n");
                return false;
            };
            match id_str.parse::<u64>() {
                Ok(id) => {
                    pending
                        .lock()
                        .expect("control pending poisoned")
                        .push(ControlRequest::FocusWindow(id));
                    let _ = stream.write_all(b"OK\n");
                    true
                }
                Err(_) => {
                    let _ = stream.write_all(b"ERR bad id\n");
                    false
                }
            }
        }
        "focus-window-by-identifier" => {
            let Some(identifier) = parts.next() else {
                let _ = stream.write_all(b"ERR missing identifier\n");
                return false;
            };
            pending
                .lock()
                .expect("control pending poisoned")
                .push(ControlRequest::FocusWindowByIdentifier(identifier.to_string()));
            let _ = stream.write_all(b"OK\n");
            true
        }
        "switch-workspace" => {
            let name = parts.collect::<Vec<_>>().join(" ");
            if name.is_empty() {
                let _ = stream.write_all(b"ERR missing name\n");
                return false;
            }
            pending
                .lock()
                .expect("control pending poisoned")
                .push(ControlRequest::SwitchWorkspace(name));
            let _ = stream.write_all(b"OK\n");
            true
        }
        "move-workspace" => {
            let args = parts.collect::<Vec<_>>();
            let Some((output, names)) = args.split_last() else {
                let _ = stream.write_all(b"ERR usage: move-workspace [workspace] <output>\n");
                return false;
            };
            let name = (!names.is_empty()).then(|| names.join(" "));
            let (reply, response) = std::sync::mpsc::channel();
            pending.lock().expect("control pending poisoned")
                .push(ControlRequest::MoveWorkspace {
                    name,
                    output: (*output).to_owned(),
                    reply,
                });
            // This command waits for the actual operation, so wake the main loop
            // now rather than after handle_client returns.
            unsafe { libc::write(notify_fd, b"x".as_ptr() as _, 1) };
            let message = match response.recv_timeout(std::time::Duration::from_secs(3)) {
                Ok(Ok(())) => "OK\n".to_owned(),
                Ok(Err(error)) => format!("ERR {error}\n"),
                Err(_) => "ERR workspace move timed out\n".to_owned(),
            };
            let _ = stream.write_all(message.as_bytes());
            false
        }
        "bind" => {
            // Usage: bind <app_id> <workspace> <frame_index> [WxH]
            let Some(app_id) = parts.next() else {
                let _ =
                    stream.write_all(b"ERR usage: bind <app_id> <workspace> <frame_index> [WxH]\n");
                return false;
            };
            let Some(workspace) = parts.next() else {
                let _ = stream.write_all(b"ERR missing workspace\n");
                return false;
            };
            let Some(frame_str) = parts.next() else {
                let _ = stream.write_all(b"ERR missing frame_index\n");
                return false;
            };
            let frame_index = match frame_str.parse::<usize>() {
                Ok(i) => i,
                Err(_) => {
                    let _ = stream.write_all(b"ERR bad frame_index\n");
                    return false;
                }
            };
            let dimensions = match parts.next() {
                None => None,
                Some(d) => match parse_positive_dimensions(d) {
                    Ok(dims) => Some(dims),
                    Err(err) => {
                        let _ = stream.write_all(format!("ERR {err}\n").as_bytes());
                        return false;
                    }
                },
            };
            pending
                .lock()
                .expect("control pending poisoned")
                .push(ControlRequest::Bind {
                    app_id: app_id.to_string(),
                    workspace: workspace.to_string(),
                    frame_index,
                    dimensions,
                });
            let _ = stream.write_all(b"OK\n");
            true
        }
        "unbind" => {
            let Some(app_id) = parts.next() else {
                let _ = stream.write_all(b"ERR missing app_id\n");
                return false;
            };
            pending
                .lock()
                .expect("control pending poisoned")
                .push(ControlRequest::Unbind(app_id.to_string()));
            let _ = stream.write_all(b"OK\n");
            true
        }
        "set-fixed-dimensions" => {
            // Usage: set-fixed-dimensions <app_id> <width>x<height>
            // Or:    set-fixed-dimensions <app_id> clear
            let Some(app_id) = parts.next() else {
                let _ = stream.write_all(b"ERR missing app_id\n");
                return false;
            };
            let Some(dims_str) = parts.next() else {
                let _ = stream.write_all(b"ERR missing dimensions (WxH or 'clear')\n");
                return false;
            };
            let dims = if dims_str == "clear" {
                None
            } else {
                match parse_positive_dimensions(dims_str) {
                    Ok(dims) => Some(dims),
                    Err(err) => {
                        let _ = stream.write_all(format!("ERR {err}\n").as_bytes());
                        return false;
                    }
                }
            };
            pending
                .lock()
                .expect("control pending poisoned")
                .push(ControlRequest::SetFixedDimensions(app_id.to_string(), dims));
            let _ = stream.write_all(b"OK\n");
            true
        }
        "save-monitors" => {
            pending
                .lock()
                .expect("control pending poisoned")
                .push(ControlRequest::SaveMonitors);
            let _ = stream.write_all(b"OK\n");
            true
        }
        "forget-monitors" => {
            pending
                .lock()
                .expect("control pending poisoned")
                .push(ControlRequest::ForgetMonitors);
            let _ = stream.write_all(b"OK\n");
            true
        }
        "toggle-floating-split" => {
            pending
                .lock()
                .expect("control pending poisoned")
                .push(ControlRequest::ToggleFloatingSplit);
            let _ = stream.write_all(b"OK\n");
            true
        }
        "set-log-level" => {
            // Usage: set-log-level <level>
            // Levels: error, warn, info, debug, trace
            let Some(level_str) = parts.next() else {
                let _ = stream.write_all(b"ERR usage: set-log-level <error|warn|info|debug|trace>\n");
                return false;
            };
            match level_str.to_lowercase().as_str() {
                "error" => log::set_max_level(log::LevelFilter::Error),
                "warn" => log::set_max_level(log::LevelFilter::Warn),
                "info" => log::set_max_level(log::LevelFilter::Info),
                "debug" => log::set_max_level(log::LevelFilter::Debug),
                "trace" => log::set_max_level(log::LevelFilter::Trace),
                _ => {
                    let _ = stream.write_all(b"ERR unknown level, use: error|warn|info|debug|trace\n");
                    return false;
                }
            }
            log::info!("Log level changed to {}", level_str.to_lowercase());
            let _ = stream.write_all(format!("OK {}\n", level_str.to_lowercase()).as_bytes());
            false
        }
        "get-log-level" => {
            let level = log::max_level();
            let _ = stream.write_all(format!("{level}\n").as_bytes());
            false
        }
        _ => {
            let _ = stream.write_all(b"ERR unknown\n");
            false
        }
    }
}

fn parse_positive_dimensions(spec: &str) -> Result<(i32, i32), &'static str> {
    let parts: Vec<&str> = spec.split('x').collect();
    if parts.len() != 2 {
        return Err("bad format, use WxH");
    }
    let (Ok(w), Ok(h)) = (parts[0].parse::<i32>(), parts[1].parse::<i32>()) else {
        return Err("bad dimensions");
    };
    if w <= 0 || h <= 0 {
        return Err("dimensions must be positive");
    }
    Ok((w, h))
}

/// Generate waybar JSON for a single workspace from the control snapshot.
/// Used for initial state when a subscriber connects (before the main thread runs).
fn output_ws_json_from_snapshot(snap: &Snapshot, output_name: &str) -> String {
    let mut parts = Vec::new();
    let mut focused_name = String::new();

    // Determine color for this output based on its index among preferred outputs
    let default_colors: &[&str] = &["#cba6f7", "#94e2d5", "#e5cfa6", "#d68ba8"];
    let mut output_names: Vec<String> = Vec::new();
    for ws in &snap.workspaces {
        let name = ws
            .preferred_output
            .as_deref()
            .unwrap_or("none")
            .to_string();
        if !output_names.contains(&name) {
            output_names.push(name);
        }
    }
    let color_idx = output_names
        .iter()
        .position(|n| n == output_name)
        .unwrap_or(0);
    let color = default_colors[color_idx % default_colors.len()];
    let focused_bg = "#2a2636";

    for ws in &snap.workspaces {
        // Match by preferred_output (stable config value) so hidden workspaces are included.
        let ws_output = ws
            .preferred_output
            .as_deref()
            .or(ws.output.as_deref())
            .unwrap_or("");
        if ws_output != output_name {
            continue;
        }
        if ws.focused {
            focused_name = ws.name.clone();
        }
        let escaped = crate::ipc::escape_pango(&ws.name);
        let ws_text = if ws.focused {
            format!(
                "<span color='{color}' background='{focused_bg}' bgalpha='80%'><b> {escaped} </b></span>",
            )
        } else if ws.visible {
            format!("<span alpha='85%' color='{color}'>{escaped}</span>")
        } else if ws.has_windows {
            format!("<span alpha='60%' color='{color}'>{escaped}</span>")
        } else {
            format!("<span alpha='35%' color='{color}'>{escaped}</span>")
        };
        parts.push(ws_text);
    }

    if parts.is_empty() {
        return serde_json::json!({
            "text": "",
            "tooltip": format!("No workspaces on {output_name}"),
            "class": "empty",
        })
        .to_string();
    }

    let text = parts.join("  ");
    let cls = if focused_name.is_empty() {
        "visible"
    } else {
        "focused"
    };
    serde_json::json!({
        "text": text,
        "tooltip": format!("{output_name}: {focused_name}"),
        "class": cls,
    })
    .to_string()
}

fn single_ws_json_from_snapshot(snap: &Snapshot, name: &str) -> String {
    for ws in &snap.workspaces {
        if ws.name != name {
            continue;
        }
        let cls = if ws.focused {
            "focused"
        } else if ws.visible {
            "visible"
        } else if ws.has_windows {
            "hidden"
        } else {
            "empty"
        };
        let output = ws
            .preferred_output
            .as_deref()
            .or(ws.output.as_deref())
            .unwrap_or("?");
        return serde_json::json!({
            "text": name,
            "tooltip": format!("{name} on {output}"),
            "class": cls,
        })
        .to_string();
    }
    serde_json::json!({
        "text": name,
        "class": "empty",
    })
    .to_string()
}

pub fn build_snapshot(wm: &crate::wm::WindowManager) -> Snapshot {
    let mut windows = Vec::new();
    let focused_ws = wm.workspaces.focused_workspace;
    let focused_frame = wm.workspaces.workspaces[focused_ws.0].focused_frame;
    let focused_floating = wm.focused_floating;
    let gap = wm.config.general.gap as i32;

    // Map window id -> stable River identifier (used by rofi's ext-foreign-
    // toplevel-list window switcher to focus via focus-window-by-identifier).
    let identifiers: std::collections::HashMap<u64, String> = wm
        .windows
        .iter()
        .filter_map(|w| w.identifier.clone().map(|id| (w.id, id)))
        .collect();

    let mut seen_ids = std::collections::HashSet::new();

    for ws in &wm.workspaces.workspaces {
        let ws_name = ws.name.clone();

        // Compute frame geometries from the layout tree
        let area = ws
            .active_output
            .and_then(|oid| wm.workspaces.output(oid))
            .map(|o| o.usable_rect());
        let frame_rects: std::collections::HashMap<crate::layout::FrameId, crate::layout::Rect> =
            if let Some(area) = area {
                ws.root
                    .calculate_layout(area, gap)
                    .into_iter()
                    .collect()
            } else {
                std::collections::HashMap::new()
            };

        for frame_id in ws.root.all_frame_ids() {
            if let Some(frame) = ws.root.find_frame(frame_id) {
                let rect = frame_rects.get(&frame_id);
                for win in &frame.windows {
                    seen_ids.insert(win.window_id);
                    windows.push(WindowInfo {
                        id: win.window_id,
                        workspace: ws_name.clone(),
                        frame_id: frame_id.0,
                        title: win.title.clone(),
                        app_id: win.app_id.clone(),
                        identifier: identifiers.get(&win.window_id).cloned(),
                        focused: focused_floating.is_none()
                            && ws.id == focused_ws
                            && frame_id == focused_frame
                            && frame
                                .active_window()
                                .is_some_and(|w| w.window_id == win.window_id),
                        x: rect.map_or(0, |r| r.x),
                        y: rect.map_or(0, |r| r.y),
                        width: rect.map_or(0, |r| r.width),
                        height: rect.map_or(0, |r| r.height),
                    });
                }
            }
        }
    }

    // Include floating windows (which live outside frame.windows).
    for win in &wm.windows {
        if win.closed || !win.floating || seen_ids.contains(&win.id) {
            continue;
        }
        let ws_name = win
            .frame_id
            .and_then(|fid| {
                wm.workspaces
                    .workspaces
                    .iter()
                    .find(|ws| ws.root.find_frame(fid).is_some())
                    .map(|ws| ws.name.clone())
            })
            .unwrap_or_else(|| "float".to_string());
        windows.push(WindowInfo {
            id: win.id,
            workspace: ws_name,
            frame_id: win.frame_id.map_or(0, |fid| fid.0),
            title: win.title.clone(),
            app_id: win.app_id.clone(),
            identifier: win.identifier.clone(),
            focused: focused_floating == Some(win.id),
            x: win.float_x,
            y: win.float_y,
            width: win.width,
            height: win.height,
        });
    }

    let workspaces = wm
        .workspaces
        .workspaces
        .iter()
        .map(|ws| WorkspaceInfo {
            name: ws.name.clone(),
            output: ws
                .active_output
                .and_then(|oid| wm.workspaces.output(oid))
                .and_then(|o| o.name.clone()),
            preferred_output: ws.preferred_output.first().cloned(),
            focused: ws.id == focused_ws,
            visible: ws.active_output.is_some(),
            has_windows: ws
                .root
                .all_frame_ids()
                .iter()
                .any(|fid| ws.root.find_frame(*fid).is_some_and(|f| !f.is_empty())),
        })
        .collect();

    Snapshot {
        windows,
        workspaces,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::fs::MetadataExt;

    fn move_request(command: &str, expected_name: Option<&str>, result: Result<(), String>) -> String {
        let (mut client, server) = UnixStream::pair().unwrap();
        client.set_read_timeout(Some(std::time::Duration::from_secs(2))).unwrap();
        let mut fds = [0; 2];
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        let read = unsafe { OwnedFd::from_raw_fd(fds[0]) };
        let write = unsafe { OwnedFd::from_raw_fd(fds[1]) };
        let pending = Arc::new(Mutex::new(Vec::new()));
        let queued = Arc::clone(&pending);
        let handler = std::thread::spawn(move || {
            handle_client(server, &queued, &Arc::new(Mutex::new(Snapshot::default())),
                &Arc::new(Mutex::new(Vec::new())), write.as_raw_fd(),
                &Leaders::default(), true);
        });
        client.write_all(format!("{command}\n").as_bytes()).unwrap();
        let mut notify = [0];
        // The handler must wake the main loop *before* waiting for its reply.
        let mut poll = libc::pollfd { fd: read.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        assert_eq!(unsafe { libc::poll(&mut poll, 1, 1000) }, 1);
        assert_eq!(unsafe { libc::read(read.as_raw_fd(), notify.as_mut_ptr() as _, 1) }, 1);
        let requests = std::mem::take(&mut *pending.lock().unwrap());
        assert_eq!(requests.len(), 1);
        let ControlRequest::MoveWorkspace { name, output, reply } = &requests[0] else {
            panic!("expected a workspace move");
        };
        assert_eq!(name.as_deref(), expected_name);
        assert_eq!(output, "laptop");
        reply.send(result).unwrap();
        handler.join().unwrap();
        let mut response = String::new();
        client.read_to_string(&mut response).unwrap();
        response
    }

    #[test]
    fn move_ipc_wakes_main_loop_and_waits_for_result() {
        assert_eq!(move_request("move-workspace term laptop", Some("term"), Ok(())), "OK\n");
        assert_eq!(move_request("move-workspace laptop", None, Ok(())), "OK\n");
        assert_eq!(move_request("move-workspace terminal tools laptop", Some("terminal tools"),
            Err("no connected output matches: laptop".into())),
            "ERR no connected output matches: laptop\n");
    }

    #[test]
    fn refuses_to_replace_live_socket() {
        let path = std::env::temp_dir().join(format!(
            "notion-river-control-test-{}-{}",
            std::process::id(),
            std::thread::current().name().unwrap_or("unnamed")
        ));
        let _ = std::fs::remove_file(&path);
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let inode = std::fs::metadata(&path).unwrap().ino();

        let error = super::bind_listener(&path).unwrap_err();

        assert_eq!(error.kind(), std::io::ErrorKind::AddrInUse);
        assert_eq!(std::fs::metadata(&path).unwrap().ino(), inode);
        drop(listener);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn parse_positive_dimensions_rejects_non_positive_and_malformed() {
        assert_eq!(parse_positive_dimensions("1920x1080"), Ok((1920, 1080)));
        assert!(parse_positive_dimensions("0x1080").is_err());
        assert!(parse_positive_dimensions("-100x200").is_err());
        assert!(parse_positive_dimensions("1920x-1").is_err());
        assert!(parse_positive_dimensions("1920*1080").is_err());
        assert!(parse_positive_dimensions("abc").is_err());
    }

    fn modifier_subscribe(
        command: &str,
        supported: bool,
    ) -> (bool, Arc<Mutex<Vec<Subscriber>>>, String) {
        let (mut client, server) = UnixStream::pair().unwrap();
        client
            .set_read_timeout(Some(std::time::Duration::from_millis(500)))
            .unwrap();
        let subscribers = Arc::new(Mutex::new(Vec::new()));
        let subscribers_thread = Arc::clone(&subscribers);
        let leaders = Leaders::default();
        let handler = std::thread::spawn(move || {
            handle_client(
                server,
                &Arc::new(Mutex::new(Vec::new())),
                &Arc::new(Mutex::new(Snapshot::default())),
                &subscribers_thread,
                -1,
                &leaders,
                supported,
            )
        });
        client.write_all(format!("{command}\n").as_bytes()).unwrap();
        let notified = handler.join().unwrap();
        let mut response = String::new();
        if subscribers.lock().unwrap().is_empty() {
            let _ = client.shutdown(std::net::Shutdown::Write);
            let _ = client.read_to_string(&mut response);
        }
        (notified, subscribers, response)
    }

    #[test]
    fn subscribe_modifiers_registers_filter_and_wakes_main_loop() {
        let (notified, subscribers, response) =
            modifier_subscribe("subscribe-modifiers super,secondary_leader,ctrl", true);
        assert!(notified);
        assert!(response.is_empty());
        let subs = subscribers.lock().unwrap();
        assert_eq!(subs.len(), 1);
        let crate::ipc::SubscriptionKind::Modifiers(triggers) = &subs[0].kind else {
            panic!("expected modifier subscription");
        };
        let pairs: Vec<_> = triggers
            .iter()
            .map(|t| (t.mask, t.role))
            .collect();
        assert_eq!(
            pairs,
            vec![
                (
                    crate::bindings::modifiers::CTRL,
                    crate::modifiers::ModifierRole::None,
                ),
                (
                    crate::bindings::modifiers::MOD1,
                    crate::modifiers::ModifierRole::SecondaryLeader,
                ),
                (
                    crate::bindings::modifiers::MOD4,
                    crate::modifiers::ModifierRole::Leader,
                ),
            ]
        );
    }

    #[test]
    fn subscribe_modifiers_rejects_invalid_names() {
        for command in [
            "subscribe-modifiers",
            "subscribe-modifiers mod2",
            "subscribe-modifiers super,,ctrl",
        ] {
            let (notified, subscribers, response) = modifier_subscribe(command, true);
            assert!(!notified, "{command}");
            assert!(subscribers.lock().unwrap().is_empty(), "{command}");
            assert!(response.starts_with("ERR "), "{command}: {response:?}");
        }
    }

    #[test]
    fn subscribe_modifiers_requires_protocol_v3() {
        let (notified, subscribers, response) =
            modifier_subscribe("subscribe-modifiers leader", false);
        assert!(!notified);
        assert!(subscribers.lock().unwrap().is_empty());
        assert!(response.starts_with("ERR "), "{response:?}");
        assert!(response.contains("v3"), "{response:?}");
    }
}
