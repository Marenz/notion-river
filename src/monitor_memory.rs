//! Stable physical monitor identity.
//!
//! Computes a strict, port-independent key for a connected `Output` (EDID
//! description with wlroots's trailing `(connector)` stripped, falling back to
//! the connector name only for built-in panels like `eDP-*`). Used to detect
//! connected-monitor topology changes and to key one-time restart workspace
//! restoration in `state.rs`.

use crate::workspace::Output;

/// Stable identifier for a physical monitor.
///
/// Strict: only returns Some when the output has a *stable* identity that
/// survives port changes and resolution changes. There is intentionally no
/// geometry fallback — geometry is not identity. With two monitors of the same
/// resolution (common at home: dual 4K), a geometry key collides between them
/// and corrupts placement decisions.
///
/// Preference order:
/// 1. EDID description with the trailing `(connector)` suffix stripped, since
///    wlroots appends the current connector to the description string.
/// 2. Connector name only for built-in panels (`eDP-*`, `LVDS-*`, `DSI-*`),
///    which are physically tied to their connector. External monitor connector
///    names are not stable identity (you can plug into any port).
///
/// Returns None for outputs whose Wayland metadata hasn't fully arrived yet.
/// Callers must treat None as "defer the decision until later".
pub fn monitor_key(output: &Output) -> Option<String> {
    if let Some(desc) = output.description.as_deref() {
        let trimmed = strip_connector_suffix(desc).trim();
        if !trimmed.is_empty() {
            return Some(format!("edid:{trimmed}"));
        }
    }
    if let Some(name) = output.name.as_deref()
        && is_builtin_connector(name)
    {
        return Some(format!("conn:{name}"));
    }
    None
}

/// True if the connector name belongs to a built-in panel that is physically
/// tied to this connector. Unlike DP-* / HDMI-* connectors, these don't get
/// reassigned across replug, so the connector name is a stable identity.
fn is_builtin_connector(name: &str) -> bool {
    name.starts_with("eDP-") || name.starts_with("LVDS-") || name.starts_with("DSI-")
}

/// Strip a trailing `" (connector)"` suffix added by wlroots so that replugging
/// into a different port keeps the same identity. Matches
/// [`crate::monitors::canonical_descriptor`].
fn strip_connector_suffix(desc: &str) -> &str {
    let trimmed = desc.trim();
    if let Some(open) = trimmed.rfind(" (")
        && trimmed.ends_with(')')
        && trimmed[open + 2..trimmed.len() - 1]
            .chars()
            .all(|c| c.is_alphanumeric() || c == '-')
    {
        return trimmed[..open].trim();
    }
    trimmed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::OutputId;

    fn output(name: Option<&str>, desc: Option<&str>, w: i32, h: i32) -> Output {
        let mut o = Output::new(OutputId(1));
        o.name = name.map(str::to_owned);
        o.description = desc.map(str::to_owned);
        o.width = w;
        o.height = h;
        o
    }

    #[test]
    fn description_strips_connector_suffix() {
        let o = output(
            Some("DP-2"),
            Some("LG Electronics LG HDR 4K 503NTWG54001 (DP-2)"),
            2560,
            1440,
        );
        assert_eq!(
            monitor_key(&o).as_deref(),
            Some("edid:LG Electronics LG HDR 4K 503NTWG54001"),
        );
    }

    #[test]
    fn description_keeps_full_string_without_suffix() {
        let o = output(Some("DP-2"), Some("Some Monitor X1"), 2560, 1440);
        assert_eq!(monitor_key(&o).as_deref(), Some("edid:Some Monitor X1"));
    }

    #[test]
    fn description_keeps_non_connector_parenthetical() {
        let o = output(
            Some("DP-2"),
            Some("Some Monitor (27 inch) (DP-2)"),
            2560,
            1440,
        );
        assert_eq!(
            monitor_key(&o).as_deref(),
            Some("edid:Some Monitor (27 inch)")
        );
    }

    #[test]
    fn monitor_key_returns_none_for_geometry_only() {
        let o = output(None, None, 2560, 1440);
        assert_eq!(monitor_key(&o), None);
    }

    #[test]
    fn monitor_key_returns_none_for_external_connector_only() {
        let o = output(Some("DP-2"), None, 2560, 1440);
        assert_eq!(monitor_key(&o), None);
    }

    #[test]
    fn monitor_key_returns_some_for_builtin_connector_only() {
        let o = output(Some("eDP-1"), None, 2560, 1440);
        assert_eq!(monitor_key(&o).as_deref(), Some("conn:eDP-1"));
    }

    #[test]
    fn returns_none_without_anything() {
        let o = output(None, None, 0, 0);
        assert_eq!(monitor_key(&o), None);
    }
}
