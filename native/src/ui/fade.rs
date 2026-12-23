//! Colour transitions: hover, selection and other on/off states fade
//! instead of snapping. GPUI has no CSS transitions, so each element's
//! state is remembered here by id, and drawing reads how far its current
//! transition has got. `pump` redraws the window for the length of one.
//!
//! - `state(id, on)` records a change of `on` and returns the eased
//!   progress (0 = off, 1 = on), continuing from where a reversed
//!   transition was. An element seen for the first time starts settled.
//! - `hover(id)` is an `on_hover` handler that records the pointer.
//! - `mix(a, b, p)` blends two opaque colours; `mix_rgba` any two, with
//!   `clear(c)` for a background that fades in from nothing.

use std::cell::RefCell;
use std::collections::HashMap;
use std::time::{Duration, Instant};

use gpui::{App, Rgba, SharedString, Window};
#[cfg(test)]
use gpui::rgba;

pub const DURATION: Duration = Duration::from_millis(160);

thread_local! {
    static STATES: RefCell<HashMap<SharedString, (bool, Instant)>> = RefCell::new(HashMap::new());
    static HOVERED: RefCell<Option<SharedString>> = const { RefCell::new(None) };
}

fn ease(t: f32) -> f32 {
    // ease-out cubic
    1. - (1. - t).powi(3)
}

fn raw(on: bool, at: Instant) -> f32 {
    let t = (at.elapsed().as_secs_f32() / DURATION.as_secs_f32()).clamp(0., 1.);
    if on { t } else { 1. - t }
}

/// The eased progress of `id` towards `on`, recording a change.
pub fn state(id: &SharedString, on: bool) -> f32 {
    STATES.with(|s| {
        let mut s = s.borrow_mut();
        let now = Instant::now();
        let (was, at) = *s.entry(id.clone()).or_insert((on, now - DURATION));
        if was != on {
            // Continue from where the last transition was, reversed.
            let p = raw(was, at);
            let done = if on { p } else { 1. - p };
            s.insert(id.clone(), (on, now - DURATION.mul_f32(done)));
            return ease(if on { done } else { 1. - done });
        }
        ease(raw(on, at))
    })
}

/// Whether the pointer is over `id`.
pub fn hovered(id: &SharedString) -> bool {
    HOVERED.with(|h| h.borrow().as_ref() == Some(id))
}

/// The progress of `id`'s hover transition.
pub fn hover_state(id: &SharedString) -> f32 {
    state(&SharedString::from(format!("hover:{id}")), hovered(id))
}

/// An `on_hover` handler for `id`: records the pointer and animates.
pub fn hover(id: SharedString) -> impl Fn(&bool, &mut Window, &mut App) + 'static {
    move |over, window, cx| {
        HOVERED.with(|h| {
            let mut h = h.borrow_mut();
            if *over {
                *h = Some(id.clone());
            } else if h.as_ref() == Some(&id) {
                *h = None;
            }
        });
        pump(window, cx);
    }
}

/// Redraws the window every frame for one transition.
pub fn pump(window: &mut Window, cx: &mut App) {
    let handle = window.window_handle();
    let frames = (DURATION.as_millis() / 16 + 2) as usize;
    cx.spawn(async move |cx| {
        for _ in 0..frames {
            cx.background_executor().timer(Duration::from_millis(16)).await;
            if handle.update(cx, |_, window, _| window.refresh()).is_err() {
                return;
            }
        }
    })
    .detach();
}

/// Two opaque colours (0xRRGGBB), `a` blended towards `b` by `p`.
pub fn mix(a: u32, b: u32, p: f32) -> Rgba {
    mix_rgba(gpui::rgb(a), gpui::rgb(b), p)
}

/// `c` (0xRRGGBB) fully transparent, to fade a background in from nothing.
pub fn clear(c: u32) -> Rgba {
    Rgba { a: 0., ..gpui::rgb(c) }
}

/// Two colours already made, blended.
pub fn mix_rgba(a: Rgba, b: Rgba, p: f32) -> Rgba {
    let p = p.clamp(0., 1.);
    Rgba { r: a.r + (b.r - a.r) * p, g: a.g + (b.g - a.g) * p, b: a.b + (b.b - a.b) * p, a: a.a + (b.a - a.a) * p }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_elements_start_settled_and_changes_animate() {
        let id = SharedString::from("t1");
        assert_eq!(state(&id, false), 0.);
        let p = state(&id, true);
        assert!(p < 0.2, "{p}");
        std::thread::sleep(DURATION + Duration::from_millis(20));
        assert_eq!(state(&id, true), 1.);
        let fresh = SharedString::from("t2");
        assert_eq!(state(&fresh, true), 1.);
    }

    #[test]
    fn colours_blend() {
        assert_eq!(mix(0x000000, 0xffffff, 0.), rgba(0x000000ff));
        assert_eq!(mix(0x000000, 0xffffff, 1.), rgba(0xffffffff));
        let half = mix_rgba(clear(0x202020), gpui::rgb(0x202020), 0.5);
        assert!((half.a - 0.5).abs() < 1e-6 && (half.r - gpui::rgb(0x202020).r).abs() < 1e-6);
    }
}
