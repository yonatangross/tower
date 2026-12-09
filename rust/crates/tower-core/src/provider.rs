use serde::{Deserialize, Serialize};

/// Where a row's numbers come from. Ported from Providers.swift: the providers differ
/// in ways every surface must respect, so this is not cosmetic tagging.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Claude,
    Codex,
    Cursor,
    Openrouter,
    Typesafe,
    Muse,
    Devin,
    Agy,
    Pi,
}

impl Provider {
    /// Only Claude publishes a short rolling window.
    pub fn has_five_hour_window(self) -> bool {
        self == Provider::Claude
    }

    /// Lanes whose rows carry short and weekly windows under scoped labels.
    /// Cursor is not one: its row is the provider row, with its own pools.
    pub fn is_agent_lane(self) -> bool {
        matches!(self, Provider::Muse | Provider::Devin | Provider::Agy)
    }

    /// Whether a row competes for "which account do I use next". Money does not:
    /// spending credit is a different decision from spending a quota that refills.
    pub fn is_rankable(self) -> bool {
        matches!(self, Provider::Claude | Provider::Codex | Provider::Cursor)
    }

    /// What the primary window's meter is called. Every provider's main reading is
    /// stored in `weekly_pct`; the NAME is not shared. Cursor reports a billing month.
    pub fn primary_window_label(self) -> &'static str {
        match self {
            Provider::Claude | Provider::Codex | Provider::Openrouter => "7d",
            Provider::Cursor | Provider::Pi => "month",
            Provider::Typesafe | Provider::Devin => "day",
            Provider::Muse | Provider::Agy => "window",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Provider::Claude => "Claude Code",
            Provider::Codex => "Codex",
            Provider::Cursor => "Cursor",
            Provider::Openrouter => "OpenRouter",
            Provider::Typesafe => "TypeSafe",
            Provider::Muse => "Muse",
            Provider::Devin => "Devin",
            Provider::Agy => "Antigravity",
            Provider::Pi => "Pi",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Provider::Claude => "claude",
            Provider::Codex => "codex",
            Provider::Cursor => "cursor",
            Provider::Openrouter => "openrouter",
            Provider::Typesafe => "typesafe",
            Provider::Muse => "muse",
            Provider::Devin => "devin",
            Provider::Agy => "agy",
            Provider::Pi => "pi",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rankable_set_matches_swift() {
        assert!(Provider::Claude.is_rankable());
        assert!(Provider::Codex.is_rankable());
        assert!(Provider::Cursor.is_rankable());
        for p in [
            Provider::Openrouter,
            Provider::Typesafe,
            Provider::Muse,
            Provider::Devin,
            Provider::Agy,
            Provider::Pi,
        ] {
            assert!(!p.is_rankable(), "{p:?} must never rank");
        }
    }

    #[test]
    fn window_labels() {
        assert_eq!(Provider::Claude.primary_window_label(), "7d");
        assert_eq!(Provider::Cursor.primary_window_label(), "month");
        assert_eq!(Provider::Devin.primary_window_label(), "day");
        assert_eq!(Provider::Muse.primary_window_label(), "window");
    }

    #[test]
    fn serde_wire_names() {
        assert_eq!(serde_json::to_string(&Provider::Claude).unwrap(), "\"claude\"");
        assert_eq!(serde_json::to_string(&Provider::Openrouter).unwrap(), "\"openrouter\"");
        assert_eq!(
            serde_json::from_str::<Provider>("\"agy\"").unwrap(),
            Provider::Agy
        );
    }
}
