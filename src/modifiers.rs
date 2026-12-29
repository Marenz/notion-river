//! Modifier naming, subscription parsing, transition evaluation, and state.
//!
//! Modifier state is tracked for every seat by the window manager itself, so
//! internal features can react to leader presses even when no IPC subscriber
//! is connected. IPC modifier subscriptions are one consumer of these events.

use serde::Serialize;

use crate::bindings::{LEADER, Leaders, SECONDARY_LEADER, modifier_bit, modifiers};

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

/// One press/release event delivered to modifier consumers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ModifierEvent {
    pub state: &'static str,
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub key: String,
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
                let bit =
                    modifier_bit(&name).ok_or_else(|| format!("unknown modifier '{name}'"))?;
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

/// Compute the modifier events for one seat update.
pub fn modifier_transitions(
    old: u32,
    new: u32,
    triggers: &[ModifierTrigger],
) -> Vec<ModifierEvent> {
    let mut events = Vec::new();
    for trigger in triggers {
        if trigger.mask == 0 {
            continue;
        }
        let was_active = old & trigger.mask == trigger.mask;
        let is_active = new & trigger.mask == trigger.mask;
        if was_active == is_active {
            continue;
        }
        events.push(ModifierEvent {
            state: if is_active { "pressed" } else { "released" },
            kind: trigger.role.as_str(),
            key: modifier_mask_name(trigger.mask),
        });
    }
    events
}

/// Authoritative modifier state for one seat.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ModifierState {
    /// Current active modifier mask as reported by River.
    pub mask: u32,
    /// Whether at least one modifier update has been received for this seat.
    pub initialized: bool,
}

#[allow(dead_code)] // Helpers for future internal modifier-driven features.
impl ModifierState {
    /// Record a River modifier update and return the resulting state.
    pub fn update(&mut self, new: u32) {
        self.mask = new;
        self.initialized = true;
    }

    /// Whether all bits in `mask` are currently active. A combined trigger such
    /// as `ctrl+alt` is active only while every component key is held.
    pub fn is_active(&self, mask: u32) -> bool {
        self.initialized && mask != 0 && self.mask & mask == mask
    }

    /// Whether the configured leader is currently active.
    pub fn leader_active(&self, leaders: &Leaders) -> bool {
        self.is_active(leaders.leader_mask())
    }

    /// Whether the configured secondary leader is currently active.
    pub fn secondary_leader_active(&self, leaders: &Leaders) -> bool {
        self.is_active(leaders.secondary_leader_mask())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bindings::modifiers;
    use crate::config::Config;

    fn config(toml_str: &str) -> Config {
        toml::from_str(toml_str).unwrap()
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

    #[test]
    fn modifier_events_report_press_and_release() {
        let trigger = ModifierTrigger {
            mask: modifiers::MOD4,
            role: ModifierRole::Leader,
        };
        let triggers = [trigger];
        assert_eq!(
            modifier_transitions(0, modifiers::MOD4, &triggers),
            vec![ModifierEvent {
                state: "pressed",
                kind: "leader",
                key: "super".to_string(),
            }]
        );
        assert_eq!(
            modifier_transitions(modifiers::MOD4, 0, &triggers),
            vec![ModifierEvent {
                state: "released",
                kind: "leader",
                key: "super".to_string(),
            }]
        );
    }

    #[test]
    fn combined_leader_reports_only_when_all_keys_are_pressed() {
        let leader = ModifierTrigger {
            mask: modifiers::CTRL | modifiers::MOD1,
            role: ModifierRole::Leader,
        };
        let ctrl = ModifierTrigger {
            mask: modifiers::CTRL,
            role: ModifierRole::None,
        };

        assert_eq!(modifier_transitions(0, modifiers::CTRL, &[leader]), vec![]);
        assert_eq!(
            modifier_transitions(0, modifiers::CTRL, &[leader, ctrl]),
            vec![ModifierEvent {
                state: "pressed",
                kind: "none",
                key: "ctrl".to_string(),
            }]
        );
        assert_eq!(
            modifier_transitions(
                modifiers::CTRL,
                modifiers::CTRL | modifiers::MOD1,
                &[leader]
            ),
            vec![ModifierEvent {
                state: "pressed",
                kind: "leader",
                key: "ctrl+alt".to_string(),
            }]
        );
        assert_eq!(
            modifier_transitions(
                modifiers::CTRL | modifiers::MOD1,
                modifiers::MOD1,
                &[leader]
            ),
            vec![ModifierEvent {
                state: "released",
                kind: "leader",
                key: "ctrl+alt".to_string(),
            }]
        );
    }

    #[test]
    fn modifier_event_json_has_expected_fields() {
        let event = ModifierEvent {
            state: "pressed",
            kind: "secondary_leader",
            key: "alt".to_string(),
        };
        let value: serde_json::Value = serde_json::to_value(event).unwrap();
        assert_eq!(
            value,
            serde_json::json!({
                "state": "pressed",
                "type": "secondary_leader",
                "key": "alt",
            })
        );
    }

    #[test]
    fn modifier_state_tracks_combined_leader_and_requires_initialization() {
        let cfg = config(
            r#"
            active_profile = "notion"
            leader = "ctrl+alt"
            secondary_leader = "super"
            "#,
        );
        let leaders = Leaders::from_config(&cfg);
        let mut state = ModifierState::default();
        assert!(!state.leader_active(&leaders));

        state.update(modifiers::CTRL);
        assert!(!state.leader_active(&leaders));
        state.update(modifiers::CTRL | modifiers::MOD1);
        assert!(state.leader_active(&leaders));
        assert!(!state.secondary_leader_active(&leaders));
        state.update(modifiers::CTRL);
        assert!(!state.leader_active(&leaders));
        state.update(modifiers::MOD4);
        assert!(state.secondary_leader_active(&leaders));
    }
}
