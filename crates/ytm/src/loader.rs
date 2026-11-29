//! The loading indicator: the app icon's equalizer, playing, in one quiet color.
//!
//! The bars are the icon's. While loading, a wave runs through them from left to right,
//! each bar a moment after its neighbour.

use std::{f32::consts::TAU, time::Duration};

use gpui_kit::*;

use crate::palette as p;

/// One form of the icon, in its 256-unit drawing.
struct Form {
    /// Each bar's x and its length at rest (without the round caps).
    bars: &'static [(f32, f32)],
    stroke: f32,
    /// The square, centred on the drawing, that holds every bar at full length.
    extent: f32,
}

/// Five bars, for anything from 28 px.
const LARGE: Form = Form {
    bars: &[(68., 44.), (98., 100.), (128., 64.), (158., 116.), (188., 32.)],
    stroke: 13.,
    extent: 136.,
};

/// Three thicker bars, which still read at the size of an icon.
const SMALL: Form = Form {
    bars: &[(84., 80.), (128., 120.), (172., 52.)],
    stroke: 20.,
    extent: 144.,
};

/// One turn of the wave.
const CYCLE: Duration = Duration::from_millis(1100);
/// How far apart neighbouring bars are in the wave, as a share of a turn.
const STAGGER: f32 = 0.13;
/// The shortest a bar gets, as a share of its length at rest.
const LOW: f32 = 0.3;

/// The loader at `size`, square, in the muted text color. `id` tells loaders apart that
/// share a parent.
pub fn logo_loader(id: impl Into<ElementId>, size: Pixels) -> AnyElement {
    logo_loader_in(id, size, p::muted())
}

/// The loader in `color`, for places with a background of their own (the play button).
pub fn logo_loader_in(id: impl Into<ElementId>, size: Pixels, color: Rgba) -> AnyElement {
    let form = if size >= px(28.) { &LARGE } else { &SMALL };
    let unit = size.as_f32() / form.extent;
    let origin = 128. - form.extent / 2.;
    div()
        .relative()
        .flex_none()
        .size(size)
        .with_animation(id, Animation::new(CYCLE).repeat_synced(), move |d, t| {
            d.children(form.bars.iter().enumerate().map(|(ix, &(x, rest))| {
                let wave = 0.5 - 0.5 * ((t - ix as f32 * STAGGER) * TAU).cos();
                let length = rest * (LOW + (1. - LOW) * wave);
                div()
                    .absolute()
                    .left(px((x - form.stroke / 2. - origin) * unit))
                    .top(px((128. - (length + form.stroke) / 2. - origin) * unit))
                    .w(px(form.stroke * unit))
                    .h(px((length + form.stroke) * unit))
                    .rounded_full()
                    .bg(color)
            }))
        })
        .into_any_element()
}
