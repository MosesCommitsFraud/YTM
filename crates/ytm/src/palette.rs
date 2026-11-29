//! The app's look: calm like an editor, with one accent per theme. Everything visual reads
//! from here so the colors can change in one place.
//!
//! Three surfaces stack up, each a small step further forward: the frame (title bar and
//! player bar sit right on it), the sidebar card, and the content card. On dark themes a
//! step forward is a step lighter, on light themes a step whiter, so the content is always
//! the "paper" and the frame always the table under it. Menus and dialogs float one step
//! above the content.

use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::{App, Hsla, Rgba, px, rgb, rgba};

/// The accent as 0xRRGGBB; it comes with the theme.
static ACCENT: AtomicU32 = AtomicU32::new(0x7aa2ff);

pub fn set_accent(color: u32) {
    ACCENT.store(color & 0xffffff, Ordering::Relaxed);
}

/// The thin edge around the cards.
pub fn glass_border() -> Rgba {
    if is_light() { wash(0x12) } else { wash(0x10) }
}

/// Hands the palette to gpui-kit's theme, so its menus, fields, switches, sliders and
/// scrollbars wear the app's colors instead of the stock dark theme. Call it again after
/// the theme changes.
pub fn apply_theme(cx: &mut App) {
    let accent: Hsla = accent().into();
    // gpui-kit's own light or dark defaults first, outside `update`: setting the mode
    // inside it would reload the theme and drop the colors set there.
    Theme::change(if is_light() { ThemeMode::Light } else { ThemeMode::Dark }, None, cx);
    Theme::update(cx, |theme| {
        theme.background = bg().into();
        theme.foreground = text().into();
        theme.muted = control().into();
        theme.muted_foreground = muted().into();
        theme.border = border_strong().into();
        theme.input = border_strong().into();
        // Menus and popovers float one step above the content.
        theme.popover = raised().into();
        theme.popover_foreground = text().into();
        theme.accent = active().into();
        theme.accent_foreground = text().into();
        theme.secondary = hover().into();
        theme.secondary_hover = active().into();
        theme.secondary_active = active().into();
        theme.secondary_foreground = text().into();
        theme.list_hover = hover().into();
        theme.list_active = accent_soft().into();
        theme.primary = accent;
        // A filled button changes toward the page under the pointer: darker on light
        // themes, lighter on dark ones, so the hover shows on both.
        let step = if is_light() { -0.08 } else { 0.06 };
        theme.primary_hover = Hsla { l: (accent.l + step).clamp(0., 1.), ..accent };
        theme.primary_active = Hsla { l: (accent.l + 2. * step).clamp(0., 1.), ..accent };
        theme.primary_foreground = on_accent().into();
        // No focus outline around clicked buttons and fields: the app is used with the
        // mouse, and the outline made it look like a web page.
        theme.ring = Hsla { a: 0., ..accent };
        theme.focus_ring = false;
        theme.caret = accent;
        theme.selection = Hsla { a: 0.3, ..accent };
        theme.slider_bar = accent;
        theme.slider_thumb = text().into();
        theme.switch = border_strong().into();
        theme.scrollbar_thumb = wash(0x26).into();
        theme.scrollbar_thumb_hover = wash(0x40).into();
        theme.title_bar = frame().into();
        theme.sidebar = panel().into();
        theme.radius = px(6.);
        theme.radius_lg = px(10.);
    });
}

/// One color theme: its surfaces, text and accent.
pub struct ThemeColors {
    pub name: &'static str,
    /// Dark text on light surfaces.
    pub light: bool,
    /// The color that marks what is active: the playing song, switched-on buttons.
    pub accent: u32,
    /// Title bar, player bar and the gaps between the cards.
    pub frame: u32,
    /// The sidebar card.
    pub panel: u32,
    /// The content card and the side panels.
    pub bg: u32,
    /// Menus, dialogs, the selected part of a switch: one step above the content.
    pub raised: u32,
    pub border: u32,
    pub border_strong: u32,
    pub text: u32,
    pub muted: u32,
    pub faint: u32,
}

/// The themes in Settings, in their order there: the dark ones, then the light ones.
pub const THEMES: &[ThemeColors] = &[
    ThemeColors { name: "Graphit", light: false, accent: 0x7aa2ff, frame: 0x09090b, panel: 0x0f0f12, bg: 0x141417, raised: 0x1c1c20, border: 0x232328, border_strong: 0x303036, text: 0xe8e6e3, muted: 0x8b8990, faint: 0x5a5960 },
    ThemeColors { name: "Mitternacht", light: false, accent: 0x8fb4ff, frame: 0x080b11, panel: 0x0d121b, bg: 0x111722, raised: 0x19202d, border: 0x1f2735, border_strong: 0x2b3546, text: 0xe6eaf2, muted: 0x8590a6, faint: 0x566074 },
    ThemeColors { name: "Moos", light: false, accent: 0x5fd4b4, frame: 0x080a09, panel: 0x0e120f, bg: 0x121713, raised: 0x1a201b, border: 0x222a24, border_strong: 0x2e3830, text: 0xe6ebe5, muted: 0x8a968c, faint: 0x5a665c },
    ThemeColors { name: "Espresso", light: false, accent: 0xf2b45b, frame: 0x0c0a08, panel: 0x13100d, bg: 0x181411, raised: 0x211b17, border: 0x2a231e, border_strong: 0x382f28, text: 0xefe8e1, muted: 0x9c9085, faint: 0x6a5f56 },
    ThemeColors { name: "Pflaume", light: false, accent: 0xf08cb4, frame: 0x0b090d, panel: 0x120f15, bg: 0x17131a, raised: 0x201a24, border: 0x29212e, border_strong: 0x362c3c, text: 0xece6ef, muted: 0x968c9c, faint: 0x63596a },
    ThemeColors { name: "Kohle", light: false, accent: 0xf2f2f2, frame: 0x000000, panel: 0x0a0a0a, bg: 0x0f0f0f, raised: 0x181818, border: 0x1e1e1e, border_strong: 0x2a2a2a, text: 0xededed, muted: 0x8a8a8a, faint: 0x555555 },
    // The light themes take the app icon's colors: its blue or its red, on white or on its
    // cream ground. On Creme and Mohn the sidebar is close to the icon's cream (#f6efe2) and
    // the content a step lighter, about as light as Kreide feels.
    ThemeColors { name: "Kreide", light: true, accent: 0x3e63dd, frame: 0xefeff1, panel: 0xf7f7f8, bg: 0xffffff, raised: 0xffffff, border: 0xe4e4e7, border_strong: 0xd4d4d8, text: 0x18181b, muted: 0x5f5f68, faint: 0x9a9aa3 },
    ThemeColors { name: "Creme", light: true, accent: 0x3e63dd, frame: 0xf1e9da, panel: 0xf7f1e6, bg: 0xfcf9f3, raised: 0xfffdf9, border: 0xe6dccb, border_strong: 0xd6c9b2, text: 0x221d17, muted: 0x6a5f50, faint: 0x9c8f7a },
    ThemeColors { name: "Mohn", light: true, accent: 0xd8383e, frame: 0xf1e9da, panel: 0xf7f1e6, bg: 0xfcf9f3, raised: 0xfffdf9, border: 0xe6dccb, border_strong: 0xd6c9b2, text: 0x221d17, muted: 0x6a5f50, faint: 0x9c8f7a },
];

static THEME: AtomicUsize = AtomicUsize::new(0);

/// Picks the theme by its index in [`THEMES`]; call `apply_theme` after.
pub fn set_theme(index: usize) {
    THEME.store(index.min(THEMES.len() - 1), Ordering::Relaxed);
    set_accent(theme().accent);
}

/// Whether the current theme is a light one.
pub fn is_light() -> bool {
    theme().light
}

/// A see-through tint that lifts things off the surface: white on dark themes, black on
/// light ones. `alpha` is 0..=255.
pub fn wash(alpha: u8) -> Rgba {
    let base: u32 = if is_light() { 0x000000 } else { 0xffffff };
    rgba((base << 8) | alpha as u32)
}

fn theme() -> &'static ThemeColors {
    &THEMES[THEME.load(Ordering::Relaxed).min(THEMES.len() - 1)]
}

/// The frame: title bar and player bar sit directly on it.
pub fn frame() -> Rgba {
    rgb(theme().frame)
}
/// The sidebar card.
pub fn panel() -> Rgba {
    rgb(theme().panel)
}
/// The content card and side panels.
pub fn bg() -> Rgba {
    rgb(theme().bg)
}
/// Menus, dialogs and cards inside the content.
pub fn raised() -> Rgba {
    rgb(theme().raised)
}
/// Fields and switches at rest: a white well on light themes, a faint lift on dark ones.
pub fn control() -> Rgba {
    if is_light() { raised() } else { wash(0x0b) }
}
/// The row or button under the pointer; light themes need a firmer wash to show at all.
pub fn hover() -> Rgba {
    if is_light() { wash(0x0f) } else { wash(0x0d) }
}
/// The selected row.
pub fn active() -> Rgba {
    if is_light() { wash(0x1a) } else { wash(0x17) }
}
pub fn border() -> Rgba {
    rgb(theme().border)
}
pub fn border_strong() -> Rgba {
    rgb(theme().border_strong)
}
pub fn text() -> Rgba {
    rgb(theme().text)
}
pub fn muted() -> Rgba {
    rgb(theme().muted)
}
pub fn faint() -> Rgba {
    rgb(theme().faint)
}

/// A surface color with an alpha (0..=255), for see-through layers.
pub fn with_alpha(color: Rgba, alpha: u8) -> Rgba {
    Rgba { a: alpha as f32 / 255., ..color }
}
pub fn accent() -> Rgba {
    rgb(ACCENT.load(Ordering::Relaxed))
}
/// Text and icons on the accent: dark on a light accent, white on a dark one.
pub fn on_accent() -> Rgba {
    let c = accent();
    let luma = 0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b;
    if luma > 0.6 { rgb(0x0b0b0d) } else { rgb(0xffffff) }
}
/// The accent as a wash behind highlighted things.
pub fn accent_soft() -> Rgba {
    rgba((ACCENT.load(Ordering::Relaxed) << 8) | 0x1f)
}
/// The empty part of progress and volume bars.
pub fn track() -> Rgba {
    if is_light() { wash(0x1a) } else { wash(0x24) }
}
pub fn good() -> Rgba {
    rgb(0x4ade80)
}
/// The close button of the window, as Windows draws it.
pub fn close_hover() -> Rgba {
    rgb(0xc42b1c)
}

/// The app's typeface, built in (see `register_fonts` in app.rs).
pub const FONT: &str = "Onest";

/// Monospace for numbers and small labels, one of the app's quirks.
pub const MONO: &str = "Consolas";
