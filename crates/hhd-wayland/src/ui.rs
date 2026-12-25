//! The widget toolkit lives in the shared `waygui` crate
//! (`../../../waypaint/crates/waygui`, sibling checkout) so hhd,
//! waypad and waypaint use one implementation instead of vendored
//! copies. This module re-exports it under the historical path.
//! (waygui is the waypad-evolved superset of the original hhd
//! toolkit: modal press gating, menu keyboard selection, scaled
//! font cache; hhd never sets `modal`, so behaviour is unchanged.)

pub use waygui::*;
