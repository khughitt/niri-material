//! Matched ring-on/off renders at one frozen mid-resize instant.
//!
//! The headless backend's surfaceless GLES renderer draws the real material
//! shader into a texture, the way a screenshot does, with the clock frozen by
//! `set_time` immediately before each render (dispatch and reload both unfreeze
//! it). Response-only and glass-parameter reloads keep the material state, its
//! seed and the resize animation, so every variant is rendered from one
//! fixture at one instant. The client attaches shm buffers: a single-pixel
//! buffer never becomes a texture, its resize snapshot is empty, and the tile
//! then falls back to a plain render without the material.
//!
//! The matched-pair report records the light map (on minus off) per edge.
//! Separate checks grade face tracking during resize, the capped band core,
//! rest reach confinement, accent mid-fade straight-color mixing, independent
//! `accent`/`focus` selectors, and active-beam confinement during move and
//! resize. Set `RING_PAIR_DUMP=<dir>` to write the reported pairs as PNGs.

use std::fmt::Write as _;
use std::time::Duration;

use niri_config::Config;
use niri_ipc::{SignalLevel, SignalMotion, SizeChange};
use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::utils::{Logical, Physical, Rectangle, Scale, Size, Transform};
use wayland_client::protocol::wl_surface::WlSurface;

use super::client::ClientId;
use super::*;
use crate::niri::{OutputRenderElements, SetWindowSignalArgs};
use crate::render_helpers::{render_to_vec, RenderCtx, RenderTarget};

const OUT_W: u16 = 1280;
const OUT_H: u16 = 720;
const W: u16 = 640;
const H: u16 = 360;
const MID: Duration = Duration::from_millis(500);
const REST: Duration = Duration::from_millis(2000);

/// The glass offsets the config pins (the defaults). The face is the window
/// narrowed by 2 * OFFSET and shifted by OFFSET: its edge sits 2 * OFFSET
/// inside the window on the left and top, flush with it on the right and
/// bottom.
const OFFSET: f64 = 6.;

// Stock geometry: the shared shift stays under the cap (2.28 px vs 4).
const STOCK: Glass = Glass {
    name: "stock",
    ior: 1.5,
    thickness: 20.,
    bevel: 12.,
    gap: 8.,
};
// Live-Prism-like geometry: the shift reaches the cap (1 px) at every
// light-ior.
const BINDING: Glass = Glass {
    name: "binding",
    ior: 1.28,
    thickness: 31.2,
    bevel: 10.,
    gap: 2.,
};
// The cap test's density rows (docs/materials/glass-optics.md#filament-shift-cap):
// the shared shift reaches the cap from light-ior about 10.1, 5.6 and 0.41.
const IOR102: Glass = Glass {
    name: "ior102",
    ior: 1.02,
    thickness: 80.,
    bevel: 12.,
    gap: 5.,
};
const IOR124: Glass = Glass {
    name: "ior124",
    ior: 1.24,
    thickness: 43.3,
    bevel: 9.,
    gap: 8.,
};
const IOR150: Glass = Glass {
    name: "ior150",
    ior: 1.5,
    thickness: 80.,
    bevel: 12.,
    gap: 5.,
};

struct Glass {
    name: &'static str,
    ior: f64,
    thickness: f64,
    bevel: f64,
    gap: f64,
}

#[derive(Clone, Copy)]
struct Variant {
    ring: bool,
    light_ior: f64,
    jelly_flex: f64,
    gap_shift: f64,
}

const BASE: Variant = Variant {
    ring: true,
    light_ior: 6.,
    jelly_flex: 0.,
    gap_shift: 0.,
};

fn config(glass: &Glass, v: Variant) -> Config {
    let Glass {
        ior,
        thickness,
        bevel,
        gap,
        ..
    } = glass;
    let Variant {
        ring,
        light_ior,
        jelly_flex,
        gap_shift,
    } = v;
    let ring_gap = gap + gap_shift;
    let focus = if ring { "ring-light" } else { "none" };
    Config::parse_mem(&format!(
        r##"
        hotkey-overlay {{ skip-at-startup; }}
        layout {{
            gaps {gap}
            focus-ring {{ off; }}
            border {{ off; }}
            shadow {{ off; }}
        }}
        animations {{
            window-resize {{ duration-ms 1000; curve "linear"; }}
        }}
        material "pair" {{
            glass {{
                ior {ior}
                thickness {thickness}
                bevel {bevel}
                offset-x {OFFSET}
                offset-y {OFFSET}
                light-ior {light_ior}
                chromatic-aberration 0
                distortion 0 scale=0.5
                jelly-flex {jelly_flex}
                jelly-ripple 0
                backdrop-blur false
                aurora 0 {{ drift-hz 0; }}
            }}
            response "default" {{
                focus "{focus}"
                accent "none"
                ring-beam-speed 0
                ring-gap {ring_gap}
            }}
        }}
        window-rule {{
            material "pair"
            background-effect {{ blur false; noise 0; saturation 1; }}
        }}
        "##
    ))
    .unwrap()
}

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

fn reload(f: &mut Fixture, glass: &Glass, v: Variant) {
    f.niri_state().reload_config(Ok(config(glass, v)));
    f.niri_state().refresh_and_flush_clients();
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

/// The window's animated rectangle on the output, in logical px (scale 1).
pub(super) fn window_rect(f: &mut Fixture) -> Rectangle<f64, Logical> {
    let niri = f.niri();
    let (_, _, workspace) = niri.layout.workspaces().next().unwrap();
    let (tile, pos, _) = workspace.tiles_with_render_positions().next().unwrap();
    Rectangle::new(pos + tile.window_loc(), tile.animated_window_size())
}

fn dump(name: &str, pixels: &[u8]) {
    let Some(dir) = std::env::var_os("RING_PAIR_DUMP") else {
        return;
    };
    let path = std::path::Path::new(&dir).join(format!("{name}.png"));
    let file = std::fs::File::create(path).unwrap();
    crate::utils::write_png_rgba8(file, OUT_W.into(), OUT_H.into(), pixels).unwrap();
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
fn light_map(a: &[u8], b: &[u8]) -> Vec<u8> {
    a.chunks_exact(4)
        .zip(b.chunks_exact(4))
        .map(|(pa, pb)| (0..3).map(|c| pa[c].abs_diff(pb[c])).max().unwrap())
        .collect()
}

/// Per window edge, the light map on the line through the window centre:
/// (value, inward distance from the edge) at pixel centres within 40 px of
/// it, negative outside the window, in pixel order.
fn edge_samples(map: &[u8], rect: Rectangle<f64, Logical>) -> Vec<(&'static str, Vec<(u8, f64)>)> {
    let cx = (rect.loc.x + rect.size.w / 2.).floor() as i32;
    let cy = (rect.loc.y + rect.size.h / 2.).floor() as i32;
    let (l, t) = (rect.loc.x, rect.loc.y);
    let (r, b) = (l + rect.size.w, t + rect.size.h);
    // (name, horizontal, edge, +1 when inward is increasing pixel index).
    let sides = [
        ("left", true, l, 1.),
        ("right", true, r, -1.),
        ("top", false, t, 1.),
        ("bottom", false, b, -1.),
    ];
    sides
        .into_iter()
        .map(|(name, horizontal, edge, inward)| {
            let limit = i32::from(if horizontal { OUT_W } else { OUT_H });
            let first = edge.floor() as i32;
            let samples = (first - 40..=first + 40)
                .filter(|&i| (0..limit).contains(&i))
                .map(|i| {
                    let (x, y) = if horizontal { (i, cy) } else { (cx, i) };
                    let value = map[y as usize * usize::from(OUT_W) + x as usize];
                    (value, inward * (f64::from(i) + 0.5 - edge))
                })
                .collect();
            (name, samples)
        })
        .collect()
}

/// The connected half-maximum run around the brightest edge sample.
fn core_run(samples: &[(u8, f64)]) -> (u8, f64, &[(u8, f64)]) {
    let (peak_idx, &(peak, peak_in)) = samples
        .iter()
        .enumerate()
        .max_by(|a, b| a.1 .0.cmp(&b.1 .0).then(b.0.cmp(&a.0)))
        .unwrap();
    assert!(peak > 0, "the edge is unlit");
    let half = peak.div_ceil(2);
    let mut lo = peak_idx;
    while lo > 0 && samples[lo - 1].0 >= half {
        lo -= 1;
    }
    let mut hi = peak_idx;
    while hi + 1 < samples.len() && samples[hi + 1].0 >= half {
        hi += 1;
    }
    (peak, peak_in, &samples[lo..=hi])
}

fn centroid(run: &[(u8, f64)]) -> f64 {
    let weight: f64 = run.iter().map(|&(v, _)| f64::from(v)).sum();
    run.iter().map(|&(v, d)| f64::from(v) * d).sum::<f64>() / weight
}

/// The light map's profile across each window edge, on the line through the
/// window centre: the peak's distance inward from the edge (pixel centres,
/// negative outside the window), its value, the half-maximum run around it
/// as inward distances, and that run's value-weighted centroid.
fn profile(map: &[u8], rect: Rectangle<f64, Logical>) -> String {
    let mut out = String::new();
    for (name, samples) in edge_samples(map, rect) {
        let (peak, peak_in, run) = core_run(&samples);
        let (a, b) = (run[0].1, run.last().unwrap().1);
        let centroid = centroid(run);
        let _ = write!(
            out,
            "{name} peak {peak_in:+.1} ({peak}) half {:+.1}..{:+.1} c {centroid:+.2}; ",
            a.min(b),
            a.max(b),
        );
    }
    out.trim_end_matches("; ").to_owned()
}

/// One matched pair: on and off at `time` under `v`, from the current state.
/// Returns the report and the ring-on render.
fn pair(
    f: &mut Fixture,
    glass: &Glass,
    v: Variant,
    time: Duration,
    tag: &str,
) -> (String, Vec<u8>) {
    reload(f, glass, v);
    let on = render_at(f, time);
    reload(f, glass, Variant { ring: false, ..v });
    let off = render_at(f, time);
    let rect = window_rect(f);
    dump(&format!("{}-{tag}-on", glass.name), &on);
    dump(&format!("{}-{tag}-off", glass.name), &off);
    let map = light_map(&on, &off);
    let lit = map.iter().filter(|&&v| v > 0).count();
    let max = map.iter().copied().max().unwrap();
    let report = format!(
        "{tag} (window {:.1}x{:.1} at {:.1},{:.1}): {lit} px lit, max {max}\n    {}\n",
        rect.size.w,
        rect.size.h,
        rect.loc.x,
        rect.loc.y,
        profile(&map, rect),
    );
    (report, on)
}

/// A focused shm window whose column is half way through a 200 px wider
/// linear resize, ready to render at `MID`. Every variant renders from this
/// one state.
fn mid_resize_fixture(glass: &Glass) -> (Fixture, ClientId, WlSurface) {
    let mut f = Fixture::with_config(config(glass, BASE));
    f.niri_state().backend.headless().add_renderer().unwrap();
    f.add_output(1, (OUT_W, OUT_H));
    let id = f.add_client();
    let window = f.client(id).create_window();
    let surface = window.surface.clone();
    window.commit();
    f.roundtrip(id);
    let window = f.client(id).window(&surface);
    window.attach_new_shm_buffer(0);
    window.set_size(W, H);
    window.ack_last_and_commit();
    f.double_roundtrip(id);
    // The ring lights the focused window; `is_focused` is cached and only
    // `update_keyboard_focus` writes it.
    f.niri_state().update_keyboard_focus();
    f.double_roundtrip(id);
    set_time(&mut f, Duration::ZERO);
    f.niri_complete_animations();
    let _ = render_at(&mut f, Duration::ZERO);

    // A 200 px wider column, half way through its linear resize.
    f.niri()
        .layout
        .set_column_width(SizeChange::AdjustFixed(200));
    f.double_roundtrip(id);
    let window = f.client(id).window(&surface);
    window.attach_new_shm_buffer(0);
    window.set_size(W + 200, H);
    window.ack_last_and_commit();
    f.roundtrip(id);
    (f, id, surface)
}

fn matched_pairs(glass: &Glass) -> String {
    let (mut f, id, surface) = mid_resize_fixture(glass);

    let mut report = String::new();
    let seed = {
        let (_, _, workspace) = f.niri().layout.workspaces().next().unwrap();
        let (tile, _, _) = workspace.tiles_with_render_positions().next().unwrap();
        tile.material().unwrap().jelly_seed()
    };
    let renderer = f
        .niri_state()
        .backend
        .with_primary_renderer(|r| {
            r.with_context(|gl| unsafe {
                let name = gl.GetString(smithay::backend::renderer::gles::ffi::RENDERER);
                std::ffi::CStr::from_ptr(name.cast())
                    .to_string_lossy()
                    .into_owned()
            })
            .unwrap()
        })
        .unwrap();
    let _ = writeln!(report, "renderer {renderer}, jelly seed {seed:?}");
    let on1 = render_at(&mut f, MID);
    let (mid, base_on) = pair(&mut f, glass, BASE, MID, "mid");
    report += &mid;
    reload(&mut f, glass, BASE);
    let on2 = render_at(&mut f, MID);
    // Negative control: 10 ms later the slab has moved 2 px.
    let shifted = render_at(&mut f, MID + Duration::from_millis(10));
    let (rp, rm) = diff(&on1, &on2);
    let (sp, sm) = diff(&on1, &shifted);
    let _ = writeln!(report, "repeat after off/on reload: {rp} px, max {rm}");
    let _ = writeln!(report, "shifted +10 ms: {sp} px, max {sm}");

    for (tag, v) in [
        (
            "mid flex 0.0066",
            Variant {
                jelly_flex: 0.0066,
                ..BASE
            },
        ),
        (
            "mid flex 0.02",
            Variant {
                jelly_flex: 0.02,
                ..BASE
            },
        ),
        (
            "mid light-ior 1",
            Variant {
                light_ior: 1.,
                ..BASE
            },
        ),
    ] {
        let (variant, on) = pair(&mut f, glass, v, MID, tag);
        report += &variant;
        // What the variant alone changes, ring on in both.
        let (vp, vm) = diff(&base_on, &on);
        let _ = writeln!(report, "    vs base, ring on: {vp} px, max {vm}");
    }
    // Every reload above kept the state: the base render comes back exactly.
    reload(&mut f, glass, BASE);
    let on3 = render_at(&mut f, MID);
    let (fp, fm) = diff(&on1, &on3);
    let _ = writeln!(report, "repeat after all variants: {fp} px, max {fm}");

    // At rest the resize has finished; this ends the animation, so it comes
    // after every mid-resize render.
    report += &pair(&mut f, glass, BASE, REST, "rest").0;

    // Opaque client pixels bypass the slab: no ring light inside the window.
    let window = f.client(id).window(&surface);
    window.attach_new_shm_buffer(0xff40_4040);
    window.commit();
    f.double_roundtrip(id);
    reload(&mut f, glass, BASE);
    let on = render_at(&mut f, REST);
    reload(
        &mut f,
        glass,
        Variant {
            ring: false,
            ..BASE
        },
    );
    let off = render_at(&mut f, REST);
    dump(&format!("{}-opaque-on", glass.name), &on);
    dump(&format!("{}-opaque-off", glass.name), &off);
    let rect = window_rect(&mut f);
    let (mut inside, mut outside) = (0, 0);
    for (i, &v) in light_map(&on, &off).iter().enumerate() {
        if v == 0 {
            continue;
        }
        let x = (i % usize::from(OUT_W)) as f64;
        let y = (i / usize::from(OUT_W)) as f64;
        let within = x >= rect.loc.x
            && x + 1. <= rect.loc.x + rect.size.w
            && y >= rect.loc.y
            && y + 1. <= rect.loc.y + rect.size.h;
        if within {
            inside += 1;
        } else {
            outside += 1;
        }
    }
    let _ = writeln!(
        report,
        "opaque client at rest: {inside} px lit inside the window, {outside} outside"
    );
    report
}

/// The cap's guard (docs/materials/glass-optics.md#filament-shift-cap): one band core
/// per edge. `samples` are (value, inward distance) across one window edge,
/// in any order; the face edge sits `face_inset` px inward. The core is the
/// brightest face sample, positive and within 2 px of `face_inset + gap`.
/// Outward from it, past the first local minimum, every sample stays below
/// half the core.
fn one_core(samples: &[(u8, f64)], face_inset: f64, gap: f64) -> Result<(), String> {
    // Outermost first.
    let mut s = samples.to_vec();
    s.sort_by(|a, b| a.1.total_cmp(&b.1));
    // Of equal maxima, the outermost.
    let (ci, &(core, at)) = s
        .iter()
        .enumerate()
        .filter(|&(_, &(_, d))| d > face_inset)
        .max_by(|a, b| a.1 .0.cmp(&b.1 .0).then(b.0.cmp(&a.0)))
        .ok_or("no samples on the face")?;
    if core == 0 {
        return Err("no core: the face is unlit".to_owned());
    }
    let want = face_inset + gap;
    if (at - want).abs() > 2. {
        return Err(format!("core {core} at {at:+.1}, expected near {want:+.1}"));
    }
    // Outward to the first local minimum: stop where the next outward sample
    // is brighter than the lowest so far by more than one code value.
    // A one-count rise is not a minimum. After the height-field bevel the
    // shoulder reads 59, 58, 59 on the binding case: the expected cause is the
    // intended spill brightening where the glass thins, with
    // quantization possibly contributing. The walk starts at low = core, so a
    // core+1 sample just off the face is walked through; that is the core
    // spreading onto the chamfer. A rise of 2 or more still ends the walk.
    let mut min = ci;
    let mut low = s[ci].0;
    while min > 0 && s[min - 1].0 <= low.saturating_add(1) {
        min -= 1;
        low = low.min(s[min].0);
    }
    match s[..min]
        .iter()
        .rev()
        .find(|&&(v, _)| 2 * u16::from(v) >= u16::from(core))
    {
        Some(&(v, d)) => Err(format!(
            "second maximum {v} at {d:+.1} beyond the minimum at {:+.1}; core {core} at {at:+.1}",
            s[min].1
        )),
        None => Ok(()),
    }
}

#[test]
fn ring_pair_is_reproducible_at_a_frozen_instant() {
    for glass in [&STOCK, &BINDING] {
        let report = matched_pairs(glass);
        eprintln!("{}:\n{report}", glass.name);
        for check in [
            "repeat after off/on reload: 0 px",
            "repeat after all variants: 0 px",
        ] {
            assert!(report.contains(check), "{report}");
        }
        assert!(!report.contains("shifted +10 ms: 0 px"), "{report}");
        assert!(
            report.contains("opaque client at rest: 0 px lit inside"),
            "{report}"
        );
        assert!(!report.contains("): 0 px lit"), "{report}");
    }
}

/// The ring follows the resized face on x and holds its position on y.
/// A ring-gap control expresses the predicted inward motion without jelly;
/// measuring that render accounts for pixel sampling of the Gaussian core.
#[test]
fn ring_tracks_face_during_resize() {
    for glass in [&STOCK, &BINDING] {
        let (mut f, _, _) = mid_resize_fixture(glass);
        // Keep the measured core wholly on the flat face, clear of the
        // refracted chamfer. The binding cap is covered by ring_cap_keeps_one_core.
        let base = Variant {
            gap_shift: 8. - glass.gap,
            ..BASE
        };
        let mut measure = |v| {
            reload(&mut f, glass, v);
            let on = render_at(&mut f, MID);
            reload(&mut f, glass, Variant { ring: false, ..v });
            let off = render_at(&mut f, MID);
            edge_samples(&light_map(&on, &off), window_rect(&mut f))
                .into_iter()
                .map(|(side, samples)| (side, centroid(core_run(&samples).2)))
                .collect::<Vec<_>>()
        };
        let zero = measure(base);
        for flex in [0.0066, 0.02] {
            // At 500 ms the 640 -> 840 linear resize is 100 px short.
            // jelly_state's cap is a quarter of the bevel depth; slabSurface
            // scales the inner half-width by 1 + resize / slab_width.
            // Derive this independently, without calling either implementation.
            let cap = 0.25 * glass.bevel.min(glass.thickness);
            let resize = cap * (-flex * 100. / cap).tanh();
            let slab_width = 740. + 2. * (glass.bevel - OFFSET);
            let inward = -(slab_width / 2. - glass.bevel) * resize / slab_width;
            let expected = measure(Variant {
                gap_shift: base.gap_shift + inward,
                ..base
            });
            let actual = measure(Variant {
                jelly_flex: flex,
                ..base
            });
            for (((side, at), (_, want)), (_, rest)) in actual.iter().zip(&expected).zip(&zero) {
                let want = if matches!(*side, "left" | "right") {
                    *want
                } else {
                    *rest
                };
                eprintln!(
                    "{} flex {flex} {side}: centroid {at:.5}, expected {want:.5}, face shift {inward:.5}",
                    glass.name,
                );
                assert!(
                    (at - want).abs() <= 0.01,
                    "{} flex {flex} {side}: centroid {at}, expected {want}",
                    glass.name
                );
            }
        }
    }
}

#[test]
fn one_core_passes_a_capped_halo_step() {
    // dense150 (1.5/80/12, gap 5), capped, right edge: the core at +5.5,
    // then a halo step of 23 on the chamfer, under half the core.
    let s = [
        (40, 7.5),
        (62, 6.5),
        (82, 5.5),
        (81, 4.5),
        (58, 3.5),
        (32, 2.5),
        (18, 1.5),
        (12, 0.5),
        (23, -0.5),
        (14, -1.5),
        (10, -2.5),
        (0, -3.5),
    ];
    assert_eq!(one_core(&s, 0., 5.), Ok(()));
}

#[test]
fn one_core_walks_through_a_plateau() {
    // binding (gap 2), capped, right edge: 59, 59 just outside the core.
    let s = [
        (63, 3.5),
        (83, 2.5),
        (82, 1.5),
        (59, 0.5),
        (59, -0.5),
        (33, -1.5),
        (18, -2.5),
        (0, -3.5),
    ];
    assert_eq!(one_core(&s, 0., 2.), Ok(()));
}

#[test]
fn one_core_rejects_an_uncapped_ghost() {
    // dense150 with the cap removed: 73 on the chamfer after the minimum.
    let s = [
        (62, 6.5),
        (82, 5.5),
        (81, 4.5),
        (58, 3.5),
        (32, 2.5),
        (18, 1.5),
        (12, 0.5),
        (73, -0.5),
        (47, -1.5),
        (0, -2.5),
    ];
    assert!(one_core(&s, 0., 5.).is_err());
}

#[test]
fn one_core_ignores_a_brighter_ghost_off_the_face() {
    // Outward from the core: 82, 60, 20, 83, 50, 0. The 83 lies outside the
    // face, so it cannot become the anchor, and it fails the scan.
    let s = [
        (10, 4.5),
        (40, 3.5),
        (82, 2.5),
        (60, 1.5),
        (20, 0.5),
        (83, -0.5),
        (50, -1.5),
        (0, -2.5),
    ];
    let err = one_core(&s, 0., 2.).unwrap_err();
    assert!(err.contains("second maximum 83"), "{err}");
}

#[test]
fn one_core_anchors_inside_a_left_inset() {
    // Left edge, face 12 px in, gap 2: pixel order runs outward to inward.
    // The chamfer under the window peaks at +8.5 (below half), the core at
    // +14.5.
    let s = [
        (0, 4.5),
        (5, 6.5),
        (30, 8.5),
        (12, 10.5),
        (20, 12.5),
        (83, 14.5),
        (40, 16.5),
    ];
    assert_eq!(one_core(&s, 12., 2.), Ok(()));
    // The same profile with the core's 83 on the chamfer instead: the face
    // core is then 40 at +16.5, which also misses 14 by more than 2 px.
    let moved = [(0, 4.5), (83, 8.5), (12, 10.5), (40, 16.5)];
    assert!(one_core(&moved, 12., 2.).is_err());
}

#[test]
fn one_core_walks_through_a_one_count_wobble() {
    // binding (gap 2), right edge after the height-field bevel: 59, 58, 59
    // on the shoulder is the intended spill brightening where the glass thins,
    // possibly with quantization, not a second core.
    let s = [
        (83, 2.5),
        (82, 1.5),
        (58, 0.5),
        (59, -0.5),
        (33, -1.5),
        (18, -2.5),
        (0, -3.5),
    ];
    assert_eq!(one_core(&s, 0., 2.), Ok(()));
}

#[test]
fn one_core_stops_at_a_two_count_rise() {
    // The boundary of the tolerance: 58 then 60 is a rise of 2 past the
    // minimum, which ends the walk; 60 is at least half the core (83).
    let s = [
        (83, 2.5),
        (82, 1.5),
        (58, 0.5),
        (60, -0.5),
        (33, -1.5),
        (18, -2.5),
        (0, -3.5),
    ];
    let err = one_core(&s, 0., 2.).unwrap_err();
    assert!(err.contains("second maximum 60"), "{err}");
}

#[test]
fn one_core_rejects_an_unlit_or_misplaced_core() {
    let dark = [(0, 2.5), (0, 1.5), (0, 0.5), (0, -0.5)];
    assert!(one_core(&dark, 0., 2.).unwrap_err().contains("unlit"));
    let far = [(5, 16.5), (80, 15.5), (5, 14.5), (0, 0.5)];
    assert!(one_core(&far, 0., 5.)
        .unwrap_err()
        .contains("expected near"));
}

/// The half-gap cap keeps one band core per edge on dense glass. Also prints, per row, what
/// light-ior still changes with the ring on; where the cap binds that is
/// nothing.
#[test]
fn ring_cap_keeps_one_core() {
    let mut failures = Vec::new();
    for glass in [&STOCK, &BINDING, &IOR102, &IOR124, &IOR150] {
        let (mut f, _, _) = mid_resize_fixture(glass);
        let mut ring_on = Vec::new();
        for light_ior in [1., 6., 12.] {
            let v = Variant { light_ior, ..BASE };
            reload(&mut f, glass, v);
            let on = render_at(&mut f, MID);
            reload(&mut f, glass, Variant { ring: false, ..v });
            let off = render_at(&mut f, MID);
            let tag = format!("cap-light-ior-{light_ior}");
            dump(&format!("{}-{tag}-on", glass.name), &on);
            dump(&format!("{}-{tag}-off", glass.name), &off);
            let map = light_map(&on, &off);
            let rect = window_rect(&mut f);
            let (slab, chamfer, _) = slab_geometry(rect, glass.bevel, OFFSET, OFFSET, 0.0);
            for (side, samples) in edge_samples(&map, rect) {
                let face_inset = match side {
                    "left" => (slab.loc.x + chamfer) - rect.loc.x,
                    "top" => (slab.loc.y + chamfer) - rect.loc.y,
                    "right" => (rect.loc.x + rect.size.w) - (slab.loc.x + slab.size.w - chamfer),
                    "bottom" => (rect.loc.y + rect.size.h) - (slab.loc.y + slab.size.h - chamfer),
                    _ => unreachable!(),
                };
                if let Err(e) = one_core(&samples, face_inset, glass.gap) {
                    failures.push(format!("{} light-ior {light_ior} {side}: {e}", glass.name));
                }
            }
            ring_on.push(on);
        }
        let (p1, m1) = diff(&ring_on[0], &ring_on[1]);
        let (p2, m2) = diff(&ring_on[1], &ring_on[2]);
        eprintln!(
            "{}: ring on, light-ior 1 vs 6: {p1} px, max {m1}; 6 vs 12: {p2} px, max {m2}",
            glass.name
        );
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

// --- Deterministic ring-of-light pixel & moving-beam checks -----------------
// Replacements for the retired `focus-ring-light.sh` cases:
// `rest-confinement`, `accent-midfade`, `selectors`, and `ring-motion`
// (both move and resize with an active focus beam).

const MEAS_IOR: f64 = 1.02;
const MEAS_THICKNESS: f64 = 41.7;
const MEAS_BEVEL: f64 = 11.0;
const MEAS_OFFSET: f64 = 1.0;
const MEAS_GAP: f64 = 5.0;
const MEAS_WIDTH: f64 = 2.6;
const MEAS_CORNER_RADIUS: f64 = 12.0;

// `attention "none"` keeps the attention light, which reaches into the face
// and crossfades with the accent, out of the ring's measurements.
const MEAS_RESP_ON: &str = r#"attention "none"; ring-beam-speed 0;"#;
const MEAS_RESP_OFF: &str = r#"attention "none"; focus "none"; accent "none"; ring-beam-speed 0;"#;

fn meas_config(response: &str, jelly_flex: f64, animations: &str) -> Config {
    Config::parse_mem(&format!(
        r##"
        hotkey-overlay {{ skip-at-startup; }}
        layout {{
            gaps 54
            background-color "#404040"
            focus-ring {{ off; }}
            border {{ off; }}
            shadow {{ off; }}
        }}
        animations {{ {animations} }}
        material "meas" {{
            glass {{
                ior {MEAS_IOR}
                thickness {MEAS_THICKNESS}
                bevel {MEAS_BEVEL}
                offset-x {MEAS_OFFSET}
                offset-y {MEAS_OFFSET}
                attenuation-color "#888888"
                attenuation-distance 30
                chromatic-aberration 0
                roughness 0
                distortion 0 scale=0.5
                jelly-flex {jelly_flex}
                jelly-ripple 0
                backdrop-blur false
                aurora 0 {{ drift-hz 0; }}
            }}
            response "default" {{
                ring-color "#ccccff"
                ring-gap {MEAS_GAP}
                ring-width {MEAS_WIDTH}
                {response}
            }}
        }}
        window-rule {{
            geometry-corner-radius {MEAS_CORNER_RADIUS}
            clip-to-geometry true
            material "meas"
            background-effect {{ blur false; noise 0; saturation 1; }}
        }}
        "##
    ))
    .unwrap()
}

fn reload_meas(f: &mut Fixture, response: &str, jelly_flex: f64, animations: &str) {
    f.niri_state()
        .reload_config(Ok(meas_config(response, jelly_flex, animations)));
    f.niri_state().refresh_and_flush_clients();
}

fn open_transparent(f: &mut Fixture, id: ClientId, (w, h): (u16, u16)) -> WlSurface {
    let window = f.client(id).create_window();
    let surface = window.surface.clone();
    window.commit();
    f.roundtrip(id);
    let window = f.client(id).window(&surface);
    window.attach_new_shm_buffer(0);
    window.set_size(w, h);
    window.ack_last_and_commit();
    f.double_roundtrip(id);
    surface
}

fn window_rect_by_id(f: &mut Fixture, id: u64) -> Rectangle<f64, Logical> {
    let niri = f.niri();
    let (_, _, workspace) = niri.layout.workspaces().next().unwrap();
    let (tile, pos, _) = workspace
        .tiles_with_render_positions()
        .find(|(tile, _, _)| tile.window().id().get() == id)
        .unwrap();
    Rectangle::new(pos + tile.window_loc(), tile.animated_window_size())
}

fn set_demo_accent(f: &mut Fixture, id: u64, accent: &str) {
    f.niri()
        .set_window_signal(SetWindowSignalArgs {
            id,
            source: String::from("demo"),
            accent: Some(String::from(accent)),
            level: SignalLevel::Active,
            motion: SignalMotion::Static,
            tag: None,
            ttl_ms: None,
            after_level: None,
            after_motion: None,
            until_focus: false,
        })
        .unwrap();
}

fn srgb_to_linear(code: u8) -> f64 {
    let x = f64::from(code) / 255.0;
    if x <= 0.04045 {
        x / 12.92
    } else {
        ((x + 0.055) / 1.055).powf(2.4)
    }
}

fn pixel_emissive(on: &[u8], off: &[u8], x: usize, y: usize) -> [f64; 3] {
    let idx = (y * usize::from(OUT_W) + x) * 4;
    let mut out = [0.0; 3];
    for c in 0..3 {
        assert!(
            on[idx + c] < 255 && off[idx + c] < 255,
            "channel {c} clipped at ({x},{y}): on={} off={}",
            on[idx + c],
            off[idx + c],
        );
        out[c] = srgb_to_linear(on[idx + c]) - srgb_to_linear(off[idx + c]);
    }
    out
}

fn red_fraction(e: [f64; 3]) -> f64 {
    let sum = e[0] + e[1] + e[2];
    if sum <= 0.0 {
        0.0
    } else {
        e[0] / sum
    }
}

fn emissive_lum(e: [f64; 3]) -> f64 {
    0.2126 * e[0] + 0.7152 * e[1] + 0.0722 * e[2]
}

/// Top-edge mid-span filament core point for `rect` under the measurable glass.
fn filament_sample_point(rect: Rectangle<f64, Logical>) -> (usize, usize) {
    let (slab, chamfer, _) = slab_geometry(rect, MEAS_BEVEL, MEAS_OFFSET, MEAS_OFFSET, 0.0);
    let x = (rect.loc.x + rect.size.w / 2.0).floor() as usize;
    let y = (slab.loc.y + chamfer + MEAS_GAP).floor() as usize;
    (x, y)
}

/// Derived inward reach bound (px inward from the face edge), matching
/// `scripts/capture/glass-render-order-metrics.py::ring_bound`.
fn ring_reach_bound(thickness: f64, gap: f64, width: f64, scatter: f64, gain: f64) -> f64 {
    let epsilon = 0.5 / (255.0 * 12.92);
    let core_width = width + 6.0 * scatter;
    let halo_width = 9.0 + 18.0 * scatter;
    let core = gap + core_width * (0.5 * (2.0 * gain / epsilon).ln()).sqrt();
    let halo = gap + 2.0 + halo_width * (0.5 * (0.6 * gain / epsilon).ln()).sqrt();
    let shift = 0.5 * gap + 2.0 * (0.2 * thickness);
    (core.max(halo) + shift).ceil()
}

fn slab_geometry(
    rect: Rectangle<f64, Logical>,
    bevel: f64,
    offset_x: f64,
    offset_y: f64,
    corner_radius: f64,
) -> (Rectangle<f64, Logical>, f64, f64) {
    assert!(
        offset_x.abs().max(offset_y.abs()) <= bevel,
        "offset must not exceed bevel"
    );
    let glass = niri_config::ResolvedGlass {
        bevel,
        offset_x,
        offset_y,
        ..Default::default()
    };
    let frame = crate::render_helpers::material::material_frame(rect, rect, &glass, 1.0);
    let slab = frame.slab;
    let chamfer = f64::from(frame.chamfer);
    let radius = corner_radius.min(rect.size.w / 2.0).min(rect.size.h / 2.0);
    let inner_radius = radius
        .min((slab.size.w - 2.0 * chamfer).max(0.0) / 2.0)
        .min((slab.size.h - 2.0 * chamfer).max(0.0) / 2.0);
    let outer_radius = inner_radius + chamfer;
    (slab, chamfer, outer_radius)
}

fn rounded_slab_distance(
    x: usize,
    y: usize,
    slab: Rectangle<f64, Logical>,
    outer_radius: f64,
) -> f64 {
    let px = (x as f64 + 0.5) - (slab.loc.x + slab.size.w / 2.0);
    let py = (y as f64 + 0.5) - (slab.loc.y + slab.size.h / 2.0);
    let qx = px.abs() - slab.size.w / 2.0 + outer_radius;
    let qy = py.abs() - slab.size.h / 2.0 + outer_radius;
    qx.max(qy).min(0.0) + qx.max(0.0).hypot(qy.max(0.0)) - outer_radius
}

#[derive(Debug)]
struct ReachStats {
    covered_slab: bool,
    max_interior_delta: u8,
    outside_slab_pixels: usize,
    outside_bound_pixels: usize,
    outside_bound_max_delta: u8,
    visible_interior_reach: f64,
    bound: f64,
}

fn measure_reach(on: &[u8], off: &[u8], rect: Rectangle<f64, Logical>, bound: f64) -> ReachStats {
    let (slab, chamfer, outer_radius) = slab_geometry(
        rect,
        MEAS_BEVEL,
        MEAS_OFFSET,
        MEAS_OFFSET,
        MEAS_CORNER_RADIUS,
    );
    let map = light_map(on, off);
    let mut stats = ReachStats {
        covered_slab: false,
        max_interior_delta: 0,
        outside_slab_pixels: 0,
        outside_bound_pixels: 0,
        outside_bound_max_delta: 0,
        visible_interior_reach: 0.0,
        bound,
    };
    let w = usize::from(OUT_W);
    for (i, &delta) in map.iter().enumerate() {
        let x = i % w;
        let y = i / w;
        let distance = rounded_slab_distance(x, y, slab, outer_radius);
        if distance <= 0.0 {
            stats.covered_slab = true;
            stats.max_interior_delta = stats.max_interior_delta.max(delta);
        }
        if delta <= 1 {
            continue;
        }
        if distance > 0.0 {
            stats.outside_slab_pixels += 1;
            continue;
        }
        let reach = -distance - chamfer;
        stats.visible_interior_reach = stats.visible_interior_reach.max(reach);
        if reach > bound {
            stats.outside_bound_pixels += 1;
            stats.outside_bound_max_delta = stats.outside_bound_max_delta.max(delta);
        }
    }
    stats
}

fn assert_reach_confined(label: &str, stats: &ReachStats) {
    assert!(stats.covered_slab, "{label}: no slab pixel covered");
    assert!(
        stats.max_interior_delta > 1 && stats.visible_interior_reach > 0.0,
        "{label}: ring produced no visible interior delta ({stats:?})",
    );
    assert_eq!(
        stats.outside_slab_pixels, 0,
        "{label}: filament leaked outside slab ({stats:?})",
    );
    assert_eq!(
        stats.outside_bound_pixels, 0,
        "{label}: filament exceeded derived reach bound {:.1} ({stats:?})",
        stats.bound,
    );
}

fn brightest_delta_pixel(a: &[u8], b: &[u8]) -> (u8, usize, usize) {
    let w = usize::from(OUT_W);
    let (idx, delta) = light_map(a, b)
        .into_iter()
        .enumerate()
        .max_by_key(|&(_, v)| v)
        .unwrap();
    (delta, idx % w, idx / w)
}

fn meas_single_window_fixture(response: &str, animations: &str) -> (Fixture, u64) {
    let mut f = Fixture::with_config(meas_config(response, 0.0, animations));
    f.niri_state().backend.headless().add_renderer().unwrap();
    f.add_output(1, (OUT_W, OUT_H));
    let id = f.add_client();
    open_transparent(&mut f, id, (560, 612));
    f.niri_state().update_keyboard_focus();
    f.niri().refresh_window_rules();
    let win_id = f.niri().layout.windows().next().unwrap().1.id().get();
    set_time(&mut f, Duration::ZERO);
    f.niri_complete_animations();
    let _ = render_at(&mut f, Duration::ZERO);
    (f, win_id)
}

/// Replaces `focus-ring-light.sh` `rest-confinement`: at rest the filament
/// stays within the slab and its derived reach bound, and its core is present
/// with the untinted `#ccccff` red share. Also verifies the reach checker
/// catches pixels planted outside the bound or outside the slab.
#[test]
fn ring_rest_confinement_and_color() {
    let (mut f, win_id) = meas_single_window_fixture(MEAS_RESP_ON, "");
    let on = render_at(&mut f, REST);
    let rect = window_rect_by_id(&mut f, win_id);
    reload_meas(&mut f, MEAS_RESP_OFF, 0.0, "");
    let off = render_at(&mut f, REST);

    let bound = ring_reach_bound(MEAS_THICKNESS, MEAS_GAP, MEAS_WIDTH, 0.0, 1.7);
    let stats = measure_reach(&on, &off, rect, bound);
    assert_reach_confined("rest-confinement", &stats);

    let (fx, fy) = filament_sample_point(rect);
    let e = pixel_emissive(&on, &off, fx, fy);
    let red = red_fraction(e);
    let lum = emissive_lum(e);
    assert!(
        (0.24..=0.31).contains(&red),
        "rest-confinement red share = {red:.4}, want 0.24..=0.31 (e={e:?})",
    );
    assert!(
        lum > 0.01,
        "rest-confinement emissive luminance = {lum:.4}, want > 0.01 (e={e:?})",
    );

    // Negative controls on the reach checker itself: a pixel planted deep in
    // the window interior exceeds `bound`, and a pixel outside the slab is
    // counted in `outside_slab_pixels`.
    let mut deep = on.clone();
    let cx = (rect.loc.x + rect.size.w / 2.0).floor() as usize;
    let cy = (rect.loc.y + rect.size.h / 2.0).floor() as usize;
    let center_idx = (cy * usize::from(OUT_W) + cx) * 4;
    deep[center_idx] = deep[center_idx].saturating_add(40);
    let deep_stats = measure_reach(&deep, &off, rect, bound);
    assert_eq!(deep_stats.outside_bound_pixels, 1);

    let mut outside = on.clone();
    outside[0] = outside[0].saturating_add(40);
    let outside_stats = measure_reach(&outside, &off, rect, bound);
    assert_eq!(outside_stats.outside_slab_pixels, 1);
}

/// Replaces `focus-ring-light.sh` `accent-midfade`: the presence crossfade
/// carries straight color, so at half fade the band's red share is ~0.50
/// (within 0.46..=0.54) rather than the double-faded regression (<= 0.435).
#[test]
fn ring_accent_midfade_uses_straight_color() {
    let anims = r#"material-signal { duration-ms 400; curve "linear"; };"#;
    let (mut f, win_id) = meas_single_window_fixture(MEAS_RESP_ON, anims);
    let rect = window_rect_by_id(&mut f, win_id);
    let (fx, fy) = filament_sample_point(rect);

    set_demo_accent(&mut f, win_id, "#ff0000");
    let start = Duration::from_secs(4);
    let at_start = render_at(&mut f, start);
    let at_mid = render_at(&mut f, start + Duration::from_millis(200));
    let at_settled = render_at(&mut f, start + Duration::from_secs(2));

    reload_meas(&mut f, MEAS_RESP_OFF, 0.0, anims);
    let off = render_at(&mut f, start + Duration::from_secs(2));

    let bound = ring_reach_bound(MEAS_THICKNESS, MEAS_GAP, MEAS_WIDTH, 0.0, 1.7);
    assert_reach_confined(
        "accent-midfade mid",
        &measure_reach(&at_mid, &off, rect, bound),
    );
    assert_reach_confined(
        "accent-midfade settled",
        &measure_reach(&at_settled, &off, rect, bound),
    );

    let start_red = red_fraction(pixel_emissive(&at_start, &off, fx, fy));
    let mid_e = pixel_emissive(&at_mid, &off, fx, fy);
    let mid_red = red_fraction(mid_e);
    let mid_lum = emissive_lum(mid_e);
    let settled_e = pixel_emissive(&at_settled, &off, fx, fy);
    let settled_red = red_fraction(settled_e);
    let settled_lum = emissive_lum(settled_e);

    assert!(
        (0.24..=0.31).contains(&start_red),
        "accent-midfade start red share = {start_red:.4}, want 0.24..=0.31",
    );
    assert!(
        (0.46..=0.54).contains(&mid_red) && mid_lum > 0.01,
        "accent-midfade half-fade red share = {mid_red:.4} (lum={mid_lum:.4}), want 0.46..=0.54",
    );
    assert!(
        settled_red >= 0.90 && settled_lum > 0.01,
        "accent-midfade settled red share = {settled_red:.4} (lum={settled_lum:.4}), want >= 0.90",
    );
}

/// Replaces `focus-ring-light.sh` `selectors`: `accent` and `focus` select
/// independently across all four combinations of `ring`/`none` and
/// `ring-light`/`none`.
#[test]
fn ring_selectors_choose_accent_and_focus_independently() {
    let (mut f, win_id) = meas_single_window_fixture(MEAS_RESP_OFF, "");
    set_demo_accent(&mut f, win_id, "#ff0000");
    // Prime and settle the signal crossfade.
    let _ = render_at(&mut f, REST);
    let off = render_at(&mut f, Duration::from_secs(4));
    let rect = window_rect_by_id(&mut f, win_id);
    let (fx, fy) = filament_sample_point(rect);
    let bound = ring_reach_bound(MEAS_THICKNESS, MEAS_GAP, MEAS_WIDTH, 0.0, 1.7);

    let mut lums = Vec::new();
    for (name, resp) in [
        (
            "ring-light",
            r#"attention "none"; accent "ring"; focus "ring-light"; ring-beam-speed 0;"#,
        ),
        (
            "ring-none",
            r#"attention "none"; accent "ring"; focus "none"; ring-beam-speed 0;"#,
        ),
        (
            "none-light",
            r#"attention "none"; accent "none"; focus "ring-light"; ring-beam-speed 0;"#,
        ),
        (
            "none-none",
            r#"attention "none"; accent "none"; focus "none"; ring-beam-speed 0;"#,
        ),
    ] {
        reload_meas(&mut f, resp, 0.0, "");
        let frame = render_at(&mut f, Duration::from_secs(4));
        let e = pixel_emissive(&frame, &off, fx, fy);
        let red = red_fraction(e);
        let lum = emissive_lum(e);
        lums.push((name, lum));
        match name {
            "ring-light" | "ring-none" => {
                assert_reach_confined(name, &measure_reach(&frame, &off, rect, bound));
                assert!(
                    red >= 0.90 && lum > 0.01,
                    "selectors {name}: red={red:.4} lum={lum:.4}, want red >= 0.90 and lum > 0.01",
                );
            }
            "none-light" => {
                assert_reach_confined(name, &measure_reach(&frame, &off, rect, bound));
                assert!(
                    (0.24..=0.31).contains(&red) && lum > 0.01,
                    "selectors {name}: red={red:.4} lum={lum:.4}, want red in 0.24..=0.31",
                );
            }
            "none-none" => {
                assert!(
                    lum <= 0.005,
                    "selectors {name}: lum={lum:.4}, want <= 0.005",
                );
                assert_eq!(
                    diff(&frame, &off),
                    (0, 0),
                    "selectors none-none differs from off"
                );
            }
            _ => unreachable!(),
        }
    }
    assert!(
        lums[0].1 > lums[1].1,
        "ring-light ({:.4}) should be brighter than ring-none ({:.4})",
        lums[0].1,
        lums[1].1,
    );
}

/// Replaces `focus-ring-light.sh` `ring-motion`: covers both **move** and
/// **resize** while the focus beam is actively running (`ring-beam-speed 3000`,
/// `jelly-flex 0.0066`). Verifies that at two frozen mid-motion instants the
/// window is actually moving/resizing, the moving beam stays confined inside
/// the animated slab and its derived moving-beam reach bound, the beam is
/// actively brighter than the pinned rest ring, its brightest point advances
/// around the perimeter, and the scene settles quietly afterward.
#[test]
fn ring_motion_keeps_active_beam_confined_during_move_and_resize() {
    const MOTION_ANIMS: &str = concat!(
        r#"window-movement { duration-ms 1000; curve "linear"; }; "#,
        r#"horizontal-view-movement { duration-ms 1000; curve "linear"; }; "#,
        r#"window-resize { duration-ms 1000; curve "linear"; }; "#,
        r#"material-signal { duration-ms 50; curve "linear"; };"#,
    );
    const BEAM_ON: &str = r#"accent "none"; focus "ring-light"; ring-beam-speed 3000;"#;
    const BEAM_PINNED: &str = r#"accent "none"; focus "ring-light"; ring-beam-speed 0;"#;
    const BEAM_OFF: &str = r#"accent "none"; focus "none"; ring-beam-speed 0;"#;
    const FLEX: f64 = 0.0066;

    // Max active-beam + jelly gain: (1 + 2 * 1.0) * 0.7 * 1.0 * (1.6 + 0.2) = 3.78,
    // plus at most `max_flex = 0.25 * min(bevel, thickness)` face displacement.
    let moving_bound = ring_reach_bound(MEAS_THICKNESS, MEAS_GAP, MEAS_WIDTH, 0.0, 3.78)
        + (0.25 * MEAS_BEVEL.min(MEAS_THICKNESS)).ceil();

    let focus_right_gain = |f: &mut Fixture| {
        f.niri().layout.focus_right();
        f.niri_state().update_keyboard_focus();
        f.niri().refresh_window_states();
        f.niri().refresh_layout();
        f.niri().refresh_window_rules();
    };

    // --- 1. Move with active focus beam ---
    {
        let mut f = Fixture::with_config(meas_config(BEAM_ON, FLEX, MOTION_ANIMS));
        f.niri_state().backend.headless().add_renderer().unwrap();
        f.add_output(1, (OUT_W, OUT_H));
        let id = f.add_client();
        open_transparent(&mut f, id, (420, 460));
        open_transparent(&mut f, id, (420, 460));
        let right_id = f.niri().layout.windows().nth(1).unwrap().1.id().get();
        // Start with the left window focused and settled.
        f.niri().layout.focus_left();
        f.niri_state().update_keyboard_focus();
        f.niri().refresh_window_states();
        f.niri().refresh_layout();
        f.niri().refresh_window_rules();
        set_time(&mut f, Duration::ZERO);
        f.niri_complete_animations();
        let _ = render_at(&mut f, Duration::ZERO);

        let start_rect = window_rect_by_id(&mut f, right_id);
        let gain_t = Duration::from_secs(1);
        set_time(&mut f, gain_t);
        focus_right_gain(&mut f);
        f.niri().layout.move_left();
        // First render at `gain_t` stamps the beam's start alongside the move.
        let _ = render_at(&mut f, gain_t);

        let t1 = gain_t + Duration::from_millis(150);
        let t2 = gain_t + Duration::from_millis(350);
        let on1 = render_at(&mut f, t1);
        let rect1 = window_rect_by_id(&mut f, right_id);
        let on2 = render_at(&mut f, t2);
        let rect2 = window_rect_by_id(&mut f, right_id);

        assert!(
            rect1.loc.x < start_rect.loc.x && rect2.loc.x < rect1.loc.x,
            "move did not advance focused window: start={start_rect:?} t1={rect1:?} t2={rect2:?}",
        );

        // Reload `focus "none"` (cuts beam, keeps move animation) for exact `off` pairs.
        reload_meas(&mut f, BEAM_OFF, FLEX, MOTION_ANIMS);
        let off1 = render_at(&mut f, t1);
        let off2 = render_at(&mut f, t2);
        // Reload resting-only ring for exact `pinned` pairs at the same instants.
        reload_meas(&mut f, BEAM_PINNED, FLEX, MOTION_ANIMS);
        let pinned1 = render_at(&mut f, t1);
        let pinned2 = render_at(&mut f, t2);

        for (tag, on, off, pinned, rect) in [
            ("move-t1", &on1, &off1, &pinned1, rect1),
            ("move-t2", &on2, &off2, &pinned2, rect2),
        ] {
            let stats = measure_reach(on, off, rect, moving_bound);
            assert_reach_confined(tag, &stats);
            let (beam_px, beam_max) = diff(on, pinned);
            let on_peak = light_map(on, off).into_iter().max().unwrap();
            let pinned_peak = light_map(pinned, off).into_iter().max().unwrap();
            assert!(
                beam_px > 0 && beam_max >= 15 && on_peak > pinned_peak,
                "{tag}: active beam not visible above pinned rest ring \
                 (beam_px={beam_px}, beam_max={beam_max}, on_peak={on_peak}, pinned_peak={pinned_peak})",
            );
        }

        let (_, x1, y1) = brightest_delta_pixel(&on1, &pinned1);
        let (_, x2, y2) = brightest_delta_pixel(&on2, &pinned2);
        let local1 = (x1 as f64 - rect1.loc.x, y1 as f64 - rect1.loc.y);
        let local2 = (x2 as f64 - rect2.loc.x, y2 as f64 - rect2.loc.y);
        let travel = (local2.0 - local1.0).hypot(local2.1 - local1.1);
        assert!(
            travel >= 100.0,
            "move: beam head did not advance around moving slab: {local1:?} -> {local2:?} ({travel:.1} px)",
        );

        // Rest settles quietly after move and beam complete.
        let rest_a = render_at(&mut f, gain_t + Duration::from_secs(4));
        let rest_b = render_at(&mut f, gain_t + Duration::from_secs(5));
        assert_eq!(diff(&rest_a, &rest_b), (0, 0), "move: rest did not settle");
    }

    // --- 2. Resize with active focus beam ---
    {
        let mut f = Fixture::with_config(meas_config(BEAM_ON, FLEX, MOTION_ANIMS));
        f.niri_state().backend.headless().add_renderer().unwrap();
        f.add_output(1, (OUT_W, OUT_H));
        let id = f.add_client();
        open_transparent(&mut f, id, (420, 460));
        let right_surface = open_transparent(&mut f, id, (420, 460));
        let right_id = f.niri().layout.windows().nth(1).unwrap().1.id().get();
        // Start with the left window focused and settled.
        f.niri().layout.focus_left();
        f.niri_state().update_keyboard_focus();
        f.niri().refresh_window_states();
        f.niri().refresh_layout();
        f.niri().refresh_window_rules();
        set_time(&mut f, Duration::ZERO);
        f.niri_complete_animations();
        let _ = render_at(&mut f, Duration::ZERO);

        // Gain focus on right window and start a +200 px linear resize, then
        // re-trigger focus gain on the frozen clock so the beam starts at t=0
        // alongside the resize animation (client roundtrips unfreeze the clock).
        focus_right_gain(&mut f);
        f.niri()
            .layout
            .set_column_width(SizeChange::AdjustFixed(200));
        f.double_roundtrip(id);
        let window = f.client(id).window(&right_surface);
        window.attach_new_shm_buffer(0);
        window.set_size(620, 460);
        window.ack_last_and_commit();
        f.roundtrip(id);
        f.niri().layout.focus_left();
        f.niri_state().update_keyboard_focus();
        f.niri().refresh_window_states();
        f.niri().refresh_layout();
        f.niri().refresh_window_rules();
        let _ = render_at(&mut f, Duration::ZERO);
        focus_right_gain(&mut f);
        let _ = render_at(&mut f, Duration::ZERO);

        let t1 = Duration::from_millis(200);
        let t2 = Duration::from_millis(400);
        let on1 = render_at(&mut f, t1);
        let rect1 = window_rect_by_id(&mut f, right_id);
        let on2 = render_at(&mut f, t2);
        let rect2 = window_rect_by_id(&mut f, right_id);

        assert!(
            rect1.size.w > 420.0 && rect2.size.w > rect1.size.w && rect2.size.w < 620.0,
            "resize did not advance focused window: t1={rect1:?} t2={rect2:?}",
        );

        reload_meas(&mut f, BEAM_OFF, FLEX, MOTION_ANIMS);
        let off1 = render_at(&mut f, t1);
        let off2 = render_at(&mut f, t2);
        reload_meas(&mut f, BEAM_PINNED, FLEX, MOTION_ANIMS);
        let pinned1 = render_at(&mut f, t1);
        let pinned2 = render_at(&mut f, t2);

        for (tag, on, off, pinned, rect) in [
            ("resize-t1", &on1, &off1, &pinned1, rect1),
            ("resize-t2", &on2, &off2, &pinned2, rect2),
        ] {
            let stats = measure_reach(on, off, rect, moving_bound);
            assert_reach_confined(tag, &stats);
            let (beam_px, beam_max) = diff(on, pinned);
            let on_peak = light_map(on, off).into_iter().max().unwrap();
            let pinned_peak = light_map(pinned, off).into_iter().max().unwrap();
            assert!(
                beam_px > 0 && beam_max >= 15 && on_peak > pinned_peak,
                "{tag}: active beam not visible above pinned rest ring \
                 (beam_px={beam_px}, beam_max={beam_max}, on_peak={on_peak}, pinned_peak={pinned_peak})",
            );
        }

        let (_, x1, y1) = brightest_delta_pixel(&on1, &pinned1);
        let (_, x2, y2) = brightest_delta_pixel(&on2, &pinned2);
        let local1 = (x1 as f64 - rect1.loc.x, y1 as f64 - rect1.loc.y);
        let local2 = (x2 as f64 - rect2.loc.x, y2 as f64 - rect2.loc.y);
        let travel = (local2.0 - local1.0).hypot(local2.1 - local1.1);
        assert!(
            travel >= 100.0,
            "resize: beam head did not advance around resizing slab: {local1:?} -> {local2:?} ({travel:.1} px)",
        );

        let rest_a = render_at(&mut f, Duration::from_secs(4));
        let rest_b = render_at(&mut f, Duration::from_secs(5));
        assert_eq!(
            diff(&rest_a, &rest_b),
            (0, 0),
            "resize: rest did not settle"
        );
    }
}
