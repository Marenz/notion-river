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
    /// Num Lock. Not bindable in River (locked modifier); kept for reference.
    #[allow(dead_code)]
    pub const MOD2: u32 = 16;
    pub const MOD3: u32 = 32;
    pub const MOD4: u32 = 64; // Super/Logo
    pub const MOD5: u32 = 128;
}

/// Bitmask of a single concrete modifier name, or `None` if it isn't one.
///
/// Only modifiers River can bind are accepted. River's `modifiers` enum
/// deliberately omits the locked modifiers CapsLock (2) and NumLock/Mod2
/// (16), and `Modifiers::from_bits_truncate` strips them at registration:
/// a "mod2" binding would silently become a binding with no modifier at all.
fn modifier_bit(name: &str) -> Option<u32> {
    match name.trim().to_lowercase().as_str() {
        "super" | "mod4" | "logo" => Some(modifiers::MOD4),
        "alt" | "mod1" => Some(modifiers::MOD1),
        "shift" => Some(modifiers::SHIFT),
        "ctrl" | "control" => Some(modifiers::CTRL),
        "mod3" => Some(modifiers::MOD3),
        "mod5" => Some(modifiers::MOD5),
        _ => None,
    }
}

/// Canonical name of a single modifier bit.
pub fn modifier_name(bit: u32) -> Option<&'static str> {
    match bit {
        modifiers::SHIFT => Some("shift"),
        modifiers::CTRL => Some("ctrl"),
        modifiers::MOD1 => Some("alt"),
        modifiers::MOD3 => Some("mod3"),
        modifiers::MOD4 => Some("super"),
        modifiers::MOD5 => Some("mod5"),
        _ => None,
    }
}

/// Canonical display name for a modifier mask, e.g. `"ctrl+alt"`.
pub fn modifier_mask_name(mask: u32) -> String {
    let parts = [
        modifiers::SHIFT,
        modifiers::CTRL,
        modifiers::MOD1,
        modifiers::MOD3,
        modifiers::MOD4,
        modifiers::MOD5,
    ]
    .into_iter()
    .filter(|bit| mask & bit == *bit)
    .filter_map(modifier_name)
    .collect::<Vec<_>>();
    if parts.is_empty() {
        format!("{mask:#x}")
    } else {
        parts.join("+")
    }
}

/// Role assigned to a modifier trigger in a subscription event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ModifierRole {
    Leader,
    SecondaryLeader,
    None,
}

impl ModifierRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Leader => "leader",
            Self::SecondaryLeader => "secondary_leader",
            Self::None => "none",
        }
    }
}

/// A modifier subscription trigger: either one concrete modifier or a
/// combined functional modifier such as `leader`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModifierTrigger {
    pub mask: u32,
    pub role: ModifierRole,
}

/// Parse a comma-separated modifier subscription expression.
///
/// Individual modifier names watch that concrete key. `leader` and
/// `secondary_leader` watch the complete configured modifier mask, so a
/// combined leader is pressed only when all of its keys are active.
pub fn parse_modifier_subscription(
    spec: &str,
    leaders: &Leaders,
) -> Result<Vec<ModifierTrigger>, String> {
    if spec.trim().is_empty() {
        return Err("missing modifier name".to_string());
    }

    let mut triggers: Vec<ModifierTrigger> = Vec::new();
    for raw in spec.split(',') {
        let name = raw.trim().to_lowercase();
        if name.is_empty() {
            return Err("empty modifier entry".to_string());
        }
        let trigger = match name.as_str() {
            LEADER => Some(ModifierTrigger {
                mask: leaders.leader_mask(),
                role: ModifierRole::Leader,
            }),
            SECONDARY_LEADER => {
                let secondary = leaders.secondary_leader_mask();
                Some(ModifierTrigger {
                    mask: secondary,
                    role: if secondary == leaders.leader_mask() {
                        ModifierRole::Leader
                    } else {
                        ModifierRole::SecondaryLeader
                    },
                })
            }
            _ => {
                let bit = modifier_bit(&name)
                    .ok_or_else(|| format!("unknown modifier '{name}'"))?;
                let role = if bit == leaders.leader_mask() {
                    ModifierRole::Leader
                } else if bit == leaders.secondary_leader_mask() {
                    ModifierRole::SecondaryLeader
                } else {
                    ModifierRole::None
                };
                Some(ModifierTrigger { mask: bit, role })
            }
        };
        if let Some(trigger) = trigger {
            add_modifier_trigger(&mut triggers, trigger);
        }
    }

    triggers.sort_by_key(|t| (t.mask, t.role));
    Ok(triggers)
}

fn add_modifier_trigger(triggers: &mut Vec<ModifierTrigger>, trigger: ModifierTrigger) {
    if let Some(existing) = triggers.iter_mut().find(|t| t.mask == trigger.mask) {
        if trigger.role < existing.role {
            existing.role = trigger.role;
        }
    } else {
        triggers.push(trigger);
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

/// One validated leader: the modifier string it expands to, and its mask.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Leader {
    modifiers: String,
    mask: u32,
}

impl Leader {
    /// A leader must be one or more bindable modifiers joined by "+".
    fn parse(value: &str) -> Result<Self, String> {
        let mut mask = 0;
        for part in value.split('+') {
            let part = part.trim();
            if part.is_empty() {
                return Err("empty modifier".to_string());
            }
            mask |= modifier_bit(part).ok_or_else(|| format!("unknown modifier '{part}'"))?;
        }
        Ok(Self {
            modifiers: value.trim().to_string(),
            mask,
        })
    }

    /// Parse a config value; an invalid one is logged and replaced by the
    /// default, so a typo can't leave the WM without bindings.
    fn from_config(name: &str, value: &str, default: &str) -> Self {
        Self::parse(value).unwrap_or_else(|e| {
            log::error!("Invalid {name} = \"{value}\" ({e}); using \"{default}\"");
            Self::parse(default).expect("default leader is valid")
        })
    }
}

/// The concrete modifiers the `leader` and `secondary_leader` placeholders
/// stand for, validated from the config.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Leaders {
    leader: Leader,
    secondary: Leader,
}

impl Default for Leaders {
    fn default() -> Self {
        Self::from_config(&Config::default())
    }
}

impl Leaders {
    pub fn from_config(config: &Config) -> Self {
        let leaders = Self {
            leader: Leader::from_config(LEADER, config.leader(), DEFAULT_LEADER),
            secondary: Leader::from_config(
                SECONDARY_LEADER,
                config.secondary_leader(),
                DEFAULT_SECONDARY_LEADER,
            ),
        };
        if leaders.leader.mask == leaders.secondary.mask {
            log::error!(
                "leader and secondary_leader both resolve to \"{}\"; configure distinct leader modifiers",
                leaders.leader.modifiers
            );
        }
        leaders
    }

    /// Modifier mask of the leader, for the move/resize pointer bindings.
    pub fn leader_mask(&self) -> u32 {
        self.leader.mask
    }

    /// Modifier mask of the secondary leader.
    pub fn secondary_leader_mask(&self) -> u32 {
        self.secondary.mask
    }

    /// Replace the placeholders in a modifier string, e.g. with leader = "alt",
    /// "leader+shift" becomes "alt+shift". Other parts are kept unchanged.
    pub fn resolve(&self, mods: &str) -> String {
        mods.split('+')
            .map(|part| match part.trim().to_lowercase().as_str() {
                LEADER => self.leader.modifiers.as_str(),
                SECONDARY_LEADER => self.secondary.modifiers.as_str(),
                _ => part,
            })
            .collect::<Vec<_>>()
            .join("+")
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
/// - Notion-style chord prefix: Leader+K enters a "frame command" submap
///   for less-frequent operations (split, unsplit, tab switching).
/// - Workspace switching uses Leader+1..9 (unified, no secondary-leader split).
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
    // Leader+s = split horizontal (mnemonic: "side-by-side")
    bind(&mut b, "leader", "s", "split_horizontal", &[]);
    // Leader+v = split vertical
    bind(&mut b, "leader", "v", "split_vertical", &[]);
    // Leader+t = toggle split orientation
    bind(&mut b, "leader", "t", "toggle_split", &[]);
    // Leader+Shift+t = toggle floating split
    bind(&mut b, "leader+shift", "t", "toggle_floating_split", &[]);
    // Leader+x = unsplit / remove empty frame (mnemonic: "x out")
    bind(&mut b, "leader", "x", "unsplit", &[]);

    // ── Tabbing ──
    // Leader+Tab / Leader+Shift+Tab for tab cycling (very natural)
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

/// A binding with its modifiers as configured (placeholders intact) and as
/// resolved to concrete modifiers.
struct ResolvedBinding {
    raw_modifiers: String,
    binding: BindingConfig,
}

impl ResolvedBinding {
    fn new(binding: &BindingConfig, leaders: &Leaders) -> Self {
        let mut binding = binding.clone();
        let raw_modifiers = std::mem::take(&mut binding.modifiers);
        binding.modifiers = leaders.resolve(&raw_modifiers);
        Self {
            raw_modifiers,
            binding,
        }
    }

    fn mask(&self) -> u32 {
        parse_modifiers(&self.binding.modifiers)
    }
}

/// Whether two key names refer to the same key.
fn same_key(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
        || keysym_from_name(a).is_some_and(|sym| keysym_from_name(b) == Some(sym))
}

/// Configured modifier parts, lowercased and sorted, so "shift+leader" and
/// "Leader+Shift" compare equal.
fn normalized_parts(mods: &str) -> Vec<String> {
    let mut parts: Vec<String> = mods
        .split('+')
        .map(|p| p.trim().to_lowercase())
        .filter(|p| !p.is_empty())
        .collect();
    parts.sort();
    parts.dedup();
    parts
}

/// Two bindings that only clash because of what the leaders resolve to.
#[derive(Debug, PartialEq, Eq)]
struct LeaderClash {
    mode: &'static str,
    key: String,
    resolved: String,
    first: String,
    second: String,
}

/// Find pairs of bindings that were configured with different modifiers
/// (e.g. "leader+1" and "secondary_leader+1", or "leader+t" and
/// "leader+shift+t") but resolve to the same modifier mask on the same key.
///
/// Bindings whose configured modifiers were already identical are not
/// reported: that duplication isn't caused by the leader settings.
fn leader_clashes(mode: &'static str, list: &[ResolvedBinding]) -> Vec<LeaderClash> {
    let mut clashes = Vec::new();
    for (i, a) in list.iter().enumerate() {
        for b in &list[i + 1..] {
            if a.mask() == b.mask()
                && same_key(&a.binding.key, &b.binding.key)
                && normalized_parts(&a.raw_modifiers) != normalized_parts(&b.raw_modifiers)
            {
                clashes.push(LeaderClash {
                    mode,
                    key: a.binding.key.clone(),
                    resolved: a.binding.modifiers.clone(),
                    first: a.raw_modifiers.clone(),
                    second: b.raw_modifiers.clone(),
                });
            }
        }
    }
    clashes
}

/// Resolved bindings for both modes, plus clashes the leaders introduced.
struct ProfileBindings {
    normal: Vec<ResolvedBinding>,
    resize: Vec<ResolvedBinding>,
    clashes: Vec<LeaderClash>,
}

fn build_profile_bindings(config: &Config, leaders: &Leaders) -> ProfileBindings {
    let active_profile = config.active_profile();
    let (normal, mut resize) = if let Some(profile) = config.profiles.get(active_profile)
        && !profile.bindings.is_empty()
    {
        // The active profile has custom bindings in config.
        (profile.bindings.clone(), profile.resize_bindings.clone())
    } else {
        match active_profile {
            "notion" => (builtin_notion_bindings(), builtin_notion_resize_bindings()),
            _ => (builtin_i3_neo_bindings(), builtin_i3_neo_resize_bindings()),
        }
    };

    // Never allow a custom profile to trap the user inside resize mode with zero exit keys.
    if resize.is_empty() {
        resize = builtin_i3_neo_resize_bindings();
    }

    let resolve = |list: &[BindingConfig]| -> Vec<ResolvedBinding> {
        list.iter()
            .map(|b| ResolvedBinding::new(b, leaders))
            .collect()
    };
    let mut normal = resolve(&normal);
    let resize = resolve(&resize);

    // Compare resolved modifiers, so "super+x" and "leader+x" replace each
    // other whenever the leader is super.
    for extra in &config.extra_bindings {
        let extra = ResolvedBinding::new(extra, leaders);
        let mods = extra.mask();
        normal.retain(|b| !(same_key(&b.binding.key, &extra.binding.key) && b.mask() == mods));
        normal.push(extra);
    }

    let mut clashes = leader_clashes("normal", &normal);
    clashes.extend(leader_clashes("resize", &resize));
    ProfileBindings {
        normal,
        resize,
        clashes,
    }
}

/// Get bindings for a profile, falling back to built-in defaults, with the
/// config's `extra_bindings` applied on top.
///
/// The returned bindings have the `leader`/`secondary_leader` placeholders
/// replaced by the concrete modifiers from `leaders`. Bindings that the
/// leader settings make indistinguishable are logged as a warning.
pub fn get_profile_bindings(
    config: &Config,
    leaders: &Leaders,
) -> (Vec<BindingConfig>, Vec<BindingConfig>) {
    let built = build_profile_bindings(config, leaders);
    for c in &built.clashes {
        log::warn!(
            "{} bindings \"{}\" and \"{}\" on key {} both resolve to \"{}\" with \
             leader = \"{}\", secondary_leader = \"{}\"; choose leaders that keep them apart",
            c.mode,
            c.first,
            c.second,
            c.key,
            c.resolved,
            config.leader(),
            config.secondary_leader(),
        );
    }
    let strip = |list: Vec<ResolvedBinding>| list.into_iter().map(|r| r.binding).collect();
    (strip(built.normal), strip(built.resize))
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

    fn clashes(toml_str: &str) -> Vec<LeaderClash> {
        let cfg = config(toml_str);
        build_profile_bindings(&cfg, &Leaders::from_config(&cfg)).clashes
    }

    #[test]
    fn default_leaders_cause_no_clashes() {
        assert_eq!(clashes(r#"active_profile = "i3_neo""#), []);
        assert_eq!(clashes(r#"active_profile = "notion""#), []);
    }

    #[test]
    fn same_leaders_clash_only_where_secondary_leader_is_used() {
        // The issue's config: notion never uses secondary_leader, so leaving
        // it at its "alt" default next to leader = "alt" is fine.
        assert_eq!(
            clashes(
                r#"
                active_profile = "notion"
                leader = "alt"
                "#
            ),
            []
        );

        // i3_neo's second workspace bank lands on the primary one.
        let found = clashes(
            r#"
            active_profile = "i3_neo"
            leader = "alt"
            "#,
        );
        assert!(
            found.iter().any(|c| c.mode == "normal"
                && c.key == "1"
                && c.first == "leader"
                && c.second == "secondary_leader"),
            "{found:?}"
        );

        // Different spelling, same mask.
        let found = clashes(
            r#"
            active_profile = "i3_neo"
            leader = "ctrl+alt"
            secondary_leader = "Alt+Control"
            "#,
        );
        assert!(!found.is_empty());
    }

    #[test]
    fn shift_in_leader_collapses_shifted_pairs() {
        let found = clashes(
            r#"
            active_profile = "notion"
            leader = "ctrl+shift"
            "#,
        );
        assert!(
            found
                .iter()
                .any(|c| c.key == "t" && c.first == "leader" && c.second == "leader+shift"),
            "{found:?}"
        );
    }

    #[test]
    fn identical_configured_duplicates_are_not_leader_clashes() {
        // i3_neo's resize mode lists leader+r -> exit_resize_mode twice; that
        // is not something the leader settings caused.
        let cfg = config(r#"active_profile = "i3_neo""#);
        let built = build_profile_bindings(&cfg, &Leaders::from_config(&cfg));
        let exits = built
            .resize
            .iter()
            .filter(|b| b.binding.key == "r" && b.binding.action == "exit_resize_mode")
            .count();
        assert_eq!(exits, 2);
        assert_eq!(built.clashes, []);
    }

    #[test]
    fn invalid_leaders_fall_back_to_defaults() {
        // "mod2" is NumLock: River can't bind it and would strip it to no
        // modifier at all, so it must be rejected rather than accepted.
        for bad in [
            "hyper",
            "",
            "ctrl+",
            "leader",
            "secondary_leader+shift",
            "mod2",
            "super+mod2",
        ] {
            let mut cfg = Config::default();
            cfg.bindings.leader = Some(bad.to_string());
            cfg.bindings.secondary_leader = Some(bad.to_string());
            assert_eq!(
                Leaders::from_config(&cfg),
                Leaders::default(),
                "value {bad:?}"
            );
        }
    }

    #[test]
    fn valid_leaders_have_a_nonzero_bindable_mask() {
        for good in ["super", "alt", "ctrl", "mod3", "mod5", "ctrl+alt", "Logo"] {
            let leader = Leader::parse(good).unwrap();
            assert_ne!(leader.mask, 0, "{good}");
            assert_eq!(leader.mask & (modifiers::CAPS_LOCK | modifiers::MOD2), 0);
        }
    }

    #[test]
    fn resolve_only_replaces_placeholder_parts() {
        let leaders = Leaders::from_config(&config(
            r#"
            [bindings]
            leader = "alt"
            secondary_leader = "super"
            "#,
        ));
        assert_eq!(leaders.resolve("Leader+Shift"), "alt+Shift");
        assert_eq!(leaders.resolve("secondary_leader"), "super");
        assert_eq!(leaders.resolve("ctrl+shift"), "ctrl+shift");
        assert_eq!(leaders.resolve(""), "");
    }

    #[test]
    fn bindings_section_drives_profile_and_leaders() {
        let cfg = config(
            r#"
            [commands]
            terminal = "foot"

            [bindings]
            active_profile = "notion"
            leader = "alt"
            "#,
        );
        let (normal, resize) = bindings(&cfg);
        assert_eq!(mods_of(&normal, "Return", "spawn_terminal", None), ALT);
        assert_eq!(mods_of(&normal, "h", "focus", Some("left")), ALT);
        assert_eq!(mods_of(&resize, "r", "exit_resize_mode", None), ALT);
        assert_eq!(Leaders::from_config(&cfg).leader_mask(), ALT);
    }

    #[test]
    fn modifier_subscription_parses_aliases_and_roles() {
        let leaders = Leaders::default();
        let triggers = parse_modifier_subscription(
            "logo,mod4,mod1,control,mod3,mod5,secondary_leader,super",
            &leaders,
        )
        .unwrap();
        assert!(triggers.contains(&ModifierTrigger {
            mask: modifiers::MOD4,
            role: ModifierRole::Leader,
        }));
        assert!(triggers.contains(&ModifierTrigger {
            mask: modifiers::MOD1,
            role: ModifierRole::SecondaryLeader,
        }));
        assert!(triggers.contains(&ModifierTrigger {
            mask: modifiers::CTRL,
            role: ModifierRole::None,
        }));
        assert!(triggers.contains(&ModifierTrigger {
            mask: modifiers::MOD3,
            role: ModifierRole::None,
        }));
        assert!(triggers.contains(&ModifierTrigger {
            mask: modifiers::MOD5,
            role: ModifierRole::None,
        }));
        // Aliases and duplicate names collapse to the same trigger.
        assert_eq!(
            triggers
                .iter()
                .filter(|t| t.mask == modifiers::MOD4)
                .count(),
            1
        );
        assert_eq!(
            modifier_mask_name(modifiers::MOD4 | modifiers::CTRL),
            "ctrl+super"
        );
    }

    #[test]
    fn modifier_subscription_resolves_equivalent_expressions() {
        let cfg = config(
            r#"
            active_profile = "notion"
            leader = "alt"
            secondary_leader = "super"
            "#,
        );
        let leaders = Leaders::from_config(&cfg);
        let all = parse_modifier_subscription("super,secondary_leader,ctrl", &leaders).unwrap();
        let concrete = parse_modifier_subscription("super,ctrl", &leaders).unwrap();
        let functional = parse_modifier_subscription("secondary_leader,ctrl", &leaders).unwrap();
        assert_eq!(all, concrete);
        assert_eq!(all, functional);
        assert!(all.contains(&ModifierTrigger {
            mask: modifiers::MOD4,
            role: ModifierRole::SecondaryLeader,
        }));
    }

    #[test]
    fn modifier_subscription_combined_leader_is_one_group_trigger() {
        let cfg = config(
            r#"
            active_profile = "notion"
            leader = "ctrl+alt"
            secondary_leader = "super"
            "#,
        );
        let leaders = Leaders::from_config(&cfg);
        let leader = parse_modifier_subscription("leader", &leaders).unwrap();
        assert_eq!(
            leader,
            vec![ModifierTrigger {
                mask: modifiers::CTRL | modifiers::MOD1,
                role: ModifierRole::Leader,
            }]
        );
        // An individual component is not reported as the leader by itself.
        let ctrl = parse_modifier_subscription("ctrl", &leaders).unwrap();
        assert_eq!(
            ctrl,
            vec![ModifierTrigger {
                mask: modifiers::CTRL,
                role: ModifierRole::None,
            }]
        );
    }

    #[test]
    fn modifier_subscription_rejects_bad_expressions() {
        let leaders = Leaders::default();
        for bad in ["", "  ", "super,", ",ctrl", "super,,ctrl", "mod2", "hyper"] {
            assert!(
                parse_modifier_subscription(bad, &leaders).is_err(),
                "expected {bad:?} to be rejected"
            );
        }
    }
}
