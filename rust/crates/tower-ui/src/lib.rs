//! The Tower menu bar app: a native AppKit shell over the store the refresh
//! engine writes. See approved-design/mockup.txt for what the panel renders.

pub mod app;
pub mod dash;
pub mod dismiss;
pub mod feed;
pub mod hotkey;
mod login_command;
pub mod panel;
pub mod webpanel;
pub mod render;

pub use app::run;
