//! The app's look: calm and dark like an editor, with one accent the user picks. Everything visual
//! reads from here so the colors can change in one place.
//!
//! The window is a dark frame (title bar, sidebar, player bar) around one raised content
//! card; side panels are cards of their own.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::{App, Hsla, Rgba, px, rgb, rgba};

/// The accent as 0xRRGGBB; the user picks it in Settings.
static ACCENT: AtomicU32 = AtomicU32::new(0x7aa2ff);

pub fn set_accent(color: u32) {
    ACCENT.store(color & 0xffffff, Ordering::Relaxed);
}

/// Whether panels are see-through over the cover backdrop; a setting.
static GLASS: AtomicBool = AtomicBool::new(true);

pub fn set_glass(on: bool) {
    GLASS.store(on, Ordering::Relaxed);
}

/// The content card and side panels: frosted over the cover backdrop, solid without it.
pub fn glass() -> Rgba {
    if GLASS.load(Ordering::Relaxed) { with_alpha(bg(), 0x9e) } else { bg() }
}

/// The player dock, a little denser than the cards so its controls stay calm.
pub fn glass_dock() -> Rgba {
    if GLASS.load(Ordering::Relaxed) { with_alpha(raised(), 0xbd) } else { panel() }
}

/// The thin light edge that makes a pane read as glass.
pub fn glass_border() -> Rgba {
    wash(0x14)
}

/// Hands the palette to gpui-kit's theme, so its menus, fields, switches, sliders and
/// scrollbars wear the app's colors instead of the stock dark theme. Call it again after
/// the accent changes.
pub fn apply_theme(cx: &mut App) {
    let accent: Hsla = accent().into();
    // gpui-kit's own light or dark defaults first, outside `update`: setting the mode
    // inside it would reload the theme and drop the colors set there.
    Theme::change(if is_light() { ThemeMode::Light } else { ThemeMode::Dark }, None, cx);
    Theme::update(cx, |theme| {
        theme.background = bg().into();
        theme.foreground = text().into();
        theme.muted = raised().into();
        theme.muted_foreground = muted().into();
        theme.border = border_strong().into();
        theme.input = border_strong().into();
        // Menus and popovers sit on the same raised surface as the content's own cards;
        // the row under the pointer gets the same wash as rows everywhere else.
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
        theme.primary_hover = Hsla { l: (accent.l + 0.06).min(1.), ..accent };
        theme.primary_active = Hsla { l: (accent.l - 0.06).max(0.), ..accent };
        theme.primary_foreground = frame().into();
        theme.ring = accent;
        theme.caret = accent;
        theme.selection = Hsla { a: 0.3, ..accent };
        theme.slider_bar = accent;
        theme.slider_thumb = text().into();
        theme.switch = border_strong().into();
        theme.scrollbar_thumb = wash(0x26).into();
        theme.scrollbar_thumb_hover = wash(0x40).into();
        theme.title_bar = frame().into();
        theme.sidebar = frame().into();
        theme.radius = px(6.);
        theme.radius_lg = px(10.);
    });
}

/// One color theme: the dark surfaces and text; the accent is chosen on its own.
pub struct ThemeColors {
    pub name: &'static str,
    /// Dark text on light surfaces.
    pub light: bool,
    /// The color that marks what is active: the playing song, switched-on buttons.
    pub accent: u32,
    pub frame: u32,
    pub bg: u32,
    pub panel: u32,
    pub raised: u32,
    pub border: u32,
    pub border_strong: u32,
    pub text: u32,
    pub muted: u32,
    pub faint: u32,
}

/// The themes in Settings, in their order there: the dark ones, then the light ones.
pub const THEMES: &[ThemeColors] = &[
    ThemeColors { name: "Graphit", light: false, accent: 0x7aa2ff, frame: 0x0b0b0d, bg: 0x121215, panel: 0x131316, raised: 0x1a1a1e, border: 0x222227, border_strong: 0x2e2e34, text: 0xe8e6e3, muted: 0x8b8990, faint: 0x5a5960 },
    ThemeColors { name: "Mitternacht", light: false, accent: 0x8fb4ff, frame: 0x0a0d14, bg: 0x10141d, panel: 0x121722, raised: 0x19202d, border: 0x1f2735, border_strong: 0x2b3546, text: 0xe6eaf2, muted: 0x8590a6, faint: 0x566074 },
    ThemeColors { name: "Moos", light: false, accent: 0x5fd4b4, frame: 0x0a0d0b, bg: 0x111512, panel: 0x131814, raised: 0x1a201b, border: 0x222a24, border_strong: 0x2e3830, text: 0xe6ebe5, muted: 0x8a968c, faint: 0x5a665c },
    ThemeColors { name: "Espresso", light: false, accent: 0xf2b45b, frame: 0x0f0c0a, bg: 0x16120f, panel: 0x181411, raised: 0x211b17, border: 0x2a231e, border_strong: 0x382f28, text: 0xefe8e1, muted: 0x9c9085, faint: 0x6a5f56 },
    ThemeColors { name: "Pflaume", light: false, accent: 0xf08cb4, frame: 0x0e0b10, bg: 0x151118, panel: 0x17131a, raised: 0x201a24, border: 0x29212e, border_strong: 0x362c3c, text: 0xece6ef, muted: 0x968c9c, faint: 0x63596a },
    ThemeColors { name: "Kohle", light: false, accent: 0xf2f2f2, frame: 0x000000, bg: 0x0a0a0a, panel: 0x0c0c0c, raised: 0x151515, border: 0x1c1c1c, border_strong: 0x282828, text: 0xededed, muted: 0x8a8a8a, faint: 0x555555 },
    ThemeColors { name: "Papier", light: true, accent: 0x2f6fe4, frame: 0xefece7, bg: 0xfbfaf8, panel: 0xf6f4f0, raised: 0xffffff, border: 0xe2ded7, border_strong: 0xd2cdc5, text: 0x1d1c1a, muted: 0x67645f, faint: 0x9b978f },
    ThemeColors { name: "Nebel", light: true, accent: 0x13866f, frame: 0xebeef1, bg: 0xf8f9fb, panel: 0xf2f4f7, raised: 0xffffff, border: 0xdde2e8, border_strong: 0xccd3db, text: 0x1a1d22, muted: 0x626b78, faint: 0x97a0ac },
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

/// The frame: title bar, sidebar and player bar sit directly on it.
pub fn frame() -> Rgba {
    rgb(theme().frame)
}
/// The content card and side panels.
pub fn bg() -> Rgba {
    rgb(theme().bg)
}
pub fn panel() -> Rgba {
    rgb(theme().panel)
}
/// Fields, menus and cards inside the content.
pub fn raised() -> Rgba {
    rgb(theme().raised)
}
pub fn hover() -> Rgba {
    wash(0x0d)
}
pub fn active() -> Rgba {
    wash(0x17)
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

/// A surface color with an alpha (0..=255), for see-through layers over the backdrop.
pub fn with_alpha(color: Rgba, alpha: u8) -> Rgba {
    Rgba { a: alpha as f32 / 255., ..color }
}
pub fn accent() -> Rgba {
    rgb(ACCENT.load(Ordering::Relaxed))
}
/// The accent as a wash behind highlighted things.
pub fn accent_soft() -> Rgba {
    rgba((ACCENT.load(Ordering::Relaxed) << 8) | 0x1f)
}
/// The empty part of progress and volume bars.
pub fn track() -> Rgba {
    wash(0x1f)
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
