//! The Tower menu bar app: a native AppKit shell over the store the refresh
//! engine writes. See approved-design/mockup.txt for what the panel renders.

pub mod app;
pub mod dash;
pub mod feed;
pub mod webpanel;
pub mod render;

pub use app::run;
