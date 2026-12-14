//! App-to-frame bindings: interactive window placement rules.
//!
//! Super+f binds the focused window's app_id to the current frame.
//! Super+Shift+f adds/removes additional frames for the same app_id.
//! New windows with a bound app_id are placed in their bound frame.
//!
//! Multiple frames can be bound to the same app_id (on different workspaces),
//! but only one instance should be visible at a time. When spawning:
//! - If already in a visible bound frame, stay there
//! - If coming from a non-visible state, go to the first-defined bound frame
//!   that is on a visible workspace

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;

use crate::layout::FrameId;
use crate::workspace::{WorkspaceId, WorkspaceManager};

/// Result of looking up a binding target for an app.
pub enum FindTargetResult {
    /// A valid placement target was found (empty bound frame).
    Target(WorkspaceId, FrameId),
    /// The app already has a window in a bound frame — place as additional tab.
    AlreadyPlaced(WorkspaceId, FrameId),
    /// No binding exists or bound frame not found.
    NoBinding,
}

/// A bound location for an app: workspace name + frame index within that workspace.
/// We use workspace name + frame index (not FrameId) because FrameIds change on restart.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BoundLocation {
    pub workspace: String,
    pub frame_index: usize,
    /// Optional fixed dimensions (width, height) for windows in this binding.
    /// When set, propose these dimensions instead of the frame size.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fixed_dimensions: Option<(i32, i32)>,
}

/// All app bindings. Maps app_id → list of bound locations (ordered, first = primary).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AppBindings {
    pub bindings: HashMap<String, Vec<BoundLocation>>,
}

fn bindings_path() -> PathBuf {
    let dir = dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("~/.config"))
        .join("notion-river");
    let _ = std::fs::create_dir_all(&dir);
    dir.join("bindings.json")
}

impl AppBindings {
    pub fn load() -> Self {
        let path = bindings_path();
        match std::fs::read_to_string(&path) {
            Ok(json) => match serde_json::from_str(&json) {
                Ok(bindings) => {
                    log::info!("Loaded app bindings from {}", path.display());
                    bindings
                }
                Err(e) => {
                    log::warn!("Failed to parse bindings: {e}");
                    Self::default()
                }
            },
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self) {
        #[cfg(not(test))]
        self.save_to_path(&bindings_path());
    }

    fn save_to_path(&self, path: &std::path::Path) {
        let tmp = path.with_extension("json.tmp");
        match serde_json::to_string_pretty(self) {
            Ok(json) => {
                if let Err(e) = std::fs::write(&tmp, &json) {
                    log::error!("Failed to write bindings tmp file: {e}");
                } else if let Err(e) = std::fs::rename(&tmp, path) {
                    log::error!("Failed to rename bindings file: {e}");
                    let _ = std::fs::remove_file(&tmp);
                }
            }
            Err(e) => log::error!("Failed to serialize bindings: {e}"),
        }
    }

    /// Toggle binding for an app_id on this frame (matching workspace +
    /// frame_index regardless of `fixed_dimensions` so fixed-size bindings can
    /// be unbound cleanly).
    pub fn toggle_binding(&mut self, app_id: &str, workspace: &str, frame_index: usize) {
        let locations = self.bindings.entry(app_id.to_string()).or_default();
        if let Some(pos) = locations
            .iter()
            .position(|l| l.workspace == workspace && l.frame_index == frame_index)
        {
            locations.remove(pos);
            log::info!(
                "Unbound app '{}' from {} frame #{}",
                app_id,
                workspace,
                frame_index
            );
        } else {
            locations.push(BoundLocation {
                workspace: workspace.to_string(),
                frame_index,
                fixed_dimensions: None,
            });
            log::info!(
                "Bound app '{}' to {} frame #{}",
                app_id,
                workspace,
                frame_index
            );
        }
        if locations.is_empty() {
            self.bindings.remove(app_id);
        }
        self.save();
    }

    /// Clear all bindings for an app except the current frame, preserving any
    /// `fixed_dimensions` already configured on this frame.
    pub fn bind_exclusive(&mut self, app_id: &str, workspace: &str, frame_index: usize) {
        let existing_dims = self.bindings.get(app_id).and_then(|locs| {
            locs.iter()
                .find(|l| l.workspace == workspace && l.frame_index == frame_index)
                .and_then(|l| l.fixed_dimensions)
        });
        let loc = BoundLocation {
            workspace: workspace.to_string(),
            frame_index,
            fixed_dimensions: existing_dims,
        };
        self.bindings.insert(app_id.to_string(), vec![loc]);
        log::info!(
            "Exclusively bound app '{}' to {} frame #{}",
            app_id,
            workspace,
            frame_index
        );
        self.save();
    }

    /// Find locations for an app_id, supporting wildcard prefixes (e.g.
    /// `"steam_app_*"`). Picks the longest matching prefix deterministically.
    pub fn locations_for(&self, app_id: &str) -> Option<&Vec<BoundLocation>> {
        self.find_locations(app_id)
    }

    fn find_locations(&self, app_id: &str) -> Option<&Vec<BoundLocation>> {
        // Exact match first
        if let Some(locs) = self.bindings.get(app_id) {
            return Some(locs);
        }
        // Wildcard prefix match: pick longest prefix deterministically.
        self.bindings
            .iter()
            .filter_map(|(pattern, locs)| {
                let prefix = pattern.strip_suffix('*')?;
                app_id.starts_with(prefix).then_some((prefix.len(), pattern.as_str(), locs))
            })
            .max_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(b.1)))
            .map(|(_, _, locs)| locs)
    }

    /// Result of find_target: either a placement target, the app is already
    /// placed (secondary window), or no valid frame was found.
    pub fn find_target(
        &self,
        app_id: &str,
        workspaces: &WorkspaceManager,
    ) -> FindTargetResult {
        let locations = match self.find_locations(app_id) {
            Some(l) if !l.is_empty() => l,
            _ => return FindTargetResult::NoBinding,
        };

        // First pass: find a bound frame on a visible workspace that doesn't
        // already have this app_id in it
        for loc in locations {
            if let Some(ws) = workspaces
                .workspaces
                .iter()
                .find(|w| w.name == loc.workspace)
                && ws.active_output.is_some()
            {
                let frame_ids = ws.root.all_frame_ids();
                if let Some(&fid) = frame_ids.get(loc.frame_index) {
                    let already_has = ws
                        .root
                        .find_frame(fid)
                        .is_some_and(|f| f.windows.iter().any(|w| w.app_id == app_id));
                    if !already_has {
                        return FindTargetResult::Target(ws.id, fid);
                    }
                }
            }
        }

        // Second pass: check if the app is already placed in a bound frame
        // (visible or not). Return that frame so the new window tabs in.
        for loc in locations {
            if let Some(ws) = workspaces
                .workspaces
                .iter()
                .find(|w| w.name == loc.workspace)
            {
                let frame_ids = ws.root.all_frame_ids();
                if let Some(&fid) = frame_ids.get(loc.frame_index) {
                    let has_app = ws
                        .root
                        .find_frame(fid)
                        .is_some_and(|f| f.windows.iter().any(|w| w.app_id == app_id));
                    if has_app {
                        return FindTargetResult::AlreadyPlaced(ws.id, fid);
                    }
                }
            }
        }

        for loc in locations {
            if let Some(ws) = workspaces
                .workspaces
                .iter()
                .find(|w| w.name == loc.workspace)
            {
                let frame_ids = ws.root.all_frame_ids();
                if let Some(&fid) = frame_ids.get(loc.frame_index) {
                    return FindTargetResult::Target(ws.id, fid);
                }
            }
        }

        FindTargetResult::NoBinding
    }

    /// Get the frame index of a FrameId within a workspace.
    pub fn frame_index(
        workspaces: &WorkspaceManager,
        ws_id: WorkspaceId,
        frame_id: FrameId,
    ) -> Option<usize> {
        let ws = workspaces.workspaces.get(ws_id.0)?;
        ws.root
            .all_frame_ids()
            .iter()
            .position(|id| *id == frame_id)
    }

    /// Check if this app_id is bound to the specific frame location.
    pub fn is_app_bound_at(&self, app_id: &str, workspace: &str, frame_index: usize) -> bool {
        self.find_locations(app_id).is_some_and(|locs| {
            locs.iter()
                .any(|l| l.workspace == workspace && l.frame_index == frame_index)
        })
    }

    /// Get fixed dimensions for a window at this frame, if any binding specifies them.
    pub fn fixed_dimensions_for(
        &self,
        app_id: &str,
        workspace: &str,
        frame_index: usize,
    ) -> Option<(i32, i32)> {
        let locs = self.find_locations(app_id)?;
        locs.iter()
            .find(|l| l.workspace == workspace && l.frame_index == frame_index)
            .and_then(|l| l.fixed_dimensions)
    }

    /// Set fixed dimensions for an app binding at the given location.
    pub fn set_fixed_dimensions(
        &mut self,
        app_id: &str,
        workspace: &str,
        frame_index: usize,
        dims: Option<(i32, i32)>,
    ) {
        if let Some(locs) = self.bindings.get_mut(app_id) {
            for loc in locs.iter_mut() {
                if loc.workspace == workspace && loc.frame_index == frame_index {
                    loc.fixed_dimensions = dims;
                    log::info!(
                        "Set fixed dimensions {:?} for '{}' on {} frame #{}",
                        dims,
                        app_id,
                        workspace,
                        frame_index
                    );
                }
            }
        }
        self.save();
    }

    /// Get the app_id bound to a specific frame location, if any.
    #[allow(dead_code)]
    pub fn app_at(&self, workspace: &str, frame_index: usize) -> Option<&str> {
        for (app_id, locs) in &self.bindings {
            if locs
                .iter()
                .any(|l| l.workspace == workspace && l.frame_index == frame_index)
            {
                return Some(app_id);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggle_binding_unbinds_location_with_fixed_dimensions() {
        let mut ab = AppBindings::default();
        ab.bindings.insert(
            "steam_app_123".into(),
            vec![BoundLocation {
                workspace: "steam-games".into(),
                frame_index: 0,
                fixed_dimensions: Some((1920, 1080)),
            }],
        );

        ab.toggle_binding("steam_app_123", "steam-games", 0);
        assert!(!ab.bindings.contains_key("steam_app_123"));
    }

    #[test]
    fn bind_exclusive_preserves_existing_fixed_dimensions() {
        let mut ab = AppBindings::default();
        ab.bindings.insert(
            "game".into(),
            vec![
                BoundLocation {
                    workspace: "main".into(),
                    frame_index: 0,
                    fixed_dimensions: None,
                },
                BoundLocation {
                    workspace: "steam-games".into(),
                    frame_index: 1,
                    fixed_dimensions: Some((1280, 720)),
                },
            ],
        );

        ab.bind_exclusive("game", "steam-games", 1);
        let locs = ab.bindings.get("game").unwrap();
        assert_eq!(locs.len(), 1);
        assert_eq!(locs[0].workspace, "steam-games");
        assert_eq!(locs[0].frame_index, 1);
        assert_eq!(locs[0].fixed_dimensions, Some((1280, 720)));
    }

    #[test]
    fn wildcard_matching_picks_longest_prefix_deterministically() {
        let mut ab = AppBindings::default();
        ab.bindings.insert(
            "steam_*".into(),
            vec![BoundLocation {
                workspace: "utility".into(),
                frame_index: 0,
                fixed_dimensions: None,
            }],
        );
        ab.bindings.insert(
            "steam_app_*".into(),
            vec![BoundLocation {
                workspace: "steam-games".into(),
                frame_index: 0,
                fixed_dimensions: Some((1920, 1080)),
            }],
        );

        let locs = ab.locations_for("steam_app_42").unwrap();
        assert_eq!(locs[0].workspace, "steam-games");
        assert_eq!(locs[0].fixed_dimensions, Some((1920, 1080)));
    }

    #[test]
    fn save_to_path_writes_atomically() {
        let path = std::env::temp_dir().join(format!(
            "notion-river-bindings-test-{}.json",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        let mut ab = AppBindings::default();
        ab.bindings.insert(
            "foot".into(),
            vec![BoundLocation {
                workspace: "term".into(),
                frame_index: 0,
                fixed_dimensions: None,
            }],
        );
        ab.save_to_path(&path);
        let parsed: AppBindings =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(parsed.bindings["foot"][0].workspace, "term");
        let _ = std::fs::remove_file(&path);
    }
}
