//! Matched renders of the key light (docs/materials/glass-optics.md#key-light):
//! one resting window over a flat backdrop, rendered at one frozen instant
//! under two glass configs from one fixture, the way glass_edge.rs renders.
//! A glass-parameter reload keeps the material state and its seed.

use std::time::Duration;

use niri_config::Config;
use niri_ipc::{SignalLevel, SignalMotion};
use smithay::utils::{Logical, Rectangle};

use super::frozen_clock::{diff, open, render_at, set_time};
use super::glass_edge::{fixture, BACKDROP, CLEAR, OUT_W};
use crate::niri::SetWindowSignalArgs;

const W: u16 = 640;
const H: u16 = 360;
const REST: Duration = Duration::from_secs(2);
const BEVEL: f64 = 12.;
const OFFSET: f64 = 6.;

fn config(key_light: &str) -> Config {
    config_with(key_light, "")
}

/// `config` with `response` added to the default response.
fn config_with(key_light: &str, response: &str) -> Config {
    Config::parse_mem(&format!(
        r##"
        hotkey-overlay {{ skip-at-startup; }}
        layout {{
            gaps 40
            center-focused-column "always"
            background-color "{BACKDROP}"
            focus-ring {{ off; }}
            border {{ off; }}
            shadow {{ off; }}
        }}
        material "key" {{
            glass {{
                ior 1.5
                thickness 20
                attenuation-color "#dfe8ff"
                attenuation-distance 60
                bevel {BEVEL}
                bevel-profile 2
                offset-x {OFFSET}
                offset-y {OFFSET}
                edge-highlight 0.5
                backdrop-blur false
                {key_light}
            }}
            response "default" {{
                accent "none"
                attention "none"
                focus "none"
                {response}
            }}
        }}
        window-rule {{
            material "key"
            background-effect {{ blur false; noise 0; saturation 1; }}
        }}
        "##
    ))
    .unwrap()
}

/// One resting window under `first`, then the same instant under each of `rest`.
fn renders(first: &str, rest: &[&str]) -> (Vec<Vec<u8>>, Rectangle<f64, Logical>) {
    let mut f = fixture(config(first));
    let id = f.add_client();
    open(&mut f, id, (W, H), CLEAR);
    f.niri_state().update_keyboard_focus();
    f.niri().refresh_window_rules();
    f.double_roundtrip(id);
    set_time(&mut f, Duration::ZERO);
    f.niri_complete_animations();
    let mut out = vec![render_at(&mut f, REST)];
    for key_light in rest {
        f.niri_state().reload_config(Ok(config(key_light)));
        f.niri_state().refresh_and_flush_clients();
        out.push(render_at(&mut f, REST));
    }
    let slab = {
        let niri = f.niri();
        let (_, _, workspace) = niri.layout.workspaces().next().unwrap();
        let (tile, pos, _) = workspace.tiles_with_render_positions().next().unwrap();
        let window = Rectangle::new(pos + tile.window_loc(), tile.animated_window_size());
        let glass = niri_config::ResolvedGlass {
            bevel: BEVEL,
            offset_x: OFFSET,
            offset_y: OFFSET,
            ..Default::default()
        };
        crate::render_helpers::material::material_frame(window, window, &glass, 1.).slab
    };
    (out, slab)
}

/// Summed channels over the middle half of one bevel band of `slab`: the
/// left band for `side` -1, the right band for +1.
fn band_sum(pixels: &[u8], slab: Rectangle<f64, Logical>, side: i32) -> [u64; 3] {
    let x0 = if side < 0 {
        slab.loc.x as usize + 1
    } else {
        (slab.loc.x + slab.size.w - BEVEL) as usize + 1
    };
    let y0 = (slab.loc.y + slab.size.h / 4.) as usize;
    let y1 = (slab.loc.y + 3. * slab.size.h / 4.) as usize;
    let mut sum = [0u64; 3];
    for y in y0..y1 {
        for x in x0..x0 + BEVEL as usize - 2 {
            let i = (y * usize::from(OUT_W) + x) * 4;
            for c in 0..3 {
                sum[c] += u64::from(pixels[i + c]);
            }
        }
    }
    sum
}

#[test]
fn a_written_neutral_key_light_renders_as_an_omitted_one() {
    let (r, _) = renders(
        "",
        &[r##"key-light-color "#ffffff"
              key-light-intensity 1
              key-light-azimuth 315"##],
    );
    let (px, max) = diff(&r[0], &r[1]);
    assert_eq!(px, 0, "{px} px differ, max {max}");
}

#[test]
fn the_key_light_colour_tints_the_glint_and_the_highlight() {
    let (r, slab) = renders("", &[r##"key-light-color "#ff0000""##]);
    let (white, red) = (band_sum(&r[0], slab, -1), band_sum(&r[1], slab, -1));
    assert_eq!(red[0], white[0], "red light keeps the red channel");
    assert!(
        red[1] < white[1] && red[2] < white[2],
        "red light dims green and blue on the lit bevel: {red:?} against {white:?}"
    );
}

#[test]
fn the_key_light_intensity_scales_the_lit_side_down_to_nothing() {
    let (r, slab) = renders(
        "",
        &[
            "key-light-intensity 0.5",
            "key-light-intensity 2",
            "key-light-intensity 0",
            r##"key-light-color "#000000""##,
            "key-light-intensity 0\nkey-light-azimuth 135",
        ],
    );
    let [full, half, double, off, black, off_turned] = &r[..] else {
        panic!("six renders")
    };
    let lum = |p: &[u8]| band_sum(p, slab, -1).iter().sum::<u64>();
    assert!(
        lum(off) < lum(half) && lum(half) < lum(full) && lum(full) < lum(double),
        "{} {} {} {}",
        lum(off),
        lum(half),
        lum(full),
        lum(double)
    );
    // Off leaves no trace of the light: no colour and no direction.
    for (other, what) in [
        (black, "a black light"),
        (off_turned, "a turned dark light"),
    ] {
        let (px, max) = diff(off, other);
        assert_eq!(px, 0, "{what}: {px} px differ, max {max}");
    }
}

#[test]
fn the_key_light_azimuth_moves_the_lit_side() {
    // 315 lights the left and top bevels, 135 the right and bottom ones.
    let (r, slab) = renders("", &["key-light-azimuth 135"]);
    let lum = |p: &[u8], side| band_sum(p, slab, side).iter().sum::<u64>();
    assert!(
        lum(&r[0], -1) > lum(&r[1], -1),
        "the left bevel dims once the light moves to the bottom right"
    );
    assert!(
        lum(&r[1], 1) > lum(&r[0], 1),
        "the right bevel brightens once the light moves to the bottom right"
    );
}

#[test]
fn the_key_light_takes_the_accent_only_as_far_as_asked() {
    let mut f = fixture(config(""));
    let id = f.add_client();
    open(&mut f, id, (W, H), CLEAR);
    f.niri_state().update_keyboard_focus();
    f.niri().refresh_window_rules();
    f.double_roundtrip(id);
    set_time(&mut f, Duration::ZERO);
    f.niri_complete_animations();
    let plain = render_at(&mut f, REST);

    // A quiet, still signal that carries only a blue accent.
    let window = f.niri().layout.windows().next().unwrap().1.id().get();
    f.niri()
        .set_window_signal(SetWindowSignalArgs {
            id: window,
            source: String::from("familiar"),
            accent: Some(String::from("#0080ff")),
            level: SignalLevel::Quiet,
            motion: SignalMotion::Static,
            tag: None,
            ttl_ms: None,
            after_level: None,
            after_motion: None,
            until_focus: false,
        })
        .unwrap();
    // The accent crossfades in from the first frame that sees it.
    f.niri_complete_animations();
    let _ = render_at(&mut f, REST);
    let mut under = |response: &str| {
        f.niri_state().reload_config(Ok(config_with("", response)));
        f.niri_state().refresh_and_flush_clients();
        render_at(&mut f, REST * 3)
    };
    let (off, taken) = (under(""), under("key-light-accent 1"));
    let slab = {
        let niri = f.niri();
        let (_, _, workspace) = niri.layout.workspaces().next().unwrap();
        let (tile, pos, _) = workspace.tiles_with_render_positions().next().unwrap();
        let window = Rectangle::new(pos + tile.window_loc(), tile.animated_window_size());
        let glass = niri_config::ResolvedGlass {
            bevel: BEVEL,
            offset_x: OFFSET,
            offset_y: OFFSET,
            ..Default::default()
        };
        crate::render_helpers::material::material_frame(window, window, &glass, 1.).slab
    };

    let (px, max) = diff(&plain, &off);
    assert_eq!(
        px, 0,
        "an accent the key light does not take: {px} px, max {max}"
    );
    let (white, blue) = (band_sum(&off, slab, -1), band_sum(&taken, slab, -1));
    assert_eq!(blue[2], white[2], "the accent's own channel stays at full");
    assert!(
        blue[0] < white[0] && blue[1] < white[1],
        "a blue accent dims red and green on the lit bevel: {blue:?} against {white:?}"
    );
}
