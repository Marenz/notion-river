//! Modifier naming, subscription parsing, transition evaluation, and watched-bit state.
//!
//! River only reports changes for modifiers that are currently watched and
//! sends no initial modifier state. Per-seat state is therefore only known for
//! watched bits and remains unknown until the first update.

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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

    triggers.sort_by_key(|t| (t.mask, role_priority(t.role)));
    Ok(triggers)
}

/// Higher-priority role wins when the same modifier mask is requested more than
/// once (for example `super,leader`).
fn role_priority(role: ModifierRole) -> u8 {
    match role {
        ModifierRole::Leader => 0,
        ModifierRole::SecondaryLeader => 1,
        ModifierRole::None => 2,
    }
}

fn add_modifier_trigger(triggers: &mut Vec<ModifierTrigger>, trigger: ModifierTrigger) {
    if let Some(existing) = triggers.iter_mut().find(|t| t.mask == trigger.mask) {
        if role_priority(trigger.role) < role_priority(existing.role) {
            existing.role = trigger.role;
        }
    } else {
        triggers.push(trigger);
    }
}

/// Build an event for a trigger in the given active state.
fn modifier_event(trigger: &ModifierTrigger, active: bool) -> ModifierEvent {
    ModifierEvent {
        state: if active { "pressed" } else { "released" },
        kind: trigger.role.as_str(),
        key: modifier_mask_name(trigger.mask),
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
        events.push(modifier_event(trigger, is_active));
    }
    events
}

/// Current-state events emitted once when a modifier subscriber connects.
pub fn modifier_state_events(mask: u32, triggers: &[ModifierTrigger]) -> Vec<ModifierEvent> {
    triggers
        .iter()
        .filter(|trigger| trigger.mask != 0)
        .map(|trigger| modifier_event(trigger, mask & trigger.mask == trigger.mask))
        .collect()
}

/// Last known state of the watched modifier bits for one seat.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ModifierState {
    /// Last mask reported by River for watched bits (unknown until initialized).
    pub mask: u32,
    /// Whether a River modifier update has been received for this seat.
    pub initialized: bool,
}

impl ModifierState {
    /// Apply a River update and return the previous mask to diff from.
    ///
    /// River coalesces updates and only reports watched bits, so ongoing
    /// transitions must be derived from the tracked mask rather than River's
    /// `old` value. On the first update, `old` is the only available baseline.
    pub fn apply_update(&mut self, old: u32, new: u32) -> u32 {
        let previous = if self.initialized { self.mask } else { old };
        self.mask = new;
        self.initialized = true;
        previous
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
    fn duplicate_modifier_uses_explicit_role_priority() {
        let leaders = Leaders::default();
        let first = parse_modifier_subscription("super,leader", &leaders).unwrap();
        let second = parse_modifier_subscription("leader,super", &leaders).unwrap();
        assert_eq!(
            first,
            vec![ModifierTrigger {
                mask: modifiers::MOD4,
                role: ModifierRole::Leader,
            }]
        );
        assert_eq!(first, second);
    }

    #[test]
    fn modifier_state_events_report_current_press_or_release() {
        let triggers = [
            ModifierTrigger {
                mask: modifiers::MOD4,
                role: ModifierRole::Leader,
            },
            ModifierTrigger {
                mask: modifiers::CTRL,
                role: ModifierRole::None,
            },
        ];
        assert_eq!(
            modifier_state_events(modifiers::MOD4, &triggers),
            vec![
                ModifierEvent {
                    state: "pressed",
                    kind: "leader",
                    key: "super".to_string(),
                },
                ModifierEvent {
                    state: "released",
                    kind: "none",
                    key: "ctrl".to_string(),
                },
            ]
        );
    }

    #[test]
    fn transitions_use_tracked_state_not_river_old() {
        let trigger = ModifierTrigger {
            mask: modifiers::MOD4,
            role: ModifierRole::Leader,
        };

        // The first update initialises from River's old baseline.
        let mut state = ModifierState::default();
        let previous = state.apply_update(0, modifiers::MOD4);
        assert_eq!(previous, 0);
        assert_eq!(
            modifier_transitions(previous, modifiers::MOD4, &[trigger]),
            vec![ModifierEvent {
                state: "pressed",
                kind: "leader",
                key: "super".to_string(),
            }]
        );

        // The normal release diffs the tracked super mask down to 0.
        let previous = state.apply_update(modifiers::MOD4, 0);
        assert_eq!(previous, modifiers::MOD4);
        assert_eq!(state.mask, 0);
        assert_eq!(
            modifier_transitions(previous, 0, &[trigger]),
            vec![ModifierEvent {
                state: "released",
                kind: "leader",
                key: "super".to_string(),
            }]
        );

        // A coalesced Super tap arrives as old=super,new=0 after the tracked
        // state is already released. It must not emit a phantom release:
        // the tracked baseline is 0, not River's stale old=super.
        let previous = state.apply_update(modifiers::MOD4, 0);
        assert_eq!(previous, 0);
        assert!(modifier_transitions(previous, 0, &[trigger]).is_empty());
    }
}
