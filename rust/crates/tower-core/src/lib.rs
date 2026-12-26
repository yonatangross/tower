//! tower-core: the Tower domain model with no IO.
//!
//! Ported from the Swift implementation (Sources/Tower/Core.swift and the provider
//! semantics in Sources/Tower/Providers.swift). The invariants that make Tower Tower:
//!
//! - A reading Tower could not take is unknown, never zero.
//! - A window is live only when its capture is under 15 minutes old.
//! - A seat is recommendable only when every ranked window is live.
//! - 95 percent used is capped.
//! - A stale row is an action (switch into it and refresh), not a wait.
//! - Money and agent lanes never rank against resetting quota.
//! - An optional free reset never advances an ordinary window by itself.

pub mod advice;
pub mod pace;
pub mod chrome;
pub mod alerts;
pub mod persist;
pub mod provider;
pub mod resets;
pub mod snapshot;

pub use advice::{
    advise, next_window_expiry, no_better, partition, reopening, switch_away, Advice,
    BindingLimit, BindingQuota, SwitchAway, SWITCH_THRESHOLD_DEFAULT_PCT,
};
pub use alerts::{
    evaluate_rail, evaluate_thresholds, menubar_glyph, rail_level, Alert, RailCrossing, RailLevel,
    RAIL_AMBER_MARK, RAIL_RED_MARK, THRESHOLD_LEVELS,
};
pub use chrome::{
    account_emails, join_profiles, parse_local_state_rows, ChromeProfileHint, ProfileRow,
};
pub use provider::Provider;
pub use snapshot::{
    age_of, age_str, cursor_needs_connect, AccountSnapshot, AppleTime, CursorPool, RestReason,
    RestRule, ScopedLimit, Trust, APPLE_EPOCH_OFFSET, CAPPED_PCT, FRESHNESS_TTL,
    NEEDS_LOGIN_TEXT, RESTING_STALE_TTL,
};

pub use persist::normalized_for_persistence;
