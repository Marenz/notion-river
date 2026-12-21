use crate::actions::Action;
use crate::config::{BindingConfig, Config};

/// A parsed keybinding ready to be registered with River.
#[derive(Debug)]
pub struct Binding {
    pub keysym: u32,
    pub modifiers: u32,
    pub action: Action,
    /// If true, use layout override for physical key behavior.
    pub layout_override: Option<u32>,
}

/// Modifier flag constants matching River's river_seat_v1.modifiers enum.
/// These are bitmask values.
pub mod modifiers {
    pub const SHIFT: u32 = 1;
    #[allow(dead_code)]
    pub const CAPS_LOCK: u32 = 2;
    pub const CTRL: u32 = 4;
    pub const MOD1: u32 = 8; // Alt
    pub const MOD2: u32 = 16; // Num Lock
    pub const MOD3: u32 = 32;
    pub const MOD4: u32 = 64; // Super/Logo
    pub const MOD5: u32 = 128;
}

/// Bitmask of a single concrete modifier name, or `None` if it isn't one.
fn modifier_bit(name: &str) -> Option<u32> {
    match name.trim().to_lowercase().as_str() {
        "super" | "mod4" | "logo" => Some(modifiers::MOD4),
        "alt" | "mod1" => Some(modifiers::MOD1),
        "shift" => Some(modifiers::SHIFT),
        "ctrl" | "control" => Some(modifiers::CTRL),
        "mod2" => Some(modifiers::MOD2),
        "mod3" => Some(modifiers::MOD3),
        "mod5" => Some(modifiers::MOD5),
        _ => None,
    }
}

/// Parse modifier string like "super+shift" into bitmask.
///
/// Expects concrete modifiers only: the `leader`/`secondary_leader`
/// placeholders must already be resolved (see [`Leaders::resolve`]).
pub fn parse_modifiers(s: &str) -> u32 {
    let mut mods = 0u32;
    for part in s.split('+') {
        if part.trim().is_empty() {
            continue;
        }
        match modifier_bit(part) {
            Some(bit) => mods |= bit,
            None => log::warn!("Unknown modifier: {}", part.trim()),
        }
    }
    mods
}

// ── Leader placeholders ──────────────────────────────────────────────────

/// Placeholder for the primary modifier in binding modifier strings.
pub const LEADER: &str = "leader";
/// Placeholder for the secondary modifier in binding modifier strings.
pub const SECONDARY_LEADER: &str = "secondary_leader";

pub const DEFAULT_LEADER: &str = "super";
pub const DEFAULT_SECONDARY_LEADER: &str = "alt";

/// The concrete modifiers the `leader` and `secondary_leader` placeholders
/// stand for, validated from the config.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Leaders {
    leader: String,
    secondary: String,
}

impl Default for Leaders {
    fn default() -> Self {
        Self {
            leader: DEFAULT_LEADER.to_string(),
            secondary: DEFAULT_SECONDARY_LEADER.to_string(),
        }
    }
}

impl Leaders {
    /// Validate the config's leader settings. An invalid value is logged and
    /// replaced by its default, so a typo can't leave the WM without bindings.
    pub fn from_config(config: &Config) -> Self {
        let leaders = Self {
            leader: validated_leader(LEADER, &config.leader, DEFAULT_LEADER),
            secondary: validated_leader(
                SECONDARY_LEADER,
                &config.secondary_leader,
                DEFAULT_SECONDARY_LEADER,
            ),
        };
        if leaders.collide() {
            log::warn!(
                "leader ({}) and secondary_leader ({}) are the same modifiers; \
                 bindings that differ only in which one they use will clash. \
                 Set secondary_leader to something else.",
                leaders.leader,
                leaders.secondary
            );
        }
        leaders
    }

    /// Whether both placeholders resolve to the same modifier mask.
    pub fn collide(&self) -> bool {
        parse_modifiers(&self.leader) == parse_modifiers(&self.secondary)
    }

    /// Modifier mask of the leader, for the move/resize pointer bindings.
    pub fn leader_mask(&self) -> u32 {
        parse_modifiers(&self.leader)
    }

    /// Replace the placeholders in a modifier string, e.g. with leader = "alt",
    /// "leader+shift" becomes "alt+shift". Other parts are kept unchanged.
    pub fn resolve(&self, mods: &str) -> String {
        mods.split('+')
            .map(|part| match part.trim().to_lowercase().as_str() {
                LEADER => self.leader.as_str(),
                SECONDARY_LEADER => self.secondary.as_str(),
                _ => part,
            })
            .collect::<Vec<_>>()
            .join("+")
    }

    fn resolve_all(&self, bindings: &mut [BindingConfig]) {
        for b in bindings {
            b.modifiers = self.resolve(&b.modifiers);
        }
    }
}

/// A leader must be one or more concrete modifiers joined by "+".
fn parse_leader(value: &str) -> Result<u32, String> {
    let mut mask = 0;
    for part in value.split('+') {
        let part = part.trim();
        if part.is_empty() {
            return Err("empty modifier".to_string());
        }
        mask |= modifier_bit(part).ok_or_else(|| format!("unknown modifier '{part}'"))?;
    }
    Ok(mask)
}

fn validated_leader(name: &str, value: &str, default: &str) -> String {
    match parse_leader(value) {
        Ok(_) => value.trim().to_string(),
        Err(e) => {
            log::error!("Invalid {name} = \"{value}\" ({e}); using \"{default}\"");
            default.to_string()
        }
    }
}

/// Look up an xkb keysym by name.
/// Falls back to case-insensitive search if exact match fails.
pub fn keysym_from_name(name: &str) -> Option<u32> {
    use xkbcommon::xkb::keysyms::KEY_NoSymbol;
    // Use xkbcommon to resolve keysym names
    let sym = xkbcommon::xkb::keysym_from_name(name, xkbcommon::xkb::KEYSYM_NO_FLAGS);
    if sym.raw() == KEY_NoSymbol {
        // Try case-insensitive
        let sym = xkbcommon::xkb::keysym_from_name(name, xkbcommon::xkb::KEYSYM_CASE_INSENSITIVE);
        if sym.raw() == KEY_NoSymbol {
            None
        } else {
            Some(sym.into())
        }
    } else {
        Some(sym.into())
    }
}

/// Parse a single binding config entry into a Binding.
pub fn parse_binding(
    cfg: &BindingConfig,
    physical_keys: bool,
    layout_index: u32,
) -> Option<Binding> {
    let keysym = match keysym_from_name(&cfg.key) {
        Some(sym) => sym,
        None => {
            log::warn!("Unknown key name: '{}'", cfg.key);
            return None;
        }
    };

    let mods = parse_modifiers(&cfg.modifiers);
    let action = Action::from_config(&cfg.action, &cfg.args);

    Some(Binding {
        keysym,
        modifiers: mods,
        action,
        layout_override: if physical_keys {
            Some(layout_index)
        } else {
            None
        },
    })
}

/// Parse all bindings from config for a given mode (normal or resize).
pub fn parse_all_bindings(
    bindings: &[BindingConfig],
    physical_keys: bool,
    layout_index: u32,
) -> Vec<Binding> {
    bindings
        .iter()
        .filter_map(|cfg| parse_binding(cfg, physical_keys, layout_index))
        .collect()
}

// ── Built-in binding profiles ────────────────────────────────────────────

/// Generate the "i3_neo" keybinding profile matching the user's current i3 config.
/// Directions use Neo layout: i=left, a=down, l=up, e=right.
pub fn builtin_i3_neo_bindings() -> Vec<BindingConfig> {
    let mut b = Vec::new();

    // ── Basics ──
    bind(&mut b, "leader", "space", "spawn_terminal", &[]);
    bind(&mut b, "leader", "c", "close", &[]);
    bind(&mut b, "leader", "o", "spawn_launcher", &[]);
    bind(&mut b, "leader", "Return", "toggle_fullscreen", &[]);

    // ── Focus (Neo: i/a/l/e) ──
    bind(&mut b, "leader", "i", "focus", &["left"]);
    bind(&mut b, "leader", "a", "focus", &["down"]);
    bind(&mut b, "leader", "l", "focus", &["up"]);
    bind(&mut b, "leader", "e", "focus", &["right"]);
    // Arrow key alternatives
    bind(&mut b, "leader", "Left", "focus", &["left"]);
    bind(&mut b, "leader", "Down", "focus", &["down"]);
    bind(&mut b, "leader", "Up", "focus", &["up"]);
    bind(&mut b, "leader", "Right", "focus", &["right"]);

    // ── Move window (Neo: i/a/l/e + Shift) ──
    bind(&mut b, "leader+shift", "i", "move", &["left"]);
    bind(&mut b, "leader+shift", "a", "move", &["down"]);
    bind(&mut b, "leader+shift", "l", "move", &["up"]);
    bind(&mut b, "leader+shift", "e", "move", &["right"]);
    bind(&mut b, "leader+shift", "Left", "move", &["left"]);
    bind(&mut b, "leader+shift", "Down", "move", &["down"]);
    bind(&mut b, "leader+shift", "Up", "move", &["up"]);
    bind(&mut b, "leader+shift", "Right", "move", &["right"]);

    // ── Layout manipulation ──
    bind(&mut b, "leader", "w", "split_horizontal", &[]);
    bind(&mut b, "leader", "v", "split_vertical", &[]);
    bind(&mut b, "leader", "t", "toggle_split", &[]);
    bind(&mut b, "leader+shift", "t", "toggle_floating_split", &[]);

    // ── Tabbing ──
    bind(&mut b, "leader", "n", "next_tab", &[]);
    bind(&mut b, "leader", "p", "prev_tab", &[]);

    // ── Workspaces (Leader+1..4 on primary, Secondary leader+1..3 on secondary) ──
    bind(&mut b, "leader", "1", "workspace", &["main"]);
    bind(&mut b, "leader", "2", "workspace", &["secondary"]);
    bind(&mut b, "leader", "3", "workspace", &["utility"]);
    bind(&mut b, "leader", "4", "workspace", &["steam-games"]);
    bind(&mut b, "secondary_leader", "1", "workspace", &["social"]);
    bind(&mut b, "secondary_leader", "2", "workspace", &["work"]);
    bind(&mut b, "secondary_leader", "3", "workspace", &["term"]);

    // ── Move to workspace ──
    bind(&mut b, "leader+shift", "1", "move_to_workspace", &["main"]);
    bind(
        &mut b,
        "leader+shift",
        "2",
        "move_to_workspace",
        &["secondary"],
    );
    bind(
        &mut b,
        "leader+shift",
        "3",
        "move_to_workspace",
        &["utility"],
    );
    bind(
        &mut b,
        "leader+shift",
        "4",
        "move_to_workspace",
        &["steam-games"],
    );
    bind(
        &mut b,
        "secondary_leader+shift",
        "1",
        "move_to_workspace",
        &["social"],
    );
    bind(
        &mut b,
        "secondary_leader+shift",
        "2",
        "move_to_workspace",
        &["work"],
    );
    bind(
        &mut b,
        "secondary_leader+shift",
        "3",
        "move_to_workspace",
        &["term"],
    );

    // ── Floating ──
    bind(&mut b, "leader+shift", "space", "toggle_float", &[]);

    // ── App bindings ──
    bind(&mut b, "leader", "f", "bind_app", &[]);
    bind(&mut b, "leader+shift", "f", "toggle_bind_app", &[]);

    // ── Resize mode ──
    bind(&mut b, "leader", "r", "resize_mode", &[]);

    // ── Session ──
    bind(&mut b, "leader+shift", "c", "reload_config", &[]);
    bind(&mut b, "leader+shift", "r", "restart", &[]);

    // ── Media keys (no modifier) — with wob OSD ──
    bind(
        &mut b,
        "",
        "XF86AudioRaiseVolume",
        "spawn",
        &["notion-volume", "up"],
    );
    bind(
        &mut b,
        "",
        "XF86AudioLowerVolume",
        "spawn",
        &["notion-volume", "down"],
    );
    bind(
        &mut b,
        "",
        "XF86AudioMute",
        "spawn",
        &["notion-volume", "mute"],
    );
    bind(
        &mut b,
        "",
        "XF86AudioMicMute",
        "spawn",
        &["wpctl", "set-mute", "@DEFAULT_AUDIO_SOURCE@", "toggle"],
    );
    bind(
        &mut b,
        "",
        "XF86AudioPlay",
        "spawn",
        &["playerctl", "play-pause"],
    );
    bind(&mut b, "", "XF86AudioNext", "spawn", &["playerctl", "next"]);
    bind(
        &mut b,
        "",
        "XF86AudioPrev",
        "spawn",
        &["playerctl", "previous"],
    );
    bind(
        &mut b,
        "",
        "XF86MonBrightnessUp",
        "spawn",
        &["brightnessctl", "set", "5%+"],
    );
    bind(
        &mut b,
        "",
        "XF86MonBrightnessDown",
        "spawn",
        &["brightnessctl", "set", "5%-"],
    );

    b
}

/// Resize mode bindings for the i3_neo profile.
pub fn builtin_i3_neo_resize_bindings() -> Vec<BindingConfig> {
    let mut b = Vec::new();

    // Neo directions
    bind(&mut b, "leader", "i", "resize", &["left"]);
    bind(&mut b, "leader", "a", "resize", &["down"]);
    bind(&mut b, "leader", "l", "resize", &["up"]);
    bind(&mut b, "leader", "e", "resize", &["right"]);
    // Arrow keys
    bind(&mut b, "", "Left", "resize", &["left"]);
    bind(&mut b, "", "Down", "resize", &["down"]);
    bind(&mut b, "", "Up", "resize", &["up"]);
    bind(&mut b, "", "Right", "resize", &["right"]);
    // Exit resize mode
    bind(&mut b, "", "space", "exit_resize_mode", &[]);
    bind(&mut b, "leader", "space", "exit_resize_mode", &[]);
    bind(&mut b, "leader", "r", "exit_resize_mode", &[]);
    bind(&mut b, "", "Escape", "exit_resize_mode", &[]);
    bind(&mut b, "", "Return", "exit_resize_mode", &[]);
    bind(&mut b, "leader", "r", "exit_resize_mode", &[]);

    b
}

/// Generate the "notion" keybinding profile — my suggested alternative.
///
/// Design principles:
/// - The leader (Super by default) is the primary modifier (same as i3_neo).
/// - Directions use standard HJKL (Vim) since physical_keys mode makes
///   this work regardless of active keyboard layout.
/// - Notion-style chord prefix: Super+K enters a "frame command" submap
///   for less-frequent operations (split, unsplit, tab switching).
/// - Workspace switching uses Super+1..9 (unified, no Alt split).
/// - Emphasis on the static tiling model: split/unsplit are prominent,
///   layout algorithms are absent.
pub fn builtin_notion_bindings() -> Vec<BindingConfig> {
    let mut b = Vec::new();

    // ── Basics ──
    bind(&mut b, "leader", "Return", "spawn_terminal", &[]);
    bind(&mut b, "leader", "c", "close", &[]);
    bind(&mut b, "leader", "p", "spawn_launcher", &[]);
    bind(&mut b, "leader", "f", "toggle_fullscreen", &[]);

    // ── Focus (Vim: h/j/k/l) ──
    bind(&mut b, "leader", "h", "focus", &["left"]);
    bind(&mut b, "leader", "j", "focus", &["down"]);
    bind(&mut b, "leader", "k", "focus", &["up"]);
    bind(&mut b, "leader", "l", "focus", &["right"]);

    // ── Move window ──
    bind(&mut b, "leader+shift", "h", "move", &["left"]);
    bind(&mut b, "leader+shift", "j", "move", &["down"]);
    bind(&mut b, "leader+shift", "k", "move", &["up"]);
    bind(&mut b, "leader+shift", "l", "move", &["right"]);

    // ── Layout manipulation ──
    // Super+s = split horizontal (mnemonic: "side-by-side")
    bind(&mut b, "leader", "s", "split_horizontal", &[]);
    // Super+v = split vertical
    bind(&mut b, "leader", "v", "split_vertical", &[]);
    // Super+t = toggle split orientation
    bind(&mut b, "leader", "t", "toggle_split", &[]);
    // Super+Shift+t = toggle floating split
    bind(&mut b, "leader+shift", "t", "toggle_floating_split", &[]);
    // Super+x = unsplit / remove empty frame (mnemonic: "x out")
    bind(&mut b, "leader", "x", "unsplit", &[]);

    // ── Tabbing ──
    // Super+Tab / Super+Shift+Tab for tab cycling (very natural)
    bind(&mut b, "leader", "Tab", "next_tab", &[]);
    bind(&mut b, "leader+shift", "Tab", "prev_tab", &[]);

    // ── Workspaces ──
    bind(&mut b, "leader", "1", "workspace", &["main"]);
    bind(&mut b, "leader", "2", "workspace", &["secondary"]);
    bind(&mut b, "leader", "3", "workspace", &["utility"]);
    bind(&mut b, "leader", "4", "workspace", &["social"]);
    bind(&mut b, "leader", "5", "workspace", &["work"]);
    bind(&mut b, "leader", "6", "workspace", &["term"]);

    // ── Move to workspace ──
    bind(&mut b, "leader+shift", "1", "move_to_workspace", &["main"]);
    bind(
        &mut b,
        "leader+shift",
        "2",
        "move_to_workspace",
        &["secondary"],
    );
    bind(
        &mut b,
        "leader+shift",
        "3",
        "move_to_workspace",
        &["utility"],
    );
    bind(
        &mut b,
        "leader+shift",
        "4",
        "move_to_workspace",
        &["social"],
    );
    bind(&mut b, "leader+shift", "5", "move_to_workspace", &["work"]);
    bind(&mut b, "leader+shift", "6", "move_to_workspace", &["term"]);

    // ── Floating ──
    bind(&mut b, "leader+shift", "f", "toggle_float", &[]);

    // ── App bindings ──
    bind(&mut b, "leader", "g", "bind_app", &[]);
    bind(&mut b, "leader+shift", "g", "toggle_bind_app", &[]);

    // ── Resize mode ──
    bind(&mut b, "leader", "r", "resize_mode", &[]);

    // ── Session ──
    bind(&mut b, "leader+shift", "r", "reload_config", &[]);
    bind(&mut b, "leader+shift", "e", "exit", &[]);

    b
}

/// Resize mode bindings for the notion profile.
pub fn builtin_notion_resize_bindings() -> Vec<BindingConfig> {
    let mut b = Vec::new();

    bind(&mut b, "", "h", "resize", &["left"]);
    bind(&mut b, "", "j", "resize", &["down"]);
    bind(&mut b, "", "k", "resize", &["up"]);
    bind(&mut b, "", "l", "resize", &["right"]);
    bind(&mut b, "", "Left", "resize", &["left"]);
    bind(&mut b, "", "Down", "resize", &["down"]);
    bind(&mut b, "", "Up", "resize", &["up"]);
    bind(&mut b, "", "Right", "resize", &["right"]);
    bind(&mut b, "", "Escape", "exit_resize_mode", &[]);
    bind(&mut b, "", "Return", "exit_resize_mode", &[]);
    bind(&mut b, "leader", "r", "exit_resize_mode", &[]);

    b
}

/// Helper to build a BindingConfig.
fn bind(out: &mut Vec<BindingConfig>, mods: &str, key: &str, action: &str, args: &[&str]) {
    out.push(BindingConfig {
        modifiers: mods.to_string(),
        key: key.to_string(),
        action: action.to_string(),
        args: args.iter().map(|s| s.to_string()).collect(),
    });
}

/// Get bindings for a profile, falling back to built-in defaults, with the
/// config's `extra_bindings` applied on top.
///
/// The returned bindings have the `leader`/`secondary_leader` placeholders
/// replaced by the concrete modifiers from `leaders`.
pub fn get_profile_bindings(
    config: &Config,
    leaders: &Leaders,
) -> (Vec<BindingConfig>, Vec<BindingConfig>) {
    let (mut normal, mut resize) = if let Some(profile) =
        config.profiles.get(&config.active_profile)
        && !profile.bindings.is_empty()
    {
        // The active profile has custom bindings in config.
        (profile.bindings.clone(), profile.resize_bindings.clone())
    } else {
        match config.active_profile.as_str() {
            "notion" => (builtin_notion_bindings(), builtin_notion_resize_bindings()),
            _ => (builtin_i3_neo_bindings(), builtin_i3_neo_resize_bindings()),
        }
    };

    // Never allow a custom profile to trap the user inside resize mode with zero exit keys.
    if resize.is_empty() {
        resize = builtin_i3_neo_resize_bindings();
    }

    leaders.resolve_all(&mut normal);
    leaders.resolve_all(&mut resize);

    // Compare resolved modifiers, so "super+x" and "leader+x" replace each
    // other whenever the leader is super.
    for extra in &config.extra_bindings {
        let mut extra = extra.clone();
        extra.modifiers = leaders.resolve(&extra.modifiers);
        let mods = parse_modifiers(&extra.modifiers);
        let extra_sym = keysym_from_name(&extra.key);
        normal.retain(|b| {
            let same_key = b.key.eq_ignore_ascii_case(&extra.key)
                || (extra_sym.is_some() && keysym_from_name(&b.key) == extra_sym);
            !(same_key && parse_modifiers(&b.modifiers) == mods)
        });
        normal.push(extra);
    }
    (normal, resize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extra_bindings_extend_and_override_the_profile() {
        let config: Config = toml::from_str(
            r#"
            active_profile = "i3_neo"

            [[extra_bindings]]
            modifiers = "ctrl"
            key = "F11"
            action = "spawn"
            args = ["dictate", "toggle"]

            [[extra_bindings]]
            modifiers = "shift+super"
            key = "r"
            action = "reload_config"
            "#,
        )
        .unwrap();
        let (normal, _) = get_profile_bindings(&config, &Leaders::from_config(&config));

        let added: Vec<_> = normal.iter().filter(|b| b.key == "F11").collect();
        assert_eq!(added.len(), 1);
        assert_eq!(added[0].args, ["dictate", "toggle"]);

        let restart_keys: Vec<_> = normal
            .iter()
            .filter(|b| {
                b.key == "r" && parse_modifiers(&b.modifiers) == parse_modifiers("super+shift")
            })
            .collect();
        assert_eq!(
            restart_keys.len(),
            1,
            "override must replace, not duplicate"
        );
        assert_eq!(restart_keys[0].action, "reload_config");
    }

    fn config(toml_str: &str) -> Config {
        toml::from_str(toml_str).unwrap()
    }

    fn bindings(config: &Config) -> (Vec<BindingConfig>, Vec<BindingConfig>) {
        get_profile_bindings(config, &Leaders::from_config(config))
    }

    /// Modifier mask of the one binding for `key` + `action` (+ first arg).
    fn mods_of(list: &[BindingConfig], key: &str, action: &str, arg: Option<&str>) -> u32 {
        let found: Vec<_> = list
            .iter()
            .filter(|b| {
                b.key == key
                    && b.action == action
                    && arg.is_none_or(|a| b.args.first().map(String::as_str) == Some(a))
            })
            .collect();
        assert_eq!(
            found.len(),
            1,
            "expected one {key} -> {action} {arg:?} binding"
        );
        parse_modifiers(&found[0].modifiers)
    }

    const SUPER: u32 = modifiers::MOD4;
    const ALT: u32 = modifiers::MOD1;
    const SHIFT: u32 = modifiers::SHIFT;

    #[test]
    fn default_leaders_keep_super_and_alt() {
        let cfg = config(r#"active_profile = "i3_neo""#);
        let (normal, resize) = bindings(&cfg);
        assert_eq!(mods_of(&normal, "space", "spawn_terminal", None), SUPER);
        assert_eq!(
            mods_of(&normal, "1", "move_to_workspace", Some("main")),
            SUPER | SHIFT
        );
        assert_eq!(mods_of(&normal, "1", "workspace", Some("social")), ALT);
        assert_eq!(
            mods_of(&normal, "1", "move_to_workspace", Some("social")),
            ALT | SHIFT
        );
        assert_eq!(mods_of(&resize, "i", "resize", Some("left")), SUPER);
        assert_eq!(Leaders::from_config(&cfg).leader_mask(), SUPER);

        let cfg = config(r#"active_profile = "notion""#);
        let (normal, resize) = bindings(&cfg);
        assert_eq!(mods_of(&normal, "Return", "spawn_terminal", None), SUPER);
        assert_eq!(mods_of(&normal, "Tab", "prev_tab", None), SUPER | SHIFT);
        assert_eq!(mods_of(&resize, "r", "exit_resize_mode", None), SUPER);
    }

    #[test]
    fn no_placeholder_survives_resolution() {
        for profile in ["i3_neo", "notion"] {
            let cfg = config(&format!("active_profile = \"{profile}\""));
            let (normal, resize) = bindings(&cfg);
            for b in normal.iter().chain(&resize) {
                for part in b.modifiers.split('+').filter(|p| !p.is_empty()) {
                    assert!(
                        modifier_bit(part).is_some(),
                        "{profile}: unresolved modifier '{part}' on {}",
                        b.key
                    );
                }
            }
        }
    }

    #[test]
    fn swapped_leaders_swap_every_builtin_binding() {
        let cfg = config(
            r#"
            active_profile = "i3_neo"
            leader = "alt"
            secondary_leader = "super"
            "#,
        );
        let (normal, resize) = bindings(&cfg);
        assert_eq!(mods_of(&normal, "space", "spawn_terminal", None), ALT);
        assert_eq!(
            mods_of(&normal, "1", "move_to_workspace", Some("main")),
            ALT | SHIFT
        );
        assert_eq!(mods_of(&normal, "1", "workspace", Some("social")), SUPER);
        assert_eq!(
            mods_of(&normal, "1", "move_to_workspace", Some("social")),
            SUPER | SHIFT
        );
        assert_eq!(mods_of(&resize, "i", "resize", Some("left")), ALT);
        // Media keys have no modifier and stay that way.
        assert_eq!(
            mods_of(&normal, "XF86AudioMute", "spawn", Some("notion-volume")),
            0
        );
        // The move/resize pointer bindings follow the leader.
        assert_eq!(Leaders::from_config(&cfg).leader_mask(), ALT);
    }

    #[test]
    fn leader_can_be_a_modifier_combination() {
        let cfg = config(
            r#"
            active_profile = "notion"
            leader = "ctrl+alt"
            "#,
        );
        let (normal, _) = bindings(&cfg);
        let ctrl_alt = modifiers::CTRL | ALT;
        assert_eq!(mods_of(&normal, "Return", "spawn_terminal", None), ctrl_alt);
        assert_eq!(
            mods_of(&normal, "h", "move", Some("left")),
            ctrl_alt | SHIFT
        );
    }

    #[test]
    fn placeholders_work_in_extra_bindings_and_custom_profiles() {
        let cfg = config(
            r#"
            active_profile = "mine"
            leader = "alt"

            [[profiles.mine.bindings]]
            modifiers = "leader"
            key = "Return"
            action = "spawn_terminal"

            [[profiles.mine.bindings]]
            modifiers = "Leader+Shift"
            key = "r"
            action = "restart"

            [[extra_bindings]]
            modifiers = "leader"
            key = "Tab"
            action = "next_tab"
            "#,
        );
        let (normal, _) = bindings(&cfg);
        assert_eq!(mods_of(&normal, "Return", "spawn_terminal", None), ALT);
        assert_eq!(mods_of(&normal, "r", "restart", None), ALT | SHIFT);
        assert_eq!(mods_of(&normal, "Tab", "next_tab", None), ALT);
    }

    #[test]
    fn extra_binding_overrides_match_resolved_modifiers() {
        // With leader = alt, "alt+shift r" in extra_bindings must replace the
        // built-in "leader+shift r" (restart), and "leader+c" must replace the
        // built-in close.
        let cfg = config(
            r#"
            active_profile = "i3_neo"
            leader = "alt"
            secondary_leader = "super"

            [[extra_bindings]]
            modifiers = "alt+shift"
            key = "r"
            action = "reload_config"

            [[extra_bindings]]
            modifiers = "leader"
            key = "c"
            action = "spawn"
            args = ["true"]
            "#,
        );
        let (normal, _) = bindings(&cfg);
        let on = |key: &str, mods: u32| -> Vec<&BindingConfig> {
            normal
                .iter()
                .filter(|b| b.key == key && parse_modifiers(&b.modifiers) == mods)
                .collect()
        };
        let r = on("r", ALT | SHIFT);
        assert_eq!(r.len(), 1, "override must replace, not duplicate");
        assert_eq!(r[0].action, "reload_config");
        let c = on("c", ALT);
        assert_eq!(c.len(), 1, "override must replace, not duplicate");
        assert_eq!(c[0].action, "spawn");
    }

    #[test]
    fn colliding_leaders_are_detected() {
        assert!(!Leaders::default().collide());

        let same = config(
            r#"
            leader = "alt"
            "#,
        );
        assert!(Leaders::from_config(&same).collide());

        let reordered = config(
            r#"
            leader = "ctrl+alt"
            secondary_leader = "Alt+Control"
            "#,
        );
        assert!(Leaders::from_config(&reordered).collide());
    }

    #[test]
    fn invalid_leaders_fall_back_to_defaults() {
        for bad in ["hyper", "", "ctrl+", "leader", "secondary_leader+shift"] {
            let cfg = Config {
                leader: bad.to_string(),
                secondary_leader: bad.to_string(),
                ..Config::default()
            };
            assert_eq!(
                Leaders::from_config(&cfg),
                Leaders::default(),
                "value {bad:?}"
            );
        }
    }

    #[test]
    fn resolve_only_replaces_placeholder_parts() {
        let leaders = Leaders {
            leader: "alt".to_string(),
            secondary: "super".to_string(),
        };
        assert_eq!(leaders.resolve("Leader+Shift"), "alt+Shift");
        assert_eq!(leaders.resolve("secondary_leader"), "super");
        assert_eq!(leaders.resolve("ctrl+shift"), "ctrl+shift");
        assert_eq!(leaders.resolve(""), "");
    }
}
