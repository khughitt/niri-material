//! Matched renders of the attention light (docs/materials/signals.md#attention-light):
//! one signalled window over a flat backdrop, rendered at frozen instants
//! under two response configs from one fixture, the way key_light.rs renders.
//! A reload keeps the material state and its seed, so the pair differs only
//! by what the response changed.

use std::time::Duration;

use niri_config::Config;
use niri_ipc::{SignalLevel, SignalMotion};
use smithay::utils::{Logical, Rectangle};

use super::fixture::Fixture;
use super::frozen_clock::{diff, open, render_at, set_time};
use super::glass_edge::{fixture, BACKDROP, CLEAR, OPAQUE, OUT_H, OUT_W, TRANSLUCENT};
use crate::niri::SetWindowSignalArgs;

const W: u16 = 640;
const H: u16 = 360;
const REST: Duration = Duration::from_secs(2);
const BEVEL: f64 = 12.;
/// One Breathe period: the light's swing at `attention-rate 1`.
const SWING: Duration = Duration::from_millis(4000);

/// The input gate is off in both configs: it reads the real clock, and a slow
/// host would otherwise settle the motion these frozen-clock renders test.
fn config(glass: &str, response: &str) -> Config {
    config_with(glass, response, "")
}

/// `config` with `rules` added to the window rule.
fn config_with(glass: &str, response: &str, rules: &str) -> Config {
    // A round light, 24 px soft and full across the rim, unless the case
    // sets its own: these cases pin the light's mechanics, not its defaults.
    let softness = if response.contains("attention-softness") {
        ""
    } else {
        "attention-softness 24"
    };
    let width = if response.contains("attention-width") {
        ""
    } else {
        "attention-width 0"
    };
    Config::parse_mem(&format!(
        r##"
        hotkey-overlay {{ skip-at-startup; }}
        signal {{ idle-after-ms 0; }}
        layout {{
            gaps 40
            center-focused-column "always"
            background-color "{BACKDROP}"
            focus-ring {{ off; }}
            border {{ off; }}
            shadow {{ off; }}
        }}
        material "attn" {{
            glass {{
                ior 1.5
                thickness 20
                attenuation-color "#dfe8ff"
                attenuation-distance 60
                bevel {BEVEL}
                bevel-profile 2
                offset-x 0
                offset-y 0
                backdrop-blur false
                {glass}
            }}
            response "default" {{
                accent "none"
                focus "none"
                {softness}
                {width}
                {response}
            }}
        }}
        window-rule {{
            material "attn"
            background-effect {{ blur false; noise 0; saturation 1; }}
            {rules}
        }}
        "##
    ))
    .unwrap()
}

/// One resting window under `glass` and `response`, carrying a Demand signal
/// with `motion` and `accent` when `motion` is given.
fn scene(
    glass: &str,
    response: &str,
    motion: Option<SignalMotion>,
    accent: Option<&str>,
) -> Fixture {
    let mut f = fixture(config(glass, response));
    let id = f.add_client();
    open(&mut f, id, (W, H), CLEAR);
    f.niri_state().update_keyboard_focus();
    f.niri().refresh_window_rules();
    f.double_roundtrip(id);
    set_time(&mut f, Duration::ZERO);
    if let Some(motion) = motion {
        signal(&mut f, SignalLevel::Demand, motion, accent);
    }
    f.niri_complete_animations();
    let _ = render_at(&mut f, Duration::ZERO);
    f
}

/// Sets a signal on the fixture's one window.
fn signal(f: &mut Fixture, level: SignalLevel, motion: SignalMotion, accent: Option<&str>) {
    let id = f.niri().layout.windows().next().unwrap().1.id().get();
    f.niri()
        .set_window_signal(SetWindowSignalArgs {
            id,
            source: String::from("familiar"),
            accent: accent.map(String::from),
            level,
            motion,
            tag: None,
            ttl_ms: None,
            after_level: None,
            after_motion: None,
            until_focus: false,
        })
        .unwrap();
}

fn reload(f: &mut Fixture, glass: &str, response: &str) {
    f.niri_state().reload_config(Ok(config(glass, response)));
    f.niri_state().refresh_and_flush_clients();
}

fn slab(f: &mut Fixture) -> Rectangle<f64, Logical> {
    let niri = f.niri();
    let (_, _, workspace) = niri.layout.workspaces().next().unwrap();
    let (tile, pos, _) = workspace.tiles_with_render_positions().next().unwrap();
    let window = Rectangle::new(pos + tile.window_loc(), tile.animated_window_size());
    let glass = niri_config::ResolvedGlass {
        bevel: BEVEL,
        offset_x: 0.,
        offset_y: 0.,
        ..Default::default()
    };
    crate::render_helpers::material::material_frame(window, window, &glass, 1.).slab
}

/// The light a render adds over `dark`, per pixel and channel.
fn added(lit: &[u8], dark: &[u8]) -> Vec<[f64; 3]> {
    lit.chunks_exact(4)
        .zip(dark.chunks_exact(4))
        .map(|(a, b)| [0, 1, 2].map(|c| f64::from(a[c].saturating_sub(b[c]))))
        .collect()
}

/// The centre of the added light, weighted by its brightness, and its total.
fn centroid(light: &[[f64; 3]]) -> ([f64; 2], f64) {
    let (mut x, mut y, mut total) = (0., 0., 0.);
    for (i, px) in light.iter().enumerate() {
        let w: f64 = px.iter().sum();
        x += w * (i % usize::from(OUT_W)) as f64;
        y += w * (i / usize::from(OUT_W)) as f64;
        total += w;
    }
    assert!(total > 0., "the render adds no light");
    ([x / total, y / total], total)
}

fn at(light: &[[f64; 3]], x: f64, y: f64) -> f64 {
    assert!(y >= 0. && y < f64::from(OUT_H));
    light[y as usize * usize::from(OUT_W) + x as usize]
        .iter()
        .sum()
}

/// The lit render under `glass` and `response` against the same scene with
/// the attention response off.
fn light_of(
    glass: &str,
    response: &str,
    accent: Option<&str>,
) -> (Vec<[f64; 3]>, Rectangle<f64, Logical>) {
    let mut f = scene(glass, response, Some(SignalMotion::Static), accent);
    let lit = render_at(&mut f, REST);
    reload(&mut f, glass, r#"attention "none""#);
    let dark = render_at(&mut f, REST);
    let slab = slab(&mut f);
    (added(&lit, &dark), slab)
}

#[test]
fn a_window_with_no_signal_carries_no_attention_light() {
    let mut f = scene("", "", None, None);
    let orbit = render_at(&mut f, REST);
    reload(&mut f, "", r#"attention "none""#);
    let none = render_at(&mut f, REST);
    let (px, max) = diff(&orbit, &none);
    assert_eq!(px, 0, "{px} px differ, max {max}");
}

#[test]
fn the_light_rests_where_the_key_light_strikes_the_rim() {
    // A diagonal light rests on the face corner it comes from, a square one
    // on the middle of its edge: every edge and corner of a square-cornered
    // rim in turn (`the_light_follows_a_rounded_corner` walks the arcs). The
    // glow's centroid sits a little inside the face, where it is not clipped.
    let cases: [(u16, [f64; 2]); 8] = [
        (315, [0., 0.]),
        (0, [0.5, 0.]),
        (45, [1., 0.]),
        (90, [1., 0.5]),
        (135, [1., 1.]),
        (180, [0.5, 1.]),
        (225, [0., 1.]),
        (270, [0., 0.5]),
    ];
    for (azimuth, [u, v]) in cases {
        let (light, slab) = light_of(&format!("key-light-azimuth {azimuth}"), "", None);
        let ([x, y], _) = centroid(&light);
        let face = [slab.size.w - 2. * BEVEL, slab.size.h - 2. * BEVEL];
        let spot = [
            slab.loc.x + BEVEL + u * face[0],
            slab.loc.y + BEVEL + v * face[1],
        ];
        // 2 px along an edge's own axis, 16 px across it or at a corner.
        let slack = |t: f64| if t == 0.5 { 2. } else { 16. };
        assert!(
            (x - spot[0]).abs() < slack(u) && (y - spot[1]).abs() < slack(v),
            "azimuth {azimuth}: light centred at ({x:.1}, {y:.1}), rim point at {spot:?}"
        );
    }
}

#[test]
fn the_light_follows_a_rounded_corner() {
    // A square window with round corners, each its own radius, lit 12
    // degrees to either side of each diagonal. The two lights mirror each
    // other across that diagonal, the later azimuth clockwise of the
    // earlier, and both sit just inside that corner's own arc, where the
    // glow's centroid falls: a walk that misplaced or reversed an arc, or
    // read another corner's radius, would break one of these.
    const SIDE: u16 = 360;
    // Top-left, top-right, bottom-right, bottom-left: each large enough
    // that a light 12 degrees off the diagonal still lands on its arc, and
    // each at least 25 px from the others, beyond the arc test's slack.
    const RADII: [f64; 4] = [140., 90., 115., 165.];
    let [tl, tr, br, bl] = RADII;
    let rules =
        format!("geometry-corner-radius {tl} {tr} {br} {bl}\n            clip-to-geometry true");
    let light = |azimuth: u16| {
        let glass = format!("key-light-azimuth {azimuth}");
        let mut f = fixture(config_with(&glass, "", &rules));
        let id = f.add_client();
        open(&mut f, id, (SIDE, SIDE), CLEAR);
        f.niri_state().update_keyboard_focus();
        f.niri().refresh_window_rules();
        f.double_roundtrip(id);
        set_time(&mut f, Duration::ZERO);
        signal(&mut f, SignalLevel::Demand, SignalMotion::Static, None);
        f.niri_complete_animations();
        let _ = render_at(&mut f, Duration::ZERO);
        let lit = render_at(&mut f, REST);
        f.niri_state()
            .reload_config(Ok(config_with(&glass, r#"attention "none""#, &rules)));
        f.niri_state().refresh_and_flush_clients();
        let dark = render_at(&mut f, REST);
        let slab = slab(&mut f);
        (centroid(&added(&lit, &dark)).0, slab)
    };
    // The corner each diagonal points at, as signs from the window's centre,
    // and its radius.
    for (diagonal, [sx, sy], radius) in [
        (315, [-1., -1.], tl),
        (45, [1., -1.], tr),
        (135, [1., 1.], br),
        (225, [-1., 1.], bl),
    ] {
        let (a, slab) = light(diagonal - 12);
        let (b, _) = light(diagonal + 12);
        let mid = [slab.loc.x + slab.size.w / 2., slab.loc.y + slab.size.h / 2.];
        let half = slab.size.w / 2. - BEVEL;
        assert_eq!(slab.size.w, slab.size.h, "a square slab");
        let a = [a[0] - mid[0], a[1] - mid[1]];
        let b = [b[0] - mid[0], b[1] - mid[1]];
        let mirrored = if sx == sy {
            [a[1], a[0]]
        } else {
            [-a[1], -a[0]]
        };
        assert!(
            (mirrored[0] - b[0]).abs() < 2. && (mirrored[1] - b[1]).abs() < 2.,
            "diagonal {diagonal}: {a:?} does not mirror {b:?}"
        );
        assert!(
            (a[0] - b[0]).hypot(a[1] - b[1]) > 60. && a[0] * b[1] - a[1] * b[0] > 0.,
            "diagonal {diagonal}: {b:?} is not clockwise of {a:?}"
        );
        let arc = [sx * (half - radius), sy * (half - radius)];
        for p in [a, b] {
            let r = (p[0] - arc[0]).hypot(p[1] - arc[1]);
            assert!(
                r < radius
                    && r > radius - 24.
                    && sx * (p[0] - arc[0]) > 0.
                    && sy * (p[1] - arc[1]) > 0.,
                "diagonal {diagonal}: {p:?} is {r:.1} px from the arc's centre {arc:?}"
            );
        }
    }
}

#[test]
fn the_light_fades_along_the_rim_and_into_the_face_without_an_edge() {
    let (light, slab) = light_of("key-light-azimuth 90", "", None);
    let mid = slab.loc.y + slab.size.h / 2.;
    let bevel_x = slab.loc.x + slab.size.w - BEVEL / 2.;
    let peak = at(&light, bevel_x, mid);
    assert!(peak > 60., "the light is visible on the bevel: {peak}");
    // Along the bevel: a smooth fall from the centre, gone three radii out,
    // and no step larger than a small share of the peak.
    let mut last = peak;
    for d in 1..=96 {
        let v = at(&light, bevel_x, mid + f64::from(d));
        assert!(v <= last + 3., "{d} px out: {v} after {last}");
        assert!(
            last - v < 0.12 * peak,
            "a hard step {d} px out: {last} to {v}"
        );
        last = v;
    }
    assert!(at(&light, bevel_x, mid + 24.) > 0.3 * peak);
    assert!(at(&light, bevel_x, mid + 80.) < 0.05 * peak);
    // Into the face: the same fall, with no step at the face edge. The
    // bevel's own shading differs from the face's, so the encoded light may
    // rise a little across that edge; it never jumps.
    let face_x = slab.loc.x + slab.size.w - BEVEL;
    let mut last = at(&light, face_x + 1., mid);
    for d in 0..=80 {
        let v = at(&light, face_x - f64::from(d), mid);
        assert!(v <= last + 0.08 * peak, "{d} px in: {v} after {last}");
        assert!(
            last - v < 0.12 * peak,
            "a hard step {d} px in: {last} to {v}"
        );
        last = v;
    }
    assert!(
        last < 0.05 * peak,
        "the light is gone 80 px into the face: {last}"
    );
}

#[test]
fn the_light_has_no_seam_where_two_edges_meet() {
    // A light on the top edge, a little right of the top-left corner, wide
    // enough to reach past the corner's diagonal: the glow crosses it smoothly.
    let (light, slab) = light_of("key-light-azimuth 330", "attention-softness 80", None);
    let face = [slab.loc.x + BEVEL, slab.loc.y + BEVEL];
    let peak = at(&light, face[0] + slab.size.w / 4., slab.loc.y + BEVEL / 2.);
    assert!(peak > 60., "the light is visible on the top bevel: {peak}");
    for depth in [20., 40., 70.] {
        let y = face[1] + depth;
        let mut last = at(&light, face[0] + 4., y);
        assert!(
            last > 6.,
            "the glow reaches {depth} px into the corner: {last}"
        );
        for d in 5..=(2. * depth) as i32 + 20 {
            let v = at(&light, face[0] + f64::from(d), y);
            assert!(
                (v - last).abs() < 0.06 * peak,
                "a seam {d} px along, {depth} px in: {last} to {v}"
            );
            last = v;
        }
    }
}

#[test]
fn a_width_keeps_the_light_inside_the_rim() {
    // A light on the middle of the right edge, asked 3 px across and held to
    // 2 px, a sixth of this 12 px bevel: brightest on the bevel's centre line,
    // a fraction of that near the bevel's two edges, and gone a few px into
    // the face.
    let (light, slab) = light_of("key-light-azimuth 90", "attention-width 3", None);
    let mid = slab.loc.y + slab.size.h / 2.;
    let outer = slab.loc.x + slab.size.w;
    let across = |d: f64| at(&light, outer - d, mid);
    let peak = across(BEVEL / 2.);
    assert!(peak > 60., "the light is visible mid-bevel: {peak}");
    // The encoded fall is gentler than the linear Gaussian, and the same on
    // both sides of the centre line.
    for d in [1.5, BEVEL - 1.5] {
        assert!(
            across(d) < 0.5 * peak,
            "{d} px from the silhouette: {} of a peak of {peak}",
            across(d)
        );
    }
    assert!(
        (across(2.5) - across(BEVEL - 2.5)).abs() < 0.1 * peak,
        "centred on the bevel: {} and {}",
        across(2.5),
        across(BEVEL - 2.5)
    );
    assert!(
        across(BEVEL + 4.5) < 0.02 * peak,
        "gone 5 px into the face: {}",
        across(BEVEL + 4.5)
    );
    // Along the rim the light keeps its softness.
    let along = at(&light, outer - BEVEL / 2., mid + 24.);
    assert!(
        along > 0.3 * peak && along < 0.9 * peak,
        "one radius along the rim: {along} of {peak}"
    );
    // Width 0 is the round light: full at the silhouette, and well into the face.
    let (round, _) = light_of("key-light-azimuth 90", "", None);
    let edge = at(&round, outer - 1.5, mid);
    assert!(
        edge > 0.6 * at(&round, outer - BEVEL / 2., mid),
        "unconfined at the silhouette: {edge}"
    );
    assert!(at(&round, outer - BEVEL - 12., mid) > 20.);
}

#[test]
fn a_width_is_held_to_a_sixth_of_the_rim() {
    // This bevel is 12 px, so the band's radius stops at 2 px: asking for 3
    // draws the same light, and 1 px a thinner one. The cap is what keeps a
    // wide ask from being cut at the silhouette.
    let (three, slab) = light_of("key-light-azimuth 90", "attention-width 3", None);
    let (two, _) = light_of("key-light-azimuth 90", "attention-width 2", None);
    let (one, _) = light_of("key-light-azimuth 90", "attention-width 1", None);
    assert!(three == two, "3 px draws as the 2 px this rim allows");
    // 3 px off the rim's middle line.
    let mid = slab.loc.y + slab.size.h / 2.;
    let off_centre = |light: &[[f64; 3]]| at(light, slab.loc.x + slab.size.w - 3., mid);
    assert!(
        off_centre(&two) > 20. && off_centre(&one) < 0.5 * off_centre(&two),
        "1 px is thinner than 2: {} and {}",
        off_centre(&one),
        off_centre(&two)
    );
}

#[test]
fn a_streak_turns_a_corner_on_the_rims_middle() {
    // The default rests on a corner (azimuth 315) and the owner's on the
    // opposite one. `a` px along one edge and `b` along the other, from the
    // slab's outer corner: the streak is brightest on the rim's middle line,
    // the same on both arms, whole where they meet, and absent from the
    // silhouette, the outer corner and the face.
    for (azimuth, inward) in [(315, 1.), (135, -1.)] {
        let (light, slab) = light_of(
            &format!("key-light-azimuth {azimuth}"),
            "attention-width 3",
            None,
        );
        let corner = if inward > 0. {
            [slab.loc.x, slab.loc.y]
        } else {
            // The last pixel inside the slab, so both corners sample alike.
            [slab.loc.x + slab.size.w - 1., slab.loc.y + slab.size.h - 1.]
        };
        let px = |a: f64, b: f64| at(&light, corner[0] + inward * a, corner[1] + inward * b);
        let half = BEVEL / 2.;
        let peak = px(BEVEL, half);
        assert!(
            peak > 60.,
            "azimuth {azimuth}: lit beside the corner: {peak}"
        );
        let mut last = [peak, px(half, BEVEL)];
        for t in 0..=60 {
            let along = BEVEL + f64::from(t);
            let arms = [px(along, half), px(half, along)];
            assert!(
                (arms[0] - arms[1]).abs() < 0.1 * peak,
                "azimuth {azimuth}: the arms differ {t} px along: {arms:?}"
            );
            for (v, was) in arms.iter().zip(last) {
                assert!(
                    (was - v).abs() < 0.12 * peak,
                    "azimuth {azimuth}: a step {t} px along: {was} to {v}"
                );
            }
            for across in [1., BEVEL - 2.] {
                assert!(
                    px(along, across) < 0.5 * peak.max(arms[0]),
                    "azimuth {azimuth}: {} at {across} px across, {t} px along",
                    px(along, across)
                );
            }
            last = arms;
        }
        assert!(
            last[0] < 0.2 * peak,
            "azimuth {azimuth}: faded 60 px along: {last:?}"
        );
        // Where the arms meet: on the diagonal the middle line is 7 px in.
        assert!(
            px(7., 7.) > 0.7 * peak,
            "azimuth {azimuth}: whole at the turn: {} of {peak}",
            px(7., 7.)
        );
        assert!(
            px(1., 1.) < 0.5 * peak,
            "azimuth {azimuth}: the outer corner: {}",
            px(1., 1.)
        );
        assert!(
            px(BEVEL + 5., BEVEL + 5.) < 0.02 * peak,
            "azimuth {azimuth}: the face: {}",
            px(BEVEL + 5., BEVEL + 5.)
        );
    }
}

#[test]
fn softness_widens_the_light_and_intensity_brightens_it() {
    let (base, slab) = light_of("key-light-azimuth 90", "", None);
    let (soft, _) = light_of("key-light-azimuth 90", "attention-softness 60", None);
    let (bright, _) = light_of("key-light-azimuth 90", "attention-intensity 2", None);
    let (off, _) = light_of_or_none("key-light-azimuth 90", "attention-intensity 0");
    let mid = slab.loc.y + slab.size.h / 2.;
    let bevel_x = slab.loc.x + slab.size.w - BEVEL / 2.;
    let far = |light: &[[f64; 3]]| at(light, bevel_x, mid + 70.);
    assert!(
        far(&soft) > far(&base) + 20.,
        "70 px out: {} at softness 60 against {} at 24",
        far(&soft),
        far(&base)
    );
    let peak = |light: &[[f64; 3]]| at(light, bevel_x, mid);
    assert!(
        peak(&bright) > 1.3 * peak(&base),
        "{} at intensity 2 against {} at 1",
        peak(&bright),
        peak(&base)
    );
    assert_eq!(off, 0, "intensity 0 is no light");
}

/// How many pixels the attention light changes under `response`.
fn light_of_or_none(glass: &str, response: &str) -> (usize, u8) {
    let mut f = scene(glass, response, Some(SignalMotion::Static), None);
    let lit = render_at(&mut f, REST);
    reload(&mut f, glass, r#"attention "none""#);
    let dark = render_at(&mut f, REST);
    diff(&lit, &dark)
}

#[test]
fn the_light_takes_the_accent_and_otherwise_the_key_light_colour() {
    let hue = |light: &[[f64; 3]]| {
        let mut sum = [0.; 3];
        for px in light {
            for c in 0..3 {
                sum[c] += px[c];
            }
        }
        sum
    };
    let (white, _) = light_of("", "", None);
    let [r, g, b] = hue(&white);
    assert!(g > 0.8 * r && b > 0.8 * r, "a white key light: {r} {g} {b}");
    let (amber, _) = light_of(r##"key-light-color "#ff9a3c""##, "", None);
    let [r, g, b] = hue(&amber);
    assert!(
        r > 1.5 * g && g > 1.5 * b,
        "an amber key light: {r} {g} {b}"
    );
    let (accent, _) = light_of(r##"key-light-color "#ff9a3c""##, "", Some("#2060ff"));
    let [r, g, b] = hue(&accent);
    assert!(
        b > 1.5 * r && b > 1.5 * g,
        "a blue accent wins: {r} {g} {b}"
    );
}

/// The light's centre at three instants a quarter swing apart.
fn centres(response: &str, motion: SignalMotion) -> Vec<[f64; 2]> {
    let mut f = scene("", response, Some(motion), None);
    let times = [REST, REST + SWING / 4, REST + SWING / 2];
    let lit: Vec<Vec<u8>> = times.iter().map(|t| render_at(&mut f, *t)).collect();
    reload(&mut f, "", r#"attention "none""#);
    let dark = render_at(&mut f, REST);
    lit.iter().map(|l| centroid(&added(l, &dark)).0).collect()
}

fn spread(centres: &[[f64; 2]]) -> f64 {
    let mut max = 0f64;
    for a in centres {
        for b in centres {
            max = max.max((a[0] - b[0]).hypot(a[1] - b[1]));
        }
    }
    max
}

/// Signed arc distance of `point` along `slab`'s face perimeter from the
/// top-left face corner, in `(-P / 2, P / 2]`, clockwise positive.
fn rim_arc([x, y]: [f64; 2], slab: Rectangle<f64, Logical>) -> f64 {
    let x0 = slab.loc.x + BEVEL;
    let y0 = slab.loc.y + BEVEL;
    let w = slab.size.w - 2. * BEVEL;
    let h = slab.size.h - 2. * BEVEL;
    let p = 2. * (w + h);
    let cx = (x - x0).clamp(0., w);
    let cy = (y - y0).clamp(0., h);
    let (_, arc) = [
        ((y - y0).abs(), cx),
        ((x - (x0 + w)).abs(), w + cy),
        ((y - (y0 + h)).abs(), w + h + (w - cx)),
        ((x - x0).abs(), 2. * w + h + (h - cy)),
    ]
    .into_iter()
    .min_by(|a, b| a.0.total_cmp(&b.0))
    .unwrap();
    if arc > p / 2. {
        arc - p
    } else {
        arc
    }
}

fn rim_span(centres: &[[f64; 2]], slab: Rectangle<f64, Logical>) -> f64 {
    let mut min = f64::INFINITY;
    let mut max = f64::NEG_INFINITY;
    for &p in centres {
        let arc = rim_arc(p, slab);
        min = min.min(arc);
        max = max.max(arc);
    }
    max - min
}

#[test]
fn rim_arc_tracks_signed_perimeter_position_past_corners() {
    let slab = Rectangle::from_size((f64::from(W), f64::from(H)).into());
    let x0 = BEVEL;
    let y0 = BEVEL;
    let w = f64::from(W) - 2. * BEVEL;
    let h = f64::from(H) - 2. * BEVEL;
    assert_eq!(rim_arc([x0 + 238., y0], slab), 238.);
    assert_eq!(rim_arc([x0, y0 + 238.], slab), -238.);
    assert_eq!(rim_arc([x0 + 476., y0], slab), 476.);
    // 476 px counter-clockwise wraps around the bottom-left corner onto the bottom edge.
    assert_eq!(rim_arc([x0 + (476. - h), y0 + h], slab), -476.);
    assert!((rim_arc([x0 + 10., y0 + 10.], slab)).abs() <= 10.);
    assert_eq!(
        rim_span(&[[x0 + 476., y0], [x0 + (476. - h), y0 + h]], slab),
        952.
    );
    assert_eq!(rim_arc([x0 + w, y0 + 50.], slab), w + 50.);
}

#[test]
fn the_light_travels_under_a_breathing_signal_and_rests_otherwise() {
    // Compare default travel (0.25) and double travel (0.5) on one fixture
    // so both share the window's seed and phase, measured along the rim: at
    // travel 0.5 the swing wraps around the bottom-left corner, so Euclidean
    // chord distance understates it relative to travel 0.25.
    let mut f = scene("", "", Some(SignalMotion::Breathe), None);
    let slab = slab(&mut f);
    reload_quietly(&mut f, r#"attention "none""#);
    let dark = render_at(&mut f, REST);
    let sample = |f: &mut Fixture, response: &str, base: Duration| -> Vec<[f64; 2]> {
        reload_quietly(f, response);
        let _ = render_at(f, base - SWING);
        [base, base + SWING / 4, base + SWING / 2]
            .into_iter()
            .map(|t| centroid(&added(&render_at(f, t), &dark)).0)
            .collect()
    };
    let moving = rim_span(&sample(&mut f, "", REST + 2 * SWING), slab);
    assert!(moving > 60., "the light moved {moving:.1} px");
    let wide = rim_span(
        &sample(&mut f, "attention-travel 0.5", REST + 4 * SWING),
        slab,
    );
    assert!(wide > 1.5 * moving, "{wide:.1} px at twice the travel");
    for (response, motion) in [
        ("attention-rate 0", SignalMotion::Breathe),
        ("attention-travel 0", SignalMotion::Breathe),
        ("", SignalMotion::Static),
    ] {
        let still = spread(&centres(response, motion));
        assert!(still < 0.5, "{response:?} {motion:?}: moved {still:.2} px");
    }
}

/// Instants after a change to the light's swing, in ms: the
/// `material-signal` ease is 400 ms.
const EASE_SAMPLES: [u64; 8] = [0, 50, 100, 150, 200, 300, 400, 500];

/// A window breathing under the default response, with its render under
/// `attention "none"` and an instant at which its light is near the end of
/// its swing, after every ease has settled. The reload there and back keeps
/// the seed.
fn breathing_far_from_rest() -> (Fixture, Vec<u8>, Duration) {
    let mut f = scene("", "", Some(SignalMotion::Breathe), None);
    reload_quietly(&mut f, r#"attention "none""#);
    let dark = render_at(&mut f, REST);
    reload_quietly(&mut f, "");
    let _ = render_at(&mut f, REST);
    let rest = rest_point();
    let dist_at = |f: &mut Fixture, t: Duration| {
        let ([x, y], _) = centroid(&added(&render_at(f, t), &dark));
        (t, (x - rest[0]).hypot(y - rest[1]))
    };
    let coarse = (0..8)
        .map(|k| dist_at(&mut f, REST + SWING + SWING * k / 8))
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .unwrap();
    // Refine to SWING / 16 (within 125 ms of the extremum) so callers
    // straddling the peak do not start far onto the return stroke.
    let step = SWING / 16;
    let far = [
        dist_at(&mut f, coarse.0 - step),
        coarse,
        dist_at(&mut f, coarse.0 + step),
    ]
    .into_iter()
    .max_by(|a, b| a.1.total_cmp(&b.1))
    .unwrap()
    .0;
    (f, dark, far)
}

/// `reload` for the ease tests: the new config without the refresh. The
/// refresh redraws the output, and a redraw freezes the clock at the output's
/// next presentation time on the host's monotonic clock, so an ease it
/// started would run far past these frozen instants. The next `render_at`
/// picks the change up at its own time.
fn reload_quietly(f: &mut Fixture, response: &str) {
    f.niri_state().reload_config(Ok(config("", response)));
}

/// Where the default light rests.
fn rest_point() -> [f64; 2] {
    centroid(&light_of("", "", None).0).0
}

/// The light's centre at `EASE_SAMPLES` (up to `count` of them) after `at`,
/// in order: a change takes effect at the first frame after it, and the
/// ease runs from that frame's time.
fn centres_after(f: &mut Fixture, dark: &[u8], at: Duration, count: usize) -> Vec<[f64; 2]> {
    eased_frames(f, dark, at, count)
        .into_iter()
        .map(|(centre, _)| centre)
        .collect()
}

/// `centres_after`, each sample with whether the animation loop still runs
/// after that frame.
fn eased_frames(f: &mut Fixture, dark: &[u8], at: Duration, count: usize) -> Vec<([f64; 2], bool)> {
    EASE_SAMPLES[..count]
        .iter()
        .map(|ms| {
            let lit = render_at(f, at + Duration::from_millis(*ms));
            let ongoing = f.niri().layout.are_animations_ongoing(None);
            (centroid(&added(&lit, dark)).0, ongoing)
        })
        .collect()
}

#[test]
fn the_light_eases_to_rest_when_its_swing_stops() {
    // Each way a travelling light comes to rest while still lit: the signal's
    // motion, a reload that takes away its rate, and the level dropping to
    // `Quiet` (the light fades as it goes, so only the start of that ease is
    // bright enough to place). Idle input is the same change, but its gate
    // reads the real clock.
    type Stop = fn(&mut Fixture, Duration);
    let stops: [(&str, Stop, usize); 3] = [
        (
            "motion",
            |f, _| signal(f, SignalLevel::Demand, SignalMotion::Static, None),
            EASE_SAMPLES.len(),
        ),
        (
            "rate",
            |f, _| reload_quietly(f, "attention-rate 0"),
            EASE_SAMPLES.len(),
        ),
        (
            "quiet",
            |f, _| signal(f, SignalLevel::Quiet, SignalMotion::Breathe, None),
            3,
        ),
    ];
    let rest = rest_point();
    let dist = |[x, y]: [f64; 2]| (x - rest[0]).hypot(y - rest[1]);
    for (name, stop, count) in stops {
        let (mut f, dark, far) = breathing_far_from_rest();
        // One swing later the light is at the same point of its swing.
        let at = far + SWING;
        let before = centroid(&added(&render_at(&mut f, at), &dark)).0;
        assert!(dist(before) > 40., "{name}: {before:?} is too near rest");
        assert!(
            !f.niri().layout.are_animations_ongoing(None),
            "{name}: a settled swing holds no animation"
        );
        stop(&mut f, at);
        let frames = eased_frames(&mut f, &dark, at, count);
        let path: Vec<[f64; 2]> = frames.iter().map(|(centre, _)| *centre).collect();
        let d: Vec<f64> = path.iter().copied().map(dist).collect();
        let jump = (path[0][0] - before[0]).hypot(path[0][1] - before[1]);
        assert!(
            jump < 1.,
            "{name}: jumped {jump:.1} px at the change: {d:.1?}"
        );
        let moving = EASE_SAMPLES[..count].iter().filter(|ms| **ms < 400).count();
        // Under `motion` and `rate` the level holds, so nothing but the ease
        // keeps the loop running; under `quiet` the level crossfades too.
        assert!(
            frames[..moving].iter().all(|(_, ongoing)| *ongoing),
            "{name}: the ease runs on the animation loop"
        );
        for i in 1..moving {
            assert!(
                d[i] < d[i - 1] - 0.5,
                "{name}: not nearing rest at {} ms: {d:.1?}",
                EASE_SAMPLES[i]
            );
        }
        if count == EASE_SAMPLES.len() {
            assert!(
                d[moving..].iter().all(|d| *d < 0.5),
                "{name}: not at rest once the ease ends: {d:.1?}"
            );
            assert!(
                frames[moving..].iter().all(|(_, ongoing)| !*ongoing),
                "{name}: the clock stops with the ease"
            );
        }
    }
}

#[test]
fn the_light_leaves_rest_without_a_jump_when_it_starts_travelling() {
    let (mut f, dark, far) = breathing_far_from_rest();
    signal(&mut f, SignalLevel::Demand, SignalMotion::Static, None);
    let _ = render_at(&mut f, far + SWING);
    // Settled at rest, then breathing again so the 500 ms ease window
    // straddles the swing's peak rather than trailing past it onto the
    // return stroke.
    let at = far + 2 * SWING - Duration::from_millis(250);
    let rested = centroid(&added(&render_at(&mut f, at - SWING / 2), &dark)).0;
    signal(&mut f, SignalLevel::Demand, SignalMotion::Breathe, None);
    let path = centres_after(&mut f, &dark, at, EASE_SAMPLES.len());
    let step = |a: [f64; 2], b: [f64; 2]| (a[0] - b[0]).hypot(a[1] - b[1]);
    let out = step(path[EASE_SAMPLES.len() - 1], rested);
    assert!(out > 40., "back on its swing, {out:.1} px from rest");
    assert!(
        step(path[0], rested) < 0.5,
        "the first frame leaves rest: {path:.1?}"
    );
    for i in 1..path.len() {
        let moved = step(path[i], path[i - 1]);
        assert!(
            moved < 0.5 * out,
            "{moved:.1} px in one step at {} ms: {path:.1?}",
            EASE_SAMPLES[i]
        );
    }
}

#[test]
fn an_interrupted_ease_turns_back_from_where_the_light_is() {
    // Input returning halfway home: the light turns from where the first
    // ease has brought it, not from either end.
    let (mut f, dark, far) = breathing_far_from_rest();
    let at = far + SWING;
    let start = centroid(&added(&render_at(&mut f, at), &dark)).0;
    signal(&mut f, SignalLevel::Demand, SignalMotion::Static, None);
    // The ease starts on the first frame after the change.
    let _ = render_at(&mut f, at);
    let half = at + Duration::from_millis(150);
    let midway = centroid(&added(&render_at(&mut f, half), &dark)).0;
    signal(&mut f, SignalLevel::Demand, SignalMotion::Breathe, None);
    let turned = centroid(&added(&render_at(&mut f, half), &dark)).0;
    let step = |a: [f64; 2], b: [f64; 2]| (a[0] - b[0]).hypot(a[1] - b[1]);
    assert!(
        step(start, midway) > 10.,
        "the first ease moved {start:?} to {midway:?}"
    );
    assert!(
        step(turned, midway) < 0.5,
        "turned back at {turned:?}, the light was at {midway:?}"
    );
}

#[test]
fn a_flash_blinks_the_light_where_it_rests() {
    let mut f = scene("", "", Some(SignalMotion::Flash), None);
    // The flash square: lit from 50 ms to 250 ms of each 500 ms, dark after 300 ms.
    let on = render_at(&mut f, Duration::from_millis(2120));
    let off = render_at(&mut f, Duration::from_millis(2400));
    reload(&mut f, "", r#"attention "none""#);
    let dark = render_at(&mut f, Duration::from_millis(2400));
    assert_eq!(diff(&off, &dark).0, 0, "dark on the off half");
    let slab = slab(&mut f);
    let ([x, y], _) = centroid(&added(&on, &dark));
    let corner = [slab.loc.x + BEVEL, slab.loc.y + BEVEL];
    assert!(
        (x - corner[0]).abs() < 16. && (y - corner[1]).abs() < 16.,
        "flash centred at ({x:.1}, {y:.1}), face corner at {corner:?}"
    );
}

/// The glass and resting response of Prism's unfocused terminal material as
/// pinned on 2026-12-11, the window an attention signal usually lands on,
/// under the key light the owner chose that day: warm sun from 135 degrees,
/// so the light rests on the bottom-right corner.
const SHEET_GLASS: &str = r##"
                ior 1
                thickness 59.7
                attenuation-color "#0C1314"
                attenuation-distance 45
                chromatic-aberration 0.46
                distortion 0 scale=0.62
                roughness 0.02
                reflection 0.02
                edge-highlight 0.18
                transmit { saturation 0.85; noise 0; tint; }
                backdrop-blur false
                bevel 14
                bevel-profile 1.4
                offset-x -4
                offset-y -8
                key-light-color "#ffd9a0"
                key-light-azimuth 135"##;
const SHEET_RESPONSE: &str = r##"
                accent "ring"
                accent-tint 0.24
                focus "none"
                ring-gap 5
                ring-width 1.2
                ring-accent 0.2"##;

fn sheet_config(response: &str) -> Config {
    Config::parse_mem(&format!(
        r##"
        hotkey-overlay {{ skip-at-startup; }}
        signal {{ idle-after-ms 0; }}
        layout {{
            gaps 40
            center-focused-column "always"
            background-color "#3a4450"
            focus-ring {{ off; }}
            border {{ off; }}
            shadow {{ off; }}
        }}
        material "terminal" {{
            glass {{{SHEET_GLASS}
            }}
            response "default" {{{SHEET_RESPONSE}
                {response}
            }}
        }}
        window-rule {{
            material "terminal"
            background-effect {{ blur false; noise 0; saturation 1; }}
        }}
        "##
    ))
    .unwrap()
}

/// One sheet row: its directory name, the response lines it adds to the
/// resting response, the signal's motion and accent, the swing it records
/// and the frames across it.
struct SheetCase {
    name: &'static str,
    response: &'static str,
    motion: SignalMotion,
    accent: Option<&'static str>,
    period_ms: u64,
    frames: u32,
}

const AMBER: Option<&str> = Some("#e5a33c");

/// The rows. The two `control` rows carry no key of the attention light, so
/// the revision before it renders them as its rim-orbit: 32 frames, one per
/// breath bucket.
const SHEET_CASES: &[SheetCase] = &[
    SheetCase {
        name: "control-breathe",
        response: "",
        motion: SignalMotion::Breathe,
        accent: AMBER,
        period_ms: 4000,
        frames: 32,
    },
    SheetCase {
        name: "control-pulse",
        response: "",
        motion: SignalMotion::Pulse,
        accent: AMBER,
        period_ms: 1200,
        frames: 32,
    },
    SheetCase {
        name: "default",
        response: "",
        motion: SignalMotion::Breathe,
        accent: AMBER,
        period_ms: 4000,
        frames: 96,
    },
    SheetCase {
        name: "round-3",
        response: "attention-width 0; attention-softness 3",
        motion: SignalMotion::Breathe,
        accent: AMBER,
        period_ms: 4000,
        frames: 96,
    },
    SheetCase {
        name: "bead-2",
        response: "attention-width 2; attention-softness 2",
        motion: SignalMotion::Breathe,
        accent: AMBER,
        period_ms: 4000,
        frames: 96,
    },
    SheetCase {
        name: "bead-3",
        response: "attention-width 3; attention-softness 3",
        motion: SignalMotion::Breathe,
        accent: AMBER,
        period_ms: 4000,
        frames: 96,
    },
    SheetCase {
        name: "bead-4",
        response: "attention-width 4; attention-softness 4",
        motion: SignalMotion::Breathe,
        accent: AMBER,
        period_ms: 4000,
        frames: 96,
    },
    SheetCase {
        name: "streak-12",
        response: "attention-softness 12",
        motion: SignalMotion::Breathe,
        accent: AMBER,
        period_ms: 4000,
        frames: 96,
    },
    SheetCase {
        name: "streak-48",
        response: "attention-softness 48",
        motion: SignalMotion::Breathe,
        accent: AMBER,
        period_ms: 4000,
        frames: 96,
    },
    SheetCase {
        name: "round-48",
        response: "attention-width 0; attention-softness 48",
        motion: SignalMotion::Breathe,
        accent: AMBER,
        period_ms: 4000,
        frames: 96,
    },
    SheetCase {
        name: "round-96",
        response: "attention-width 0; attention-softness 96",
        motion: SignalMotion::Breathe,
        accent: AMBER,
        period_ms: 4000,
        frames: 96,
    },
    SheetCase {
        name: "bright-2",
        response: "attention-intensity 2",
        motion: SignalMotion::Breathe,
        accent: AMBER,
        period_ms: 4000,
        frames: 96,
    },
    SheetCase {
        name: "travel-50",
        response: "attention-travel 0.5",
        motion: SignalMotion::Breathe,
        accent: AMBER,
        period_ms: 4000,
        frames: 96,
    },
    SheetCase {
        name: "rate-half",
        response: "attention-rate 0.5",
        motion: SignalMotion::Breathe,
        accent: AMBER,
        period_ms: 8000,
        frames: 96,
    },
    SheetCase {
        name: "no-accent",
        response: "",
        motion: SignalMotion::Breathe,
        accent: None,
        period_ms: 4000,
        frames: 96,
    },
    SheetCase {
        name: "pulse",
        response: "",
        motion: SignalMotion::Pulse,
        accent: AMBER,
        period_ms: 1200,
        frames: 96,
    },
];

/// A window that holds still: what it shows at one level, over one content.
struct LevelCase {
    name: &'static str,
    level: Option<SignalLevel>,
    content: u32,
}

/// The stills beside the rows: the standing glow at each level, with the
/// unsignalled window as their reference, and a Demand over opaque content.
const LEVEL_CASES: &[LevelCase] = &[
    LevelCase {
        name: "level-none",
        level: None,
        content: TRANSLUCENT,
    },
    LevelCase {
        name: "level-active",
        level: Some(SignalLevel::Active),
        content: TRANSLUCENT,
    },
    LevelCase {
        name: "level-notice",
        level: Some(SignalLevel::Notice),
        content: TRANSLUCENT,
    },
    LevelCase {
        name: "level-demand",
        level: Some(SignalLevel::Demand),
        content: TRANSLUCENT,
    },
    LevelCase {
        name: "opaque-demand",
        level: Some(SignalLevel::Demand),
        content: OPAQUE,
    },
];

/// The sheet's window under `response`, carrying `signal` when one is given.
fn sheet_scene(
    response: &str,
    content: u32,
    signal_of: Option<(SignalLevel, SignalMotion, Option<&str>)>,
) -> Fixture {
    let mut f = fixture(sheet_config(response));
    let id = f.add_client();
    open(&mut f, id, (900, 560), content);
    f.niri_state().update_keyboard_focus();
    f.niri().refresh_window_rules();
    f.double_roundtrip(id);
    set_time(&mut f, Duration::ZERO);
    if let Some((level, motion, accent)) = signal_of {
        signal(&mut f, level, motion, accent);
    }
    f.niri_complete_animations();
    let _ = render_at(&mut f, Duration::ZERO);
    f
}

fn write_frame(f: &mut Fixture, at: Duration, path: &std::path::Path) {
    let frame = render_at(f, at);
    let file = std::fs::File::create(path).unwrap();
    crate::utils::write_png_rgba8(file, OUT_W.into(), OUT_H.into(), &frame).unwrap();
}

/// Writes one swing of every sheet row as PNG frames after `rest.png`, the
/// same window holding still, and one frame of every level still, with
/// `manifest.json`, under `ATTENTION_LIGHT_DUMP`.
/// `ATTENTION_LIGHT_ROWS=control` selects the control rows alone, for a
/// checkout of the revision before the attention light; a comma-separated
/// list names the rows and stills to write; unset, every row but the control
/// ones and every still is written.
#[test]
#[ignore = "the owner's sheet: run with ATTENTION_LIGHT_DUMP set, then scripts/capture/attention_light_sheet.py"]
fn sheet_frames() {
    let dir = std::env::var_os("ATTENTION_LIGHT_DUMP").expect("set ATTENTION_LIGHT_DUMP");
    let dir = std::path::Path::new(&dir);
    let only = std::env::var("ATTENTION_LIGHT_ROWS").unwrap_or_default();
    let control = only == "control";
    // Any other value names the rows and stills to write, separated by commas.
    let wanted = |name: &str| only.is_empty() || control || only.split(',').any(|n| n == name);
    let mut rows = Vec::new();
    let mut pane = None;
    for case in SHEET_CASES {
        if case.name.starts_with("control") != control || !wanted(case.name) {
            continue;
        }
        // The same window holding still first: where the light rests.
        let mut f = sheet_scene(
            case.response,
            TRANSLUCENT,
            Some((SignalLevel::Demand, SignalMotion::Static, case.accent)),
        );
        let out = dir.join(case.name);
        std::fs::create_dir_all(&out).unwrap();
        write_frame(&mut f, REST, &out.join("rest.png"));
        signal(&mut f, SignalLevel::Demand, case.motion, case.accent);
        f.niri_complete_animations();
        let _ = render_at(&mut f, Duration::ZERO);
        for i in 0..case.frames {
            // The middle of each step: a sample on a boundary, rounded down
            // to the nanosecond, falls back into the step before it.
            let at = REST + Duration::from_millis(case.period_ms) * (2 * i + 1) / (2 * case.frames);
            write_frame(&mut f, at, &out.join(format!("f{i:03}.png")));
        }
        let niri = f.niri();
        let (_, _, workspace) = niri.layout.workspaces().next().unwrap();
        let (tile, pos, _) = workspace.tiles_with_render_positions().next().unwrap();
        let size = tile.animated_window_size();
        let loc = pos + tile.window_loc();
        pane = Some(format!("[{}, {}, {}, {}]", loc.x, loc.y, size.w, size.h));
        rows.push(format!(
            r#"{{"name": "{}", "response": "{}", "motion": "{:?}", "accent": {}, "period_ms": {}, "frames": {}}}"#,
            case.name,
            case.response,
            case.motion,
            case.accent.map_or(String::from("null"), |a| format!("\"{a}\"")),
            case.period_ms,
            case.frames
        ));
    }
    let mut levels = Vec::new();
    for case in LEVEL_CASES.iter().filter(|c| !control && wanted(c.name)) {
        let signal_of = case.level.map(|level| (level, SignalMotion::Static, AMBER));
        let mut f = sheet_scene("", case.content, signal_of);
        let out = dir.join(case.name);
        std::fs::create_dir_all(&out).unwrap();
        write_frame(&mut f, REST, &out.join("f000.png"));
        levels.push(format!(
            r#"{{"name": "{}", "level": {}, "opaque": {}}}"#,
            case.name,
            case.level
                .map_or(String::from("null"), |l| format!("\"{l:?}\"")),
            case.content == OPAQUE
        ));
    }
    std::fs::write(
        dir.join("manifest.json"),
        format!(
            r#"{{"size": [{OUT_W}, {OUT_H}], "pane": {}, "rows": [{}], "levels": [{}]}}"#,
            pane.expect("no row selected"),
            rows.join(", "),
            levels.join(", ")
        ),
    )
    .unwrap();
}
