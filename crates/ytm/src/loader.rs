//! The loading indicator: the app icon's equalizer, playing.
//!
//! The bars are the icon's, in its three colors (blue, red, amber), each color a layer
//! shifted a little down and right as in the icon. While loading, a wave runs through the
//! bars, and every color layer plays exactly that wave, each a moment after the one in front
//! of it: amber leads, red follows, blue comes last, so the colors trail each other.

use std::{f32::consts::TAU, time::Duration};

use gpui_kit::*;

/// One form of the icon, in its 256-unit drawing.
struct Form {
    /// Each bar's x and its length at rest (without the round caps).
    bars: &'static [(f32, f32)],
    stroke: f32,
    /// How far each color layer sits from the middle one.
    shift: f32,
    /// The square, centred on the drawing, that holds every bar at full length.
    extent: f32,
}

/// Five bars, for anything from 28 px.
const LARGE: Form = Form {
    bars: &[(68., 44.), (98., 100.), (128., 64.), (158., 116.), (188., 32.)],
    stroke: 13.,
    shift: 5.5,
    extent: 150.,
};

/// Three thicker bars, which still read at the size of an icon.
const SMALL: Form = Form {
    bars: &[(84., 80.), (128., 120.), (172., 52.)],
    stroke: 20.,
    shift: 7.,
    extent: 160.,
};

/// The icon's colors, back to front, each with its side of the shift and how many steps
/// of [`ECHO`] it runs behind the front one.
const LAYERS: [(u32, f32, f32); 3] = [(0x3e63dd, -1., 2.), (0xe5484d, 0., 1.), (0xf5a524, 1., 0.)];
/// How far each color runs behind the one in front of it, as a share of a turn.
const ECHO: f32 = 0.08;

/// One turn of the wave.
const CYCLE: Duration = Duration::from_millis(1100);
/// How far apart neighbouring bars are in the wave, as a share of a turn.
const STAGGER: f32 = 0.13;
/// The shortest a bar gets, as a share of its length at rest.
const LOW: f32 = 0.3;

/// The loader at `size`, square. `id` tells loaders apart that share a parent.
pub fn logo_loader(id: impl Into<ElementId>, size: Pixels) -> AnyElement {
    let form = if size >= px(28.) { &LARGE } else { &SMALL };
    let unit = size.as_f32() / form.extent;
    let origin = 128. - form.extent / 2.;
    div()
        .relative()
        .flex_none()
        .size(size)
        .with_animation(id, Animation::new(CYCLE).repeat_synced(), move |d, t| {
            let mut d = d;
            for &(color, side, behind) in &LAYERS {
                // The same shift as in the icon, for every layer and all the time.
                let shift = form.shift * side;
                for (ix, &(x, rest)) in form.bars.iter().enumerate() {
                    let phase = t - ix as f32 * STAGGER - behind * ECHO;
                    let wave = 0.5 - 0.5 * (phase * TAU).cos();
                    let length = rest * (LOW + (1. - LOW) * wave);
                    let left = x + shift - form.stroke / 2. - origin;
                    let top = 128. + shift - (length + form.stroke) / 2. - origin;
                    d = d.child(
                        div()
                            .absolute()
                            .left(px(left * unit))
                            .top(px(top * unit))
                            .w(px(form.stroke * unit))
                            .h(px((length + form.stroke) * unit))
                            .rounded_full()
                            .bg(rgb(color)),
                    );
                }
            }
            d
        })
        .into_any_element()
}
