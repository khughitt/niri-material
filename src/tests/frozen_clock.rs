//! The fixture's output on a frozen clock: opening a window, freezing the
//! clock at an instant, gaining focus at one, and rendering and comparing
//! frames.

use std::time::Duration;

use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::utils::{Physical, Scale, Size, Transform};
use wayland_client::protocol::wl_surface::WlSurface;

use super::client::ClientId;
use super::*;
use crate::niri::OutputRenderElements;
use crate::render_helpers::{render_to_vec, RenderCtx, RenderTarget};

/// Opens a toplevel of `(w, h)` filled with `content` (ARGB) and maps it.
pub(super) fn open(f: &mut Fixture, id: ClientId, (w, h): (u16, u16), content: u32) -> WlSurface {
    let window = f.client(id).create_window();
    let surface = window.surface.clone();
    window.commit();
    f.roundtrip(id);
    let window = f.client(id).window(&surface);
    window.attach_new_shm_buffer(content);
    window.set_size(w, h);
    window.ack_last_and_commit();
    f.double_roundtrip(id);
    surface
}

/// Freezes the clock at `time`, whatever its rate and offset were.
pub(super) fn set_time(f: &mut Fixture, time: Duration) {
    let niri = f.niri();
    let now = niri.clock.now();
    niri.clock.set_unadjusted(now);
    let _ = niri.clock.now();
    niri.clock.set_unadjusted(Duration::ZERO);
    niri.clock.set_rate(1.0);
    let _ = niri.clock.now();
    niri.clock.set_unadjusted(time);
    let _ = niri.clock.now();
    niri.clock.set_rate(0.0);
}

/// Moves focus left, to the window opened first, at `at`, without letting the
/// clock run.
///
/// No client roundtrip and no `refresh_and_flush_clients`: `Niri::redraw`
/// re-stamps the clock from the frame clock, and the tile stamps the beam's
/// start from `now_unadjusted` on its next `update_render_elements`, so either
/// would stamp the gain at real time and the comet would read as elapsed 0
/// forever. The first render after the gain, frozen at its instant, is where
/// the beam starts.
///
/// `is-active` rules treat a lone window as active from the moment it maps,
/// so a gain needs a second window that holds focus until it.
pub(super) fn focus_gain(f: &mut Fixture, at: Duration) {
    set_time(f, at);
    f.niri().layout.focus_left();
    f.niri_state().update_keyboard_focus();
    f.niri().refresh_window_states();
    f.niri().refresh_layout();
    f.niri().refresh_window_rules();
}

/// The output as a screenshot renders it, at `time`, as RGBA bytes.
pub(super) fn render_at(f: &mut Fixture, time: Duration) -> Vec<u8> {
    render_through(f, time, RenderTarget::ScreenCapture)
}

/// The output rendered through `target` at `time`, as RGBA bytes.
pub(super) fn render_through(f: &mut Fixture, time: Duration, target: RenderTarget) -> Vec<u8> {
    with_elements_at(f, time, target, |renderer, elements, size, scale| {
        render_to_vec(
            renderer,
            size,
            scale,
            Transform::Normal,
            Fourcc::Abgr8888,
            elements.iter().rev(),
        )
        .unwrap()
    })
}

/// The output's render elements through `target` at `time`, handed to `body` with the
/// renderer and the output's mode size and scale.
pub(super) fn with_elements_at<T>(
    f: &mut Fixture,
    time: Duration,
    target: RenderTarget,
    body: impl FnOnce(
        &mut GlesRenderer,
        &[OutputRenderElements<GlesRenderer>],
        Size<i32, Physical>,
        Scale<f64>,
    ) -> T,
) -> T {
    set_time(f, time);
    f.niri().advance_animations();
    let output = f.niri_output(1);
    let crate::niri::State { backend, niri } = f.niri_state();
    niri.update_render_elements(Some(&output));
    let size = output.current_mode().unwrap().size;
    let scale = Scale::from(output.current_scale().fractional_scale());
    backend
        .with_primary_renderer(|renderer| {
            let ctx = RenderCtx {
                renderer,
                target,
                xray: None,
                signal_ticks: None,
            };
            let elements = niri.render_to_vec(ctx, &output, false);
            body(renderer, &elements, size, scale)
        })
        .unwrap()
}

/// Differing pixels and the largest channel delta.
pub(super) fn diff(a: &[u8], b: &[u8]) -> (usize, u8) {
    assert_eq!(a.len(), b.len());
    let map = light_map(a, b);
    (
        map.iter().filter(|&&v| v > 0).count(),
        map.into_iter().max().unwrap(),
    )
}

/// Per pixel, the largest RGB delta between two renders.
pub(super) fn light_map(a: &[u8], b: &[u8]) -> Vec<u8> {
    a.chunks_exact(4)
        .zip(b.chunks_exact(4))
        .map(|(pa, pb)| (0..3).map(|c| pa[c].abs_diff(pb[c])).max().unwrap())
        .collect()
}
