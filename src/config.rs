use serde::Deserialize;
use std::collections::HashMap;
use std::path::PathBuf;

/// Default keybinding profile name when unset in config.
pub const DEFAULT_PROFILE: &str = "i3_neo";

/// Top-level configuration, loaded from TOML.
#[derive(Debug, Deserialize)]
#[serde(default)]
pub struct Config {
    /// General settings.
    pub general: GeneralConfig,

    /// Binding profile and leader modifier settings (`[bindings]`).
    pub bindings: BindingsConfig,

    /// Commands for spawning external programs.
    pub commands: CommandsConfig,

    /// Workspace definitions.
    pub workspaces: Vec<WorkspaceConfig>,

    /// Window placement rules (like Notion's winprops).
    #[serde(default)]
    #[allow(dead_code)]
    pub winprops: Vec<WinProp>,

    /// Named keybinding profiles. "i3_neo" and "notion" are built-in defaults.
    #[serde(default)]
    pub profiles: HashMap<String, ProfileConfig>,

    /// Legacy top-level fallback for `[bindings].active_profile`.
    #[serde(rename = "active_profile")]
    legacy_active_profile: Option<String>,

    /// Legacy top-level fallback for `[bindings].leader`.
    #[serde(rename = "leader")]
    legacy_leader: Option<String>,

    /// Legacy top-level fallback for `[bindings].secondary_leader`.
    #[serde(rename = "secondary_leader")]
    legacy_secondary_leader: Option<String>,

    /// Bindings added on top of the active profile (built-in or custom).
    /// An entry with the same modifiers and key replaces the profile's binding.
    #[serde(default)]
    pub extra_bindings: Vec<BindingConfig>,

    /// Appearance settings.
    pub appearance: AppearanceConfig,
}

/// Keybinding and pointer-binding settings (`[bindings]` section).
///
/// Fields are optional so omitted keys fall back to legacy top-level keys
/// (`active_profile`, `leader`, `secondary_leader`) and then to built-in
/// defaults. Read effective values via [`Config::active_profile`],
/// [`Config::leader`], and [`Config::secondary_leader`].
#[derive(Debug, Deserialize, Default)]
#[serde(default)]
pub struct BindingsConfig {
    /// Which keybinding profile to use ("i3_neo", "notion", or a custom profile).
    pub active_profile: Option<String>,

    /// Modifier(s) that the `leader` placeholder in binding modifiers stands
    /// for, e.g. "super" or "alt" (or a combination like "ctrl+alt"). The
    /// built-in profiles use it for every primary binding, and the move/resize
    /// pointer bindings follow it.
    pub leader: Option<String>,

    /// Modifier(s) that the `secondary_leader` placeholder stands for. The
    /// built-in i3_neo profile uses it for its second workspace bank.
    pub secondary_leader: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(default)]
pub struct GeneralConfig {
    /// Use physical key positions (layout index 0) instead of logical keysyms.
    /// This makes keybindings work identically across keyboard layouts.
    pub physical_keys: bool,

    /// XKB layout index to use when physical_keys is true.
    /// 0 = first layout (usually the base layout like "de" or "us").
    pub physical_layout_index: u32,

    /// Focus follows mouse pointer into frames.
    pub focus_follows_mouse: bool,

    /// Warp cursor to focused frame on keyboard focus change.
    pub cursor_follows_focus: bool,

    /// Default split ratio for new splits.
    pub default_split_ratio: f32,

    /// Gap between frames in pixels.
    pub gap: u32,

    /// Border width in pixels.
    pub border_width: u32,
}

#[derive(Debug, Deserialize)]
#[serde(default)]
pub struct CommandsConfig {
    pub terminal: String,
    pub launcher: Vec<String>,

    /// Deprecated: the separate window switcher was removed, since `launcher`
    /// (Super+o) already shows one combined window+app menu. Kept only so
    /// old configs with a `window_switcher = [...]` line still parse.
    #[serde(default)]
    #[allow(dead_code)]
    pub window_switcher: Vec<String>,
}

/// Output specifier for workspace assignment.
///
/// Supports semantic names with fallback chains:
/// - `"center"` — the most centered monitor
/// - `"portrait"` — a monitor in portrait orientation (height > width)
/// - `"laptop"` — the built-in display (eDP-*)
/// - `"X,Y"` — exact logical position (e.g. `"0,0"`)
/// - `"DP-3"` — connector name (legacy fallback)
///
/// In TOML, can be a single string or an array for fallback:
/// ```toml
/// output = "center"
/// output = ["portrait", "laptop"]
/// ```
#[derive(Debug, Clone)]
pub enum OutputSpec {
    Fallback(Vec<String>),
    Single(String),
}

impl OutputSpec {
    /// Return the ordered list of matchers to try.
    pub fn matchers(&self) -> Vec<&str> {
        match self {
            OutputSpec::Single(s) => vec![s.as_str()],
            OutputSpec::Fallback(v) => v.iter().map(|s| s.as_str()).collect(),
        }
    }
}

impl<'de> serde::Deserialize<'de> for OutputSpec {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct Visitor;

        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = OutputSpec;

            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a string or array of strings")
            }

            fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<OutputSpec, E> {
                Ok(OutputSpec::Single(value.to_owned()))
            }

            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<OutputSpec, A::Error> {
                let mut values = Vec::new();
                while let Some(value) = seq.next_element::<String>()? {
                    values.push(value);
                }
                Ok(OutputSpec::Fallback(values))
            }
        }

        deserializer.deserialize_any(Visitor)
    }
}

#[derive(Debug, Deserialize)]
pub struct WorkspaceConfig {
    pub name: String,
    /// Which output this workspace is assigned to. Accepts semantic names
    /// ("primary", "portrait", "laptop"), positions ("X,Y"), connector names,
    /// or a fallback array: `["portrait", "laptop"]`.
    pub output: Option<OutputSpec>,
    /// Initial layout: "hsplit" or "vsplit". Default is a single frame.
    #[serde(default)]
    pub initial_layout: Option<String>,
}

/// A window placement rule, like Notion's winprops.
/// Routes windows matching a pattern to a specific named frame or workspace.
#[derive(Debug, Deserialize)]
#[allow(dead_code)]
pub struct WinProp {
    /// Regex pattern matched against app_id.
    pub app_id: Option<String>,
    /// Regex pattern matched against window title.
    pub title: Option<String>,
    /// Target workspace name.
    pub workspace: Option<String>,
    /// Target named frame within the workspace.
    pub frame: Option<String>,
    /// Force floating.
    #[serde(default)]
    pub floating: bool,
}

/// A keybinding profile (a complete set of bindings).
#[derive(Debug, Deserialize, Default)]
#[serde(default)]
pub struct ProfileConfig {
    pub bindings: Vec<BindingConfig>,
    pub resize_bindings: Vec<BindingConfig>,
}

#[derive(Debug, Deserialize, Clone)]
pub struct BindingConfig {
    /// Modifier keys: "super", "alt", "shift", "ctrl" (combined with +), plus
    /// the placeholders "leader" and "secondary_leader" (see `Config::leader`).
    pub modifiers: String,
    /// Key name (xkb keysym name, e.g. "space", "1", "Return").
    pub key: String,
    /// Action to perform.
    pub action: String,
    /// Arguments for the action.
    #[serde(default)]
    pub args: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(default)]
pub struct AppearanceConfig {
    // ── Window border colors (sent to River) ──
    /// Active frame border color (hex).
    pub active_border: String,
    /// Inactive frame border color (hex).
    pub inactive_border: String,
    /// Empty frame border color (hex).
    pub empty_border: String,
    /// Urgent frame border color (hex).
    pub urgent_border: String,

    // ── Tab bar colors ──
    /// Active tab background in unfocused frame (hex).
    pub tab_active: String,
    /// Active tab background in focused frame (hex).
    pub tab_focused_active: String,
    /// Inactive tab background (hex).
    pub tab_inactive: String,
    /// Separator between tabs (hex).
    pub tab_separator: String,
    /// Active tab underline in focused frame (hex).
    pub tab_underline_focused: String,
    /// Active tab underline in unfocused frame (hex).
    pub tab_underline_unfocused: String,
    /// Focused active tab gradient start color (hex, left side). Empty to disable gradient.
    pub tab_gradient_start: String,
    /// Focused active tab gradient end color (hex, right side). Empty to disable gradient.
    pub tab_gradient_end: String,
    /// Unfocused active tab gradient start color (hex, left side). Empty to disable gradient.
    pub tab_active_gradient_start: String,
    /// Unfocused active tab gradient end color (hex, right side). Empty to disable gradient.
    pub tab_active_gradient_end: String,
    /// Inactive tab gradient start color (hex, left side). Empty to disable gradient.
    pub tab_inactive_gradient_start: String,
    /// Inactive tab gradient end color (hex, right side). Empty to disable gradient.
    pub tab_inactive_gradient_end: String,
    /// Active tab text color (hex).
    pub tab_text_active: String,
    /// Inactive tab text color (hex).
    pub tab_text_inactive: String,

    // ── Empty frame indicator colors ──
    /// Focused empty frame border (hex).
    pub empty_focused: String,
    /// Unfocused empty frame border (hex).
    pub empty_unfocused: String,

    // ── Resize highlight ──
    /// Color for the resize boundary highlight (hex with alpha, e.g. "#cba6f780").
    pub resize_highlight: String,

    // ── Waybar workspace colors (per-monitor) ──
    /// Colors for workspace indicators per monitor (hex, up to 4).
    pub monitor_colors: Vec<String>,
    /// Background color for focused workspace in waybar (hex).
    pub waybar_focused_bg: String,
}

/// Pre-parsed ARGB8888 colors for use in pixel rendering.
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct Colors {
    pub tab_active: u32,
    pub tab_focused_active: u32,
    pub tab_inactive: u32,
    pub tab_separator: u32,
    pub tab_underline_focused: u32,
    pub tab_underline_unfocused: u32,
    pub tab_gradient_start: Option<u32>,
    pub tab_gradient_end: Option<u32>,
    pub tab_active_gradient_start: Option<u32>,
    pub tab_active_gradient_end: Option<u32>,
    pub tab_inactive_gradient_start: Option<u32>,
    pub tab_inactive_gradient_end: Option<u32>,
    pub tab_text_active: u32,
    pub tab_text_inactive: u32,
    pub empty_focused: u32,
    pub empty_unfocused: u32,
}

/// Parse a hex color string (#RRGGBB or #RRGGBBAA) to ARGB8888 u32.
pub fn hex_to_argb(hex: &str) -> u32 {
    let hex = hex.trim_start_matches('#');
    match hex.len() {
        6 => {
            let v = u32::from_str_radix(hex, 16).unwrap_or(0x333333);
            0xFF000000 | v
        }
        8 => match u32::from_str_radix(hex, 16) {
            Ok(v) => {
                // Input is RRGGBBAA, convert to AARRGGBB
                let r = (v >> 24) & 0xFF;
                let g = (v >> 16) & 0xFF;
                let b = (v >> 8) & 0xFF;
                let a = v & 0xFF;
                (a << 24) | (r << 16) | (g << 8) | b
            }
            Err(_) => 0xFF333333,
        },
        _ => 0xFF333333,
    }
}

impl AppearanceConfig {
    /// Parse all hex color strings into ARGB8888 values.
    pub fn colors(&self) -> Colors {
        Colors {
            tab_active: hex_to_argb(&self.tab_active),
            tab_focused_active: hex_to_argb(&self.tab_focused_active),
            tab_inactive: hex_to_argb(&self.tab_inactive),
            tab_gradient_start: if self.tab_gradient_start.is_empty() {
                None
            } else {
                Some(hex_to_argb(&self.tab_gradient_start))
            },
            tab_gradient_end: if self.tab_gradient_end.is_empty() {
                None
            } else {
                Some(hex_to_argb(&self.tab_gradient_end))
            },
            tab_active_gradient_start: if self.tab_active_gradient_start.is_empty() {
                None
            } else {
                Some(hex_to_argb(&self.tab_active_gradient_start))
            },
            tab_active_gradient_end: if self.tab_active_gradient_end.is_empty() {
                None
            } else {
                Some(hex_to_argb(&self.tab_active_gradient_end))
            },
            tab_inactive_gradient_start: if self.tab_inactive_gradient_start.is_empty() {
                None
            } else {
                Some(hex_to_argb(&self.tab_inactive_gradient_start))
            },
            tab_inactive_gradient_end: if self.tab_inactive_gradient_end.is_empty() {
                None
            } else {
                Some(hex_to_argb(&self.tab_inactive_gradient_end))
            },
            tab_separator: hex_to_argb(&self.tab_separator),
            tab_underline_focused: hex_to_argb(&self.tab_underline_focused),
            tab_underline_unfocused: hex_to_argb(&self.tab_underline_unfocused),
            tab_text_active: hex_to_argb(&self.tab_text_active),
            tab_text_inactive: hex_to_argb(&self.tab_text_inactive),
            empty_focused: hex_to_argb(&self.empty_focused),
            empty_unfocused: hex_to_argb(&self.empty_unfocused),
        }
    }
}

// ── Defaults ──────────────────────────────────────────────────────────────

impl Default for Config {
    fn default() -> Self {
        Self {
            general: GeneralConfig::default(),
            bindings: BindingsConfig::default(),
            commands: CommandsConfig::default(),
            workspaces: default_workspaces(),
            winprops: Vec::new(),
            profiles: HashMap::new(),
            legacy_active_profile: None,
            legacy_leader: None,
            legacy_secondary_leader: None,
            extra_bindings: Vec::new(),
            appearance: AppearanceConfig::default(),
        }
    }
}

impl Default for GeneralConfig {
    fn default() -> Self {
        Self {
            physical_keys: true,
            physical_layout_index: 0,
            focus_follows_mouse: true,
            cursor_follows_focus: true,
            default_split_ratio: 0.5,
            gap: 4,
            border_width: 2,
        }
    }
}

impl Default for CommandsConfig {
    fn default() -> Self {
        Self {
            terminal: "contour".to_string(),
            launcher: vec!["rofi".to_string(), "-show".to_string(), "drun".to_string()],
            window_switcher: Vec::new(),
        }
    }
}

impl Default for AppearanceConfig {
    fn default() -> Self {
        Self {
            active_border: "#9b8ec4".to_string(),
            inactive_border: "#2a2636".to_string(),
            empty_border: "#5e5775".to_string(),
            urgent_border: "#c45b84".to_string(),

            tab_active: "#7c6f9b".to_string(),
            tab_focused_active: "#9b8ec4".to_string(),
            tab_inactive: "#1e1b26".to_string(),
            tab_gradient_start: "#5a2ab5".to_string(),
            tab_gradient_end: "#a8407f".to_string(),
            tab_active_gradient_start: "#3a2850".to_string(),
            tab_active_gradient_end: "#201828".to_string(),
            tab_inactive_gradient_start: "#3a2850".to_string(),
            tab_inactive_gradient_end: "#201828".to_string(),
            tab_separator: "#5e5775".to_string(),
            tab_underline_focused: "#cdb4ff".to_string(),
            tab_underline_unfocused: "#7c6f9b".to_string(),
            tab_text_active: "#ede8f5".to_string(),
            tab_text_inactive: "#8a8399".to_string(),

            empty_focused: "#7c6f9b".to_string(),
            empty_unfocused: "#332e42".to_string(),

            resize_highlight: "#cba6f780".to_string(),

            monitor_colors: vec![
                "#b4a0e5".to_string(),
                "#a6c9a1".to_string(),
                "#e5cfa6".to_string(),
                "#d68ba8".to_string(),
            ],
            waybar_focused_bg: "#2a2636".to_string(),
        }
    }
}

fn default_workspaces() -> Vec<WorkspaceConfig> {
    vec![
        WorkspaceConfig {
            name: "main".to_string(),
            output: None,
            initial_layout: Some("hsplit".to_string()),
        },
        WorkspaceConfig {
            name: "secondary".to_string(),
            output: None,
            initial_layout: None,
        },
        WorkspaceConfig {
            name: "utility".to_string(),
            output: None,
            initial_layout: None,
        },
        WorkspaceConfig {
            name: "social".to_string(),
            output: None,
            initial_layout: None,
        },
        WorkspaceConfig {
            name: "work".to_string(),
            output: None,
            initial_layout: None,
        },
        WorkspaceConfig {
            name: "term".to_string(),
            output: None,
            initial_layout: None,
        },
    ]
}

// ── Loading ──────────────────────────────────────────────────────────────

impl Config {
    /// Effective active binding profile (`[bindings].active_profile`, falling
    /// back to legacy top-level `active_profile`, then `"i3_neo"`).
    pub fn active_profile(&self) -> &str {
        self.bindings
            .active_profile
            .as_deref()
            .or(self.legacy_active_profile.as_deref())
            .unwrap_or(DEFAULT_PROFILE)
    }

    /// Effective primary leader (`[bindings].leader`, falling back to legacy
    /// top-level `leader`, then `"super"`).
    pub fn leader(&self) -> &str {
        self.bindings
            .leader
            .as_deref()
            .or(self.legacy_leader.as_deref())
            .unwrap_or(crate::bindings::DEFAULT_LEADER)
    }

    /// Effective secondary leader (`[bindings].secondary_leader`, falling back
    /// to legacy top-level `secondary_leader`, then `"alt"`).
    pub fn secondary_leader(&self) -> &str {
        self.bindings
            .secondary_leader
            .as_deref()
            .or(self.legacy_secondary_leader.as_deref())
            .unwrap_or(crate::bindings::DEFAULT_SECONDARY_LEADER)
    }

    pub fn load() -> Self {
        let path = config_path();
        if path.exists() {
            match std::fs::read_to_string(&path) {
                Ok(contents) => match toml::from_str(&contents) {
                    Ok(config) => {
                        log::info!("Loaded config from {}", path.display());
                        return config;
                    }
                    Err(e) => {
                        log::error!("Failed to parse config {}: {e}", path.display());
                    }
                },
                Err(e) => {
                    log::error!("Failed to read config {}: {e}", path.display());
                }
            }
        } else {
            log::info!("No config at {}, using defaults", path.display());
        }
        Config::default()
    }
}

#[cfg(test)]
#[allow(clippy::items_after_test_module)]
mod tests {
    use super::*;

    #[test]
    fn parse_output_spec_single_string() {
        let toml_str = r#"
            [[workspaces]]
            name = "main"
            output = "center"
        "#;
        let config: Config = toml::from_str(toml_str).unwrap();
        let ws = &config.workspaces[0];
        assert!(matches!(&ws.output, Some(OutputSpec::Single(s)) if s == "center"));
        assert_eq!(ws.output.as_ref().unwrap().matchers(), vec!["center"]);
    }

    #[test]
    fn parse_output_spec_array() {
        let toml_str = r#"
            [[workspaces]]
            name = "term"
            output = ["portrait", "laptop"]
        "#;
        let config: Config = toml::from_str(toml_str).unwrap();
        let ws = &config.workspaces[0];
        assert!(
            matches!(&ws.output, Some(OutputSpec::Fallback(v)) if v == &["portrait", "laptop"])
        );
        assert_eq!(
            ws.output.as_ref().unwrap().matchers(),
            vec!["portrait", "laptop"]
        );
    }

    #[test]
    fn parse_output_spec_omitted() {
        let toml_str = r#"
            [[workspaces]]
            name = "extra"
        "#;
        let config: Config = toml::from_str(toml_str).unwrap();
        assert!(config.workspaces[0].output.is_none());
    }

    #[test]
    fn parse_output_spec_connector_name() {
        let toml_str = r#"
            [[workspaces]]
            name = "main"
            output = "DP-3"
        "#;
        let config: Config = toml::from_str(toml_str).unwrap();
        assert_eq!(
            config.workspaces[0].output.as_ref().unwrap().matchers(),
            vec!["DP-3"]
        );
    }

    #[test]
    fn parse_mixed_config() {
        let toml_str = r#"
            [[workspaces]]
            name = "main"
            output = "center"
            initial_layout = "hsplit"

            [[workspaces]]
            name = "social"
            output = ["portrait", "laptop"]

            [[workspaces]]
            name = "work"
            output = "laptop"

            [[workspaces]]
            name = "extra"
        "#;
        let config: Config = toml::from_str(toml_str).unwrap();
        assert_eq!(config.workspaces.len(), 4);
        assert_eq!(
            config.workspaces[0].output.as_ref().unwrap().matchers(),
            vec!["center"]
        );
        assert_eq!(
            config.workspaces[1].output.as_ref().unwrap().matchers(),
            vec!["portrait", "laptop"]
        );
        assert_eq!(
            config.workspaces[2].output.as_ref().unwrap().matchers(),
            vec!["laptop"]
        );
        assert!(config.workspaces[3].output.is_none());
    }

    #[test]
    fn old_window_switcher_key_still_parses() {
        // The separate window switcher was removed; configs that still have
        // this key (from before the change) must keep loading.
        let toml_str = r#"
            active_profile = "i3_neo"

            [commands]
            terminal = "foot"
            launcher = ["notion-rofi-launch"]
            window_switcher = ["notion-rofi-window-switch"]
        "#;
        let config: Config = toml::from_str(toml_str).unwrap();
        assert_eq!(config.commands.terminal, "foot");
        assert_eq!(config.commands.launcher, vec!["notion-rofi-launch"]);
    }

    #[test]
    fn hex_to_argb_invalid_8char_returns_opaque_fallback() {
        assert_eq!(hex_to_argb("#zzzzzzzz"), 0xFF333333);
        assert_eq!(hex_to_argb("#cba6f780"), 0x80cba6f7);
    }

    #[test]
    fn bindings_section_works_after_other_sections() {
        let toml_str = r#"
            [general]
            gap = 8

            [commands]
            terminal = "foot"

            [bindings]
            active_profile = "notion"
            leader = "alt"
            secondary_leader = "super"
        "#;
        let cfg: Config = toml::from_str(toml_str).unwrap();
        assert_eq!(cfg.active_profile(), "notion");
        assert_eq!(cfg.leader(), "alt");
        assert_eq!(cfg.secondary_leader(), "super");
    }

    #[test]
    fn legacy_root_binding_keys_work_as_fallback() {
        let toml_str = r#"
            active_profile = "notion"
            leader = "alt"
            secondary_leader = "super"

            [general]
            gap = 8
        "#;
        let cfg: Config = toml::from_str(toml_str).unwrap();
        assert_eq!(cfg.active_profile(), "notion");
        assert_eq!(cfg.leader(), "alt");
        assert_eq!(cfg.secondary_leader(), "super");
    }

    #[test]
    fn legacy_root_keys_after_a_section_are_silently_ignored() {
        // Pins the known TOML pitfall that [bindings] exists to avoid: a bare
        // key after a table header belongs to that table, so these land in
        // [general] (which ignores unknown keys) and never reach the legacy
        // fallback. If this ever starts warning or erroring, update the
        // README note on legacy top-level keys.
        let toml_str = r#"
            [general]
            gap = 8
            active_profile = "notion"
            leader = "alt"
            secondary_leader = "super"
        "#;
        let cfg: Config = toml::from_str(toml_str).unwrap();
        assert_eq!(cfg.general.gap, 8);
        assert_eq!(cfg.active_profile(), DEFAULT_PROFILE);
        assert_eq!(cfg.leader(), crate::bindings::DEFAULT_LEADER);
        assert_eq!(cfg.secondary_leader(), crate::bindings::DEFAULT_SECONDARY_LEADER);
    }

    #[test]
    fn bindings_section_overrides_root_fallback_per_key() {
        // Explicit default in [bindings] ("super") must still beat a non-default
        // root fallback ("alt"), while keys omitted from [bindings] inherit root
        // or fall back to built-in defaults.
        let toml_str = r#"
            active_profile = "notion"
            leader = "alt"

            [bindings]
            leader = "super"
        "#;
        let cfg: Config = toml::from_str(toml_str).unwrap();
        assert_eq!(cfg.active_profile(), "notion");
        assert_eq!(cfg.leader(), "super");
        assert_eq!(cfg.secondary_leader(), "alt");
    }

    #[test]
    fn example_configs_parse_and_configure_bindings_section() {
        let example = include_str!("../config.example.toml");
        let cfg: Config = toml::from_str(example).expect("config.example.toml must parse");
        assert_eq!(cfg.active_profile(), "i3_neo");
        assert_eq!(cfg.leader(), "super");
        assert_eq!(cfg.secondary_leader(), "alt");

        // Verify active_profile and leaders live in [bindings] (not buried under another table):
        let overridden = example
            .replace(
                "active_profile = \"i3_neo\"",
                "active_profile = \"notion\"",
            )
            .replace("# leader = \"super\"", "leader = \"alt\"")
            .replace("# secondary_leader = \"alt\"", "secondary_leader = \"super\"");
        let cfg2: Config = toml::from_str(&overridden).unwrap();
        assert_eq!(cfg2.active_profile(), "notion");
        assert_eq!(cfg2.leader(), "alt");
        assert_eq!(cfg2.secondary_leader(), "super");

        let example2 = include_str!("../config-examples/notion-river.toml");
        let cfg3: Config =
            toml::from_str(example2).expect("config-examples/notion-river.toml must parse");
        assert_eq!(cfg3.active_profile(), "i3_neo");
    }
}

fn config_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("~/.config"))
        .join("notion-river")
        .join("config.toml")
}
