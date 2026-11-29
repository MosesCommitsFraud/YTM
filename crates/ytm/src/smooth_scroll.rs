//! Smooth wheel scrolling for the whole window.
//!
//! A mouse wheel reports notches, and GPUI moves a list by a whole notch at once: it jumps.
//! Here every notch is caught before any list sees it and handed out again over the next
//! frames, as small pixel steps that ease out, the way a browser scrolls. Trackpads and
//! touch already send pixels and pass through untouched, and so does Ctrl+wheel.

use std::{cell::RefCell, time::Instant};

use gpui_kit::*;

/// Pixels per wheel line: Windows' three lines a notch make the 100 px a browser scrolls.
const LINE: f32 = 100. / 3.;
/// How fast what is left of a scroll drains, as a time constant in seconds. One notch
/// moves most of the way in about 150 ms and settles in about 300 ms.
const TAU: f32 = 0.06;
/// Below this much left, the rest goes in one step.
const REST: f32 = 0.5;

#[derive(Default)]
struct State {
    /// Still to scroll, in pixels.
    pending: (f32, f32),
    modifiers: Modifiers,
    /// When the last step went out.
    last: Option<Instant>,
    /// A frame callback is scheduled.
    running: bool,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::default();
}

/// Put this anywhere in the window, once: it takes over the wheel for everything in it.
pub fn smooth_scroll() -> impl IntoElement {
    canvas(
        |_, _, _| {},
        |_, _, window, _| {
            window.on_mouse_event(|event: &ScrollEvent, phase, window, cx| {
                if phase != DispatchPhase::Capture {
                    return;
                }
                let ScrollDelta::Lines(lines) = event.delta else { return };
                if event.source != ScrollSource::Pointer || event.modifiers.control || cx.reduce_motion() {
                    return;
                }
                cx.stop_propagation();
                let start = STATE.with_borrow_mut(|state| {
                    let (dx, dy) = (lines.x * LINE, lines.y * LINE);
                    // Turning the wheel the other way drops what was left.
                    if state.pending.0 * dx < 0. {
                        state.pending.0 = 0.;
                    }
                    if state.pending.1 * dy < 0. {
                        state.pending.1 = 0.;
                    }
                    state.pending.0 += dx;
                    state.pending.1 += dy;
                    state.modifiers = event.modifiers;
                    let start = !state.running;
                    if start {
                        state.running = true;
                        state.last = Some(Instant::now());
                    }
                    start
                });
                if start {
                    window.on_next_frame(step);
                }
            });
        },
    )
    .absolute()
    .size_0()
}

/// Hands out this frame's share of the scroll, and asks for the next frame while some is left.
fn step(window: &mut Window, cx: &mut App) {
    let now = Instant::now();
    let (delta, modifiers, more) = STATE.with_borrow_mut(|state| {
        let dt = state.last.map_or(0., |last| (now - last).as_secs_f32());
        state.last = Some(now);
        let keep = (-dt / TAU).exp();
        let take = |left: &mut f32| {
            let rest = *left * keep;
            let step = if rest.abs() < REST { *left } else { *left - rest };
            *left -= step;
            step
        };
        let delta = (take(&mut state.pending.0), take(&mut state.pending.1));
        let more = state.pending != (0., 0.);
        state.running = more;
        (delta, state.modifiers, more)
    });
    if delta != (0., 0.) {
        window.dispatch_event(
            PlatformInput::Scroll(ScrollEvent {
                position: window.mouse_position(),
                delta: ScrollDelta::Pixels(point(px(delta.0), px(delta.1))),
                modifiers,
                touch_phase: TouchPhase::Moved,
                source: ScrollSource::Pointer,
            }),
            cx,
        );
    }
    if more {
        window.on_next_frame(step);
    }
}
