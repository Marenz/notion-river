//! IPC: write workspace state for waybar.
//!
//! Writes JSON to $XDG_RUNTIME_DIR/notion-river-workspaces on every state change,
//! and streams updates to connected subscribers via the control socket.

use std::io::Write;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crate::config::AppearanceConfig;
use crate::modifiers::{ModifierTrigger, modifier_state_events, modifier_transitions};
use crate::workspace::WorkspaceManager;

fn ipc_path() -> PathBuf {
    std::env::var("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/tmp"))
        .join("notion-river-workspaces")
}

/// Escape text for Pango XML markup.
pub(crate) fn escape_pango(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

/// What a subscriber wants to receive.
pub enum SubscriptionKind {
    /// All workspaces as a single Pango-markup widget.
    AllWorkspaces,
    /// A single named workspace with class-based styling.
    SingleWorkspace(String),
    /// All workspaces on a specific output as Pango-markup widget.
    Output(String),
    /// Modifier press/release events matching the requested triggers.
    Modifiers(Vec<ModifierTrigger>),
}

/// A connected subscriber.
pub struct Subscriber {
    pub stream: UnixStream,
    pub kind: SubscriptionKind,
    /// Last JSON sent to this subscriber (for dedup).
    pub last_json: String,
    /// Modifier subscribers receive one current-state line per trigger first.
    pub needs_initial_state: bool,
}

/// Union of the modifier masks requested by connected modifier subscribers.
pub fn desired_modifier_watch(subscribers: &[Subscriber]) -> u32 {
    subscribers
        .iter()
        .filter_map(|sub| match &sub.kind {
            SubscriptionKind::Modifiers(triggers) => {
                Some(triggers.iter().fold(0u32, |mask, t| mask | t.mask))
            }
            _ => None,
        })
        .fold(0u32, |a, b| a | b)
}

fn send_modifier_events(sub: &mut Subscriber, events: &[crate::modifiers::ModifierEvent]) -> bool {
    for event in events {
        let Ok(json) = serde_json::to_string(event) else {
            continue;
        };
        if let Err(e) = sub.stream.write_all(format!("{json}\n").as_bytes()) {
            log::debug!("Dropping modifier IPC subscriber after write error: {e}");
            return false;
        }
    }
    true
}

/// IPC state.
pub struct IpcState {
    path: PathBuf,
    last_json: String,
    /// Full state key including visibility so per-workspace and per-output
    /// subscribers are notified even when `workspace_json` is unchanged.
    last_state_key: String,
    /// Connected subscribers that receive workspace JSON on every change.
    pub subscribers: Arc<Mutex<Vec<Subscriber>>>,
}

impl std::fmt::Debug for IpcState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IpcState")
            .field("path", &self.path)
            .field("last_json", &self.last_json)
            .field("subscribers", &"[...]")
            .finish()
    }
}

fn workspace_state_key(workspaces: &WorkspaceManager) -> String {
    let mut key = format!("f={};", workspaces.focused_workspace.0);
    for ws in &workspaces.workspaces {
        let vis = ws.active_output.map_or(0u64, |o| o.0 + 1);
        let has_windows = ws
            .root
            .all_frame_ids()
            .iter()
            .any(|fid| ws.root.find_frame(*fid).is_some_and(|f| !f.is_empty()));
        key.push_str(&format!(
            "{}:{}:{}:{};",
            ws.name,
            ws.preferred_output
                .first()
                .map(String::as_str)
                .unwrap_or(""),
            vis,
            u8::from(has_windows)
        ));
    }
    key
}

impl IpcState {
    pub fn new() -> Self {
        Self {
            path: ipc_path(),
            last_json: String::new(),
            last_state_key: String::new(),
            subscribers: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// Write workspace state if changed. Also notifies subscribers without ever
    /// blocking the main WM event loop.
    pub fn update(&mut self, workspaces: &WorkspaceManager, appearance: &AppearanceConfig) {
        let all_json = workspace_json(workspaces, appearance);
        let state_key = workspace_state_key(workspaces);
        let json_changed = all_json != self.last_json;
        let state_changed = state_key != self.last_state_key;
        if !json_changed && !state_changed {
            return;
        }
        self.last_state_key = state_key;
        if json_changed {
            self.last_json = all_json.clone();
            let tmp = self.path.with_extension("tmp");
            if std::fs::write(&tmp, format!("{all_json}\n")).is_ok() {
                let _ = std::fs::rename(&tmp, &self.path);
            }
        }

        // Notify subscribers, removing any with broken or stalled connections.
        // Streams are non-blocking so a wedged reader can never freeze River.
        let mut subs = self.subscribers.lock().unwrap();
        subs.retain_mut(|sub| {
            let json = match &sub.kind {
                SubscriptionKind::AllWorkspaces => all_json.clone(),
                SubscriptionKind::SingleWorkspace(name) => single_workspace_json(workspaces, name),
                SubscriptionKind::Output(output) => {
                    output_workspaces_json(workspaces, output, appearance)
                }
                SubscriptionKind::Modifiers(_) => return true,
            };
            // Only send if this subscriber's output actually changed.
            if json == sub.last_json {
                return true; // keep, but skip write
            }
            sub.last_json = json.clone();
            let line = format!("{json}\n");
            match sub.stream.write_all(line.as_bytes()) {
                Ok(()) => true,
                Err(e) => {
                    log::debug!("Dropping IPC subscriber after write error: {e}");
                    false
                }
            }
        });
    }

    /// Send one current-state line per requested trigger to newly connected
    /// modifier subscribers. `mask` must already be zeroed while locked.
    pub fn flush_modifier_initial_states(&self, mask: u32) {
        let mut subs = self.subscribers.lock().unwrap();
        subs.retain_mut(|sub| {
            if !sub.needs_initial_state {
                return true;
            }
            let events = match &sub.kind {
                SubscriptionKind::Modifiers(triggers) => modifier_state_events(mask, triggers),
                _ => return true,
            };
            if !send_modifier_events(sub, &events) {
                return false;
            }
            sub.needs_initial_state = false;
            true
        });
    }

    /// Send modifier transitions to matching modifier subscribers.
    pub fn notify_modifiers(&self, old: u32, new: u32) {
        let mut subs = self.subscribers.lock().unwrap();
        subs.retain_mut(|sub| {
            let needs_initial = sub.needs_initial_state;
            let events = {
                let SubscriptionKind::Modifiers(triggers) = &sub.kind else {
                    return true;
                };
                let mut events = Vec::new();
                if needs_initial {
                    events.extend(modifier_state_events(old, triggers));
                }
                events.extend(modifier_transitions(old, new, triggers));
                events
            };
            if !send_modifier_events(sub, &events) {
                return false;
            }
            if needs_initial {
                sub.needs_initial_state = false;
            }
            true
        });
    }
}

/// Generate waybar JSON for a single workspace.
/// Returns JSON with `text` = workspace name and `class` = focused|visible|hidden|empty.
pub fn single_workspace_json(workspaces: &WorkspaceManager, name: &str) -> String {
    for ws in &workspaces.workspaces {
        if ws.name != name {
            continue;
        }
        let is_focused = ws.id == workspaces.focused_workspace;
        let is_visible = ws.active_output.is_some();
        let has_windows = ws
            .root
            .all_frame_ids()
            .iter()
            .any(|fid| ws.root.find_frame(*fid).is_some_and(|f| !f.is_empty()));

        let cls = if is_focused {
            "focused"
        } else if is_visible {
            "visible"
        } else if has_windows {
            "hidden"
        } else {
            "empty"
        };

        let output = ws
            .preferred_output
            .first()
            .map(|s| s.as_str())
            .unwrap_or("?");

        return serde_json::json!({
            "text": name,
            "tooltip": format!("{name} on {output}"),
            "class": cls,
        })
        .to_string();
    }
    // Workspace not found
    serde_json::json!({
        "text": name,
        "class": "empty",
    })
    .to_string()
}

/// Generate waybar JSON for all workspaces on a specific output.
/// Returns Pango markup text with workspace names styled by state, suitable for
/// a single waybar custom module per output.
pub fn output_workspaces_json(
    workspaces: &WorkspaceManager,
    output_name: &str,
    appearance: &AppearanceConfig,
) -> String {
    let monitor_colors: Vec<&str> = if appearance.monitor_colors.is_empty() {
        DEFAULT_MONITOR_COLORS.to_vec()
    } else {
        appearance
            .monitor_colors
            .iter()
            .map(|s| s.as_str())
            .collect()
    };

    // Find the color index for this output
    let mut output_names: Vec<String> = Vec::new();
    for ws in &workspaces.workspaces {
        let name = ws
            .preferred_output
            .first()
            .cloned()
            .unwrap_or_else(|| "none".to_string());
        if !output_names.contains(&name) {
            output_names.push(name);
        }
    }
    let color_idx = output_names
        .iter()
        .position(|n| n == output_name)
        .unwrap_or(0);
    let color = monitor_colors[color_idx % monitor_colors.len()];
    let focused_bg = &appearance.waybar_focused_bg;

    let mut parts = Vec::new();
    let mut focused_name = String::new();
    for ws in &workspaces.workspaces {
        let ws_output = ws
            .preferred_output
            .first()
            .map(|s| s.as_str())
            .unwrap_or("none");
        if ws_output != output_name {
            continue;
        }

        let is_focused = ws.id == workspaces.focused_workspace;
        let is_visible = ws.active_output.is_some();
        let has_windows = ws
            .root
            .all_frame_ids()
            .iter()
            .any(|fid| ws.root.find_frame(*fid).is_some_and(|f| !f.is_empty()));

        if is_focused {
            focused_name = ws.name.clone();
        }

        let escaped = escape_pango(&ws.name);
        let ws_text = if is_focused {
            format!(
                "<span color='{color}' background='{focused_bg}' bgalpha='80%'><b> {escaped} </b></span>",
            )
        } else if is_visible {
            format!("<span alpha='85%' color='{color}'>{escaped}</span>")
        } else if has_windows {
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

/// Fallback monitor colors if none configured.
const DEFAULT_MONITOR_COLORS: &[&str] = &["#b4a0e5", "#a6c9a1", "#e5cfa6", "#d68ba8"];

/// Generate waybar JSON grouped by monitor with Pango markup.
pub fn workspace_json(workspaces: &WorkspaceManager, appearance: &AppearanceConfig) -> String {
    // Collect outputs in order
    let mut output_names: Vec<String> = Vec::new();
    for ws in &workspaces.workspaces {
        let name = ws
            .preferred_output
            .first()
            .cloned()
            .unwrap_or_else(|| "none".to_string());
        if !output_names.contains(&name) {
            output_names.push(name);
        }
    }

    let mut groups = Vec::new();

    let monitor_colors: Vec<&str> = if appearance.monitor_colors.is_empty() {
        DEFAULT_MONITOR_COLORS.to_vec()
    } else {
        appearance
            .monitor_colors
            .iter()
            .map(|s| s.as_str())
            .collect()
    };
    let focused_bg = &appearance.waybar_focused_bg;

    for (i, output_name) in output_names.iter().enumerate() {
        let color = monitor_colors[i % monitor_colors.len()];

        let mut parts = Vec::new();
        for ws in &workspaces.workspaces {
            let ws_output = ws
                .preferred_output
                .first()
                .map(|s| s.as_str())
                .unwrap_or("none");
            if ws_output != output_name {
                continue;
            }

            let is_focused = ws.id == workspaces.focused_workspace;
            let has_windows = ws
                .root
                .all_frame_ids()
                .iter()
                .any(|fid| ws.root.find_frame(*fid).is_some_and(|f| !f.is_empty()));

            let escaped = escape_pango(&ws.name);
            let ws_text = if is_focused {
                format!(
                    "<span color='{color}' background='{focused_bg}' bgalpha='80%'><b> {escaped} </b></span>",
                )
            } else if has_windows {
                format!("<span alpha='70%' color='{color}'>{escaped}</span>")
            } else {
                format!("<span alpha='35%' color='{color}'>{escaped}</span>")
            };

            let marker = if is_focused {
                String::new() // no marker needed, the box highlights it
            } else if has_windows {
                format!("<span alpha='70%' color='{color}'>○ </span>")
            } else {
                format!("<span alpha='35%' color='{color}'>· </span>")
            };

            parts.push(format!("{marker}{ws_text}"));
        }

        let group_text = parts.join("  ");
        groups.push(group_text);
    }

    let text = groups.join("  ");
    let focused_name = workspaces
        .workspaces
        .get(workspaces.focused_workspace.0)
        .map(|ws| ws.name.as_str())
        .unwrap_or("");

    serde_json::json!({
        "text": text,
        "tooltip": format!("Focused: {focused_name}"),
        "class": "workspaces",
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bindings::modifiers;
    use crate::modifiers::ModifierRole;
    use std::io::{BufRead, BufReader, Read};

    fn trigger(mask: u32, role: ModifierRole) -> ModifierTrigger {
        ModifierTrigger { mask, role }
    }

    #[test]
    fn notify_modifiers_filters_subscribers_and_drops_broken_ones() {
        let (mut client1, server1) = UnixStream::pair().unwrap();
        let (mut client2, server2) = UnixStream::pair().unwrap();
        server1.set_nonblocking(true).unwrap();
        server2.set_nonblocking(true).unwrap();
        client2.set_nonblocking(true).unwrap();
        let ipc = IpcState {
            path: PathBuf::from("/tmp/unused"),
            last_json: String::new(),
            last_state_key: String::new(),
            subscribers: Arc::new(Mutex::new(vec![
                Subscriber {
                    stream: server1,
                    kind: SubscriptionKind::Modifiers(vec![trigger(
                        modifiers::MOD4,
                        ModifierRole::Leader,
                    )]),
                    last_json: String::new(),
                    needs_initial_state: false,
                },
                Subscriber {
                    stream: server2,
                    kind: SubscriptionKind::Modifiers(vec![trigger(
                        modifiers::CTRL,
                        ModifierRole::None,
                    )]),
                    last_json: String::new(),
                    needs_initial_state: false,
                },
            ])),
        };

        ipc.notify_modifiers(0, modifiers::MOD4);
        let mut reader1 = BufReader::new(&mut client1);
        let mut line = String::new();
        reader1.read_line(&mut line).unwrap();
        let value: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(value["state"], "pressed");
        assert_eq!(value["type"], "leader");
        assert_eq!(value["key"], "super");

        let mut buf = [0u8; 1];
        assert_eq!(
            client2.read(&mut buf).unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );

        drop(client1);
        ipc.notify_modifiers(modifiers::MOD4, 0);
        assert_eq!(ipc.subscribers.lock().unwrap().len(), 1);
    }

    fn make_subscriber(stream: UnixStream, kind: SubscriptionKind) -> Subscriber {
        let needs_initial_state = matches!(kind, SubscriptionKind::Modifiers(_));
        Subscriber {
            stream,
            kind,
            last_json: String::new(),
            needs_initial_state,
        }
    }

    #[test]
    fn desired_modifier_watch_unions_and_shrinks_with_subscribers() {
        assert_eq!(desired_modifier_watch(&[]), 0);
        let (client1, server1) = UnixStream::pair().unwrap();
        let (client2, server2) = UnixStream::pair().unwrap();
        let (client3, server3) = UnixStream::pair().unwrap();
        let mut subs = vec![
            make_subscriber(
                server1,
                SubscriptionKind::Modifiers(vec![trigger(modifiers::MOD4, ModifierRole::Leader)]),
            ),
            make_subscriber(
                server2,
                SubscriptionKind::Modifiers(vec![
                    trigger(modifiers::CTRL, ModifierRole::None),
                    trigger(modifiers::MOD1, ModifierRole::SecondaryLeader),
                ]),
            ),
            make_subscriber(server3, SubscriptionKind::AllWorkspaces),
        ];
        assert_eq!(
            desired_modifier_watch(&subs),
            modifiers::MOD4 | modifiers::CTRL | modifiers::MOD1
        );

        subs.remove(0);
        assert_eq!(
            desired_modifier_watch(&subs),
            modifiers::CTRL | modifiers::MOD1
        );
        subs.retain(|s| !matches!(s.kind, SubscriptionKind::Modifiers(_)));
        assert_eq!(desired_modifier_watch(&subs), 0);

        drop((client1, client2, client3));
    }

    #[test]
    fn initial_modifier_state_is_sent_before_transitions() {
        let (mut client, server) = UnixStream::pair().unwrap();
        server.set_nonblocking(true).unwrap();
        let ipc = IpcState {
            path: PathBuf::from("/tmp/unused"),
            last_json: String::new(),
            last_state_key: String::new(),
            subscribers: Arc::new(Mutex::new(vec![make_subscriber(
                server,
                SubscriptionKind::Modifiers(vec![
                    trigger(modifiers::MOD4, ModifierRole::Leader),
                    trigger(modifiers::CTRL, ModifierRole::None),
                ]),
            )])),
        };

        ipc.flush_modifier_initial_states(modifiers::MOD4);
        let mut reader = BufReader::new(&mut client);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let value: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(value["state"], "pressed");
        assert_eq!(value["key"], "super");
        line.clear();
        reader.read_line(&mut line).unwrap();
        let value: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(value["state"], "released");
        assert_eq!(value["key"], "ctrl");

        // A new subscriber gets its initial state before any live transition.
        let (mut client2, server2) = UnixStream::pair().unwrap();
        server2.set_nonblocking(true).unwrap();
        ipc.subscribers.lock().unwrap().push(make_subscriber(
            server2,
            SubscriptionKind::Modifiers(vec![trigger(modifiers::MOD4, ModifierRole::Leader)]),
        ));
        ipc.notify_modifiers(0, modifiers::MOD4);
        let mut reader2 = BufReader::new(&mut client2);
        line.clear();
        reader2.read_line(&mut line).unwrap();
        let value: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(value["state"], "released");
        line.clear();
        reader2.read_line(&mut line).unwrap();
        let value: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(value["state"], "pressed");
    }
}
