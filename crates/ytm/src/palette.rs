//! First pass at the app's look: calm, dark and neutral like an editor, with one
//! warm accent. Everything visual reads from here so the design can change in one place.

use gpui_kit::{Rgba, rgb, rgba};

pub fn bg() -> Rgba {
    rgb(0x0e0e10)
}
pub fn panel() -> Rgba {
    rgb(0x131316)
}
pub fn raised() -> Rgba {
    rgb(0x1a1a1e)
}
pub fn hover() -> Rgba {
    rgba(0xffffff0d)
}
pub fn active() -> Rgba {
    rgba(0xffffff17)
}
pub fn border() -> Rgba {
    rgb(0x222227)
}
pub fn text() -> Rgba {
    rgb(0xe8e6e3)
}
pub fn muted() -> Rgba {
    rgb(0x8b8990)
}
pub fn faint() -> Rgba {
    rgb(0x5a5960)
}
pub fn accent() -> Rgba {
    rgb(0xff6b4a)
}

/// Monospace for numbers and small labels, one of the app's quirks.
pub const MONO: &str = "Consolas";
