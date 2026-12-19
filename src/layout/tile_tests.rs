use std::collections::HashMap;

use glam::DVec2;

use super::*;
use crate::animation::Clock;
use crate::layout::tests::{TestWindow, TestWindowParams};
use crate::render_helpers::material::optics::{self, OpticFrame};
use crate::render_helpers::material::test_chains;
use crate::render_helpers::material::view::SwingFrom;
use crate::render_helpers::shaders::material_programs::MaterialShape;
use crate::window::ResolvedWindowRules;

fn options_for(glass: niri_config::ResolvedGlass, blur: niri_config::Blur) -> Options {
    let material = niri_config::ResolvedMaterial {
        name: String::from("frost"),
        glass,
        responses: vec![(
            String::from("default"),
            niri_config::ResolvedResponse::default(),
        )],
    };
    Options {
        materials: Rc::new(HashMap::from([(String::from("frost"), material)])),
        blur,
        ..Default::default()
    }
}

fn options_with(name: &str, backdrop_blur: bool, blur_off: bool) -> Options {
    assert_eq!(name, "frost", "the fixture defines one material");
    options_for(
        niri_config::ResolvedGlass {
            backdrop_blur,
            ..Default::default()
        },
        niri_config::Blur {
            off: blur_off,
            ..Default::default()
        },
    )
}

/// The post-stage uniforms a tile would upload for the material "frost"
/// under `options`: what the renderer sees, after the inherit rule.
fn post_uniforms(options: &Options) -> Vec<smithay::backend::renderer::gles::Uniform<'static>> {
    let reference = MaterialRef {
        name: String::from("frost"),
        response: None,
    };
    let resolved = resolve_material(Some(&reference), options).unwrap();
    let frame = OpticFrame {
        logical_now: Duration::ZERO,
        motion: options.signal.motion,
        animations_off: options.animations.off,
        backdrop_blur: resolved.material.glass.backdrop_blur,
        blur: &options.blur,
        seed: 0.,
    };
    let glass = &resolved.material.glass;
    optics::values(glass, &frame, &MaterialShape::from_chains(&glass.chains))
}

/// Slot 0 of a four-slot optic uniform (the noise layers).
fn uniform_slot0(
    uniforms: &[smithay::backend::renderer::gles::Uniform<'static>],
    name: &str,
) -> f32 {
    match uniforms.iter().find(|u| u.name == name).unwrap().value {
        smithay::backend::renderer::gles::UniformValue::_4f(x, _, _, _) => x,
        ref other => panic!("{name}: {other:?}"),
    }
}

fn uniform_f32(uniforms: &[smithay::backend::renderer::gles::Uniform<'static>], name: &str) -> f32 {
    match uniforms.iter().find(|u| u.name == name).unwrap().value {
        smithay::backend::renderer::gles::UniformValue::_1f(v) => v,
        ref other => panic!("{name}: {other:?}"),
    }
}

#[test]
fn backdrop_blur_survives_resolution_when_global_blur_is_on() {
    let options = options_with("frost", true, false);
    let reference = MaterialRef {
        name: String::from("frost"),
        response: None,
    };
    let resolved = resolve_material(Some(&reference), &options).unwrap();
    assert!(resolved.material.glass.backdrop_blur);
}

#[test]
fn backdrop_blur_is_off_when_the_global_switch_is_off() {
    // `blur { off }` means off. BlurOptions carries only passes and offset,
    // so nothing downstream would honor `off` if it were not applied here.
    let options = options_with("frost", true, true);
    let reference = MaterialRef {
        name: String::from("frost"),
        response: None,
    };
    let resolved = resolve_material(Some(&reference), &options).unwrap();
    assert!(!resolved.material.glass.backdrop_blur);
}

#[test]
fn backdrop_blur_stays_off_when_the_material_opts_out() {
    let options = options_with("frost", false, false);
    let reference = MaterialRef {
        name: String::from("frost"),
        response: None,
    };
    let resolved = resolve_material(Some(&reference), &options).unwrap();
    assert!(!resolved.material.glass.backdrop_blur);
}

#[test]
fn material_postprocess_follows_effective_backdrop_blur() {
    for (material_blur, global_off, expected) in [
        (true, false, (0.07, 0.8)),
        (false, false, (0.0, 1.0)),
        (true, true, (0.0, 1.0)),
    ] {
        let mut options = options_with("frost", material_blur, global_off);
        options.blur.noise = 0.07;
        options.blur.saturation = 0.8;

        let uniforms = post_uniforms(&options);
        assert_eq!(
            (
                uniform_slot0(&uniforms, "mat_noise"),
                uniform_f32(&uniforms, "mat_saturation")
            ),
            expected
        );
    }
}

/// A uniform's value when the material's shape declares it.
fn uploaded(
    uniforms: &[smithay::backend::renderer::gles::Uniform<'static>],
    name: &str,
) -> Option<f32> {
    use smithay::backend::renderer::gles::UniformValue;
    uniforms
        .iter()
        .find(|u| u.name == name)
        .map(|u| match u.value {
            UniformValue::_1f(v) | UniformValue::_4f(v, _, _, _) => v,
            ref other => panic!("{name}: {other:?}"),
        })
}

#[test]
fn written_noise_and_saturation_resolve_independently_of_blur() {
    // Non-neutral globals so "inherited" and "neutral" are distinguishable
    // from "written", and so an explicit neutral value is visibly a choice.
    let global = niri_config::Blur {
        noise: 0.02,
        saturation: 1.5,
        ..Default::default()
    };
    let global_off = niri_config::Blur {
        off: true,
        ..global
    };
    let both = "transmit { saturation 0.5; noise 0.3; tint; }";
    // (chains, backdrop-blur, blur block, uploaded slot-0 noise and saturation)
    for (chains, backdrop_blur, blur, expected) in [
        // both written: the pair survives every switch
        (both, true, global, (Some(0.3), Some(0.5))),
        (both, false, global, (Some(0.3), Some(0.5))),
        (both, true, global_off, (Some(0.3), Some(0.5))),
        // no block: today's inheritance
        ("", true, global, (Some(0.02), Some(1.5))),
        ("", false, global, (Some(0.), Some(1.))),
        ("", true, global_off, (Some(0.), Some(1.))),
        // a noise stage written in another chain: the absent transmit block
        // supplies saturation, which inherits, and no noise layer
        ("film { noise 0.3; }", true, global, (Some(0.3), Some(1.5))),
        ("film { noise 0.3; }", false, global, (Some(0.3), Some(1.))),
        ("source { noise 0.3; }", true, global, (None, Some(1.5))),
        // a written transmit block inherits nothing: a stage it leaves out
        // is not in the chain, and its uniform is not uploaded
        (
            "transmit { saturation 0.5; tint; }",
            true,
            global,
            (None, Some(0.5)),
        ),
        (
            "transmit { noise 0.3; tint; }",
            true,
            global,
            (Some(0.3), None),
        ),
        ("transmit { tint; }", true, global, (None, None)),
        // explicit neutral beats non-neutral globals
        (
            "transmit { saturation 1; noise 0; tint; }",
            true,
            global,
            (Some(0.), Some(1.)),
        ),
    ] {
        let options = options_for(
            niri_config::ResolvedGlass {
                chains: test_chains(chains),
                backdrop_blur,
                ..Default::default()
            },
            blur,
        );
        let uniforms = post_uniforms(&options);
        assert_eq!(
            (
                uploaded(&uniforms, "mat_noise"),
                uploaded(&uniforms, "mat_saturation")
            ),
            expected,
            "{chains:?} backdrop {backdrop_blur} off {}",
            blur.off
        );
    }
}

#[test]
fn noise_type_reaches_the_render_config_regardless_of_blur() {
    let global_off = niri_config::Blur {
        off: true,
        ..Default::default()
    };
    for (noise_type, backdrop_blur, blur) in [
        (
            niri_config::NoiseType::Fine,
            false,
            niri_config::Blur::default(),
        ),
        (niri_config::NoiseType::Lightness, true, global_off),
        (
            niri_config::NoiseType::White,
            true,
            niri_config::Blur::default(),
        ),
    ] {
        let name = niri_config::NoiseType::NAMES[noise_type as usize];
        let options = options_for(
            niri_config::ResolvedGlass {
                chains: test_chains(&format!(
                    "transmit {{ saturation 1; noise 0.3 type=\"{name}\"; tint; }}"
                )),
                backdrop_blur,
                ..Default::default()
            },
            blur,
        );
        let uniforms = post_uniforms(&options);
        assert_eq!(
            uniform_slot0(&uniforms, "mat_noise_type"),
            noise_type as u8 as f32
        );
        assert_eq!(uniform_slot0(&uniforms, "mat_noise"), 0.3);
    }
}

#[test]
fn a_name_the_config_does_not_define_resolves_to_nothing() {
    // Reachable only between a reload's layout update and its rule
    // recompute. Panicking here took the whole compositor down when a
    // live material was renamed or removed.
    let reference = MaterialRef {
        name: String::from("frost"),
        response: None,
    };
    assert!(resolve_material(Some(&reference), &Options::default()).is_none());
}

#[test]
fn signal_crossfade_carries_presence_and_straight_color() {
    use crate::animation::{Animation, Clock};

    // `Clock` is shared by clone (`src/animation/clock.rs`): advancing the
    // test's handle advances the animation's.
    let mut clock = Clock::with_time(Duration::ZERO);
    let config = niri_config::animations::MaterialSignalAnim::default().0; // 400 ms ease-out-cubic
    let anim = Animation::new(clock.clone(), 0., 1., 0., config);
    clock.set_unadjusted(Duration::from_millis(200));
    let t = anim.clamped_value() as f32;
    assert!(t > 0. && t < 1., "mid-fade: {t}");

    // Arrival: the color is the arriving color throughout, presence rises with t.
    let arriving = SignalCrossfade {
        anim,
        level_from: 0.,
        level_to: 1.,
        accent_from: None,
        accent_to: Some([1., 0.5, 0.]),
        presence_from: 0.,
        presence_to: 1.,
        tint_from: None,
        tint_to: Some(crate::render_helpers::signal::accent_chroma([1., 0.5, 0.])),
    };
    let CrossfadePoint {
        accent, presence, ..
    } = arriving.current();
    assert_eq!(accent, Some([1., 0.5, 0.]));
    assert!((presence - t).abs() < 1e-6);

    // Expiry: the color holds the last live color, presence falls.
    let expiring = SignalCrossfade {
        accent_from: Some([1., 0.5, 0.]),
        accent_to: None,
        presence_from: 1.,
        presence_to: 0.,
        tint_from: arriving.tint_to,
        tint_to: None,
        ..arriving
    };
    let CrossfadePoint {
        accent, presence, ..
    } = expiring.current();
    assert_eq!(accent, Some([1., 0.5, 0.]));
    assert!((presence - (1. - t)).abs() < 1e-6);

    // Live to live: straight interpolation by t, presence stays 1.
    let changing = SignalCrossfade {
        accent_from: Some([1., 0., 0.]),
        accent_to: Some([0., 0., 1.]),
        presence_from: 1.,
        presence_to: 1.,
        tint_from: Some(crate::render_helpers::signal::accent_chroma([1., 0., 0.])),
        tint_to: Some(crate::render_helpers::signal::accent_chroma([0., 0., 1.])),
        ..expiring
    };
    let CrossfadePoint {
        accent, presence, ..
    } = changing.current();
    assert_eq!(accent, Some([1. - t, 0., t]));
    assert_eq!(presence, 1.);

    // Interrupted mid-fade: the next crossfade starts from the current point,
    // not from the settled target.
    let origin = crossfade_origin(Some(&changing), Some((0., None)));
    assert_eq!(origin, changing.current());
    assert_eq!(
        crossfade_origin(None, Some((0.5, Some([1., 0., 0.])))),
        CrossfadePoint::settled(0.5, Some([1., 0., 0.])),
        "settled accent has presence 1"
    );
    assert_eq!(
        crossfade_origin(None, Some((0.5, Some([1., 0., 0.])))).presence,
        1.
    );
    assert_eq!(
        crossfade_origin(None, None),
        CrossfadePoint::settled(0., None)
    );
}

#[test]
fn tint_chroma_crossfades_between_endpoints_through_black() {
    use crate::animation::{Animation, Clock};
    use crate::render_helpers::material::tint::accent_tint;
    use crate::render_helpers::signal::{accent_chroma, color_linear};

    let mut clock = Clock::with_time(Duration::ZERO);
    let config = niri_config::animations::MaterialSignalAnim::default().0;
    let black = [0.; 3];
    let orange = color_linear(niri_config::Color::from_rgba8_unpremul(
        0xff, 0x66, 0x00, 0xff,
    ));
    let k_orange = accent_chroma(orange);
    let fade = |from: [f32; 3], to: [f32; 3]| SignalCrossfade {
        anim: Animation::new(clock.clone(), 0., 1., 0., config),
        level_from: 0.,
        level_to: 0.,
        accent_from: Some(from),
        accent_to: Some(to),
        presence_from: 1.,
        presence_to: 1.,
        tint_from: Some(accent_chroma(from)),
        tint_to: Some(accent_chroma(to)),
    };
    let lerp = |a: [f32; 3], b: [f32; 3], t: f32| [0, 1, 2].map(|i| a[i] + (b[i] - a[i]) * t);
    let up = fade(black, orange);
    let down = fade(orange, black);

    for t in [0., 1e-5, 0.25, 0.5, 0.75, 1.] {
        assert_eq!(
            up.at(t).tint_chroma,
            Some(lerp([1.; 3], k_orange, t)),
            "up {t}"
        );
        assert_eq!(
            down.at(t).tint_chroma,
            Some(lerp(k_orange, [1.; 3], t)),
            "down {t}"
        );
    }

    // Why the chroma is interpolated, not derived: the interpolated
    // accent from black is `t × orange`, whose chroma is already orange's.
    let derived = accent_chroma(up.at(1e-5).accent.unwrap());
    assert!((0..3).all(|i| (derived[i] - k_orange[i]).abs() < 1e-3));

    // The uploaded coefficient has no step at either end.
    let base = niri_config::Color::from_rgba8_unpremul(0x0d, 0x1d, 0x1e, 0xff);
    let upload = |k: Option<[f32; 3]>| accent_tint(base, 31.2, 11., k, 1.);
    for fade in [&up, &down] {
        for (a, b) in [(0., 1e-5), (1. - 1e-5, 1.)] {
            let (x, y) = (
                upload(fade.at(a).tint_chroma),
                upload(fade.at(b).tint_chroma),
            );
            let step = (0..3).map(|i| (x[i] - y[i]).abs()).fold(0., f32::max);
            assert!(step < 1e-2, "step {step} between {a} and {b}");
        }
    }

    // Interrupted mid-fade: the next fade starts from the running chroma.
    clock.set_unadjusted(Duration::from_millis(200));
    let origin = crossfade_origin(Some(&up), Some((0., Some(orange))));
    assert_eq!(origin.tint_chroma, up.current().tint_chroma);
    assert_ne!(origin.tint_chroma, Some(k_orange), "not the settled target");
}

#[test]
fn real_signal_crossfade_uploads_the_endpoint_interpolated_tint() {
    use niri_config::animations::{
        Animation as AnimConfig, Curve, EasingParams, Kind, MaterialSignalAnim,
    };

    use crate::render_helpers::material::tint::accent_tint;
    use crate::render_helpers::signal::{accent_chroma, color_linear};

    let base = niri_config::Color::from_rgba8_unpremul(0x0d, 0x1d, 0x1e, 0xff);
    let glass = niri_config::ResolvedGlass {
        thickness: 31.2,
        attenuation_color: base,
        attenuation_distance: 11.,
        ..flat_glass()
    };
    let response = niri_config::ResolvedResponse {
        accent_tint: 1.,
        ..Default::default()
    };
    let mut clock = Clock::with_time(Duration::ZERO);
    let mut tile = beam_tile(glass, response, clock.clone());
    // Linear, so a time fraction is a crossfade fraction.
    let mut options = (*tile.options).clone();
    options.animations.material_signal = MaterialSignalAnim(AnimConfig {
        off: false,
        kind: Kind::Easing(EasingParams {
            duration_ms: 400,
            curve: Curve::Linear,
        }),
    });
    tile.options = Rc::new(options);
    let view = Rectangle::from_size(Size::from((1280., 720.)));

    let black = niri_config::Color::from_rgba8_unpremul(0, 0, 0, 0xff);
    let orange = niri_config::Color::from_rgba8_unpremul(0xff, 0x66, 0x00, 0xff);
    let (k_black, k_orange) = ([1.; 3], accent_chroma(color_linear(orange)));
    let lerp = |a: [f32; 3], b: [f32; 3], t: f32| [0, 1, 2].map(|i| a[i] + (b[i] - a[i]) * t);
    let expect = |k: [f32; 3]| accent_tint(base, 31.2, 11., Some(k), 1.);
    let set = |tile: &Tile<TestWindow>, accent: niri_config::Color| {
        tile.window()
            .set_signal(Some(crate::window::signal::Folded {
                level: niri_ipc::SignalLevel::Active,
                motion: niri_ipc::SignalMotion::Static,
                accent: Some(accent),
                tag: None,
                sources: vec![String::from("t")],
                impulses: vec![],
            }));
    };
    // The attenuation color a render at `at` uploads.
    let mut upload = |tile: &mut Tile<TestWindow>, at: Duration| {
        clock.set_unadjusted(at);
        tile.update_render_elements(true, true, Some(view), view);
        render_dynamics(tile, 1280., 720.)
            .glass_signal
            .attenuation_color
    };
    let close = |a: [f32; 4], b: [f32; 4], what: &str| {
        assert!(
            (0..4).all(|i| (a[i] - b[i]).abs() < 1e-5),
            "{what}: {a:?} vs {b:?}"
        );
    };
    let ms = Duration::from_millis;

    // Settle on black: a black accent tints toward gray.
    set(&tile, black);
    upload(&mut tile, ms(0));
    close(
        upload(&mut tile, ms(1000)),
        expect(k_black),
        "settled black",
    );

    // black → orange from 2000 ms, at the fractions below.
    set(&tile, orange);
    for (at, f) in [
        (ms(2000), 0.),
        (ms(2000) + Duration::from_micros(4), 1e-5),
        (ms(2100), 0.25),
        (ms(2200), 0.5),
        (ms(2300), 0.75),
        (ms(2400), 1.),
    ] {
        close(
            upload(&mut tile, at),
            expect(lerp(k_black, k_orange, f)),
            &format!("black→orange {f}"),
        );
    }
    // The expectations above go through `accent_tint` too; this one does
    // not, so a tint that never reaches the upload fails here.
    assert_ne!(
        upload(&mut tile, ms(2500)),
        base.to_array_unpremul(),
        "settled orange uploads a tinted color"
    );

    // orange → black from 3000 ms.
    set(&tile, black);
    for (at, f) in [
        (ms(3000), 0.),
        (ms(3100), 0.25),
        (ms(3200), 0.5),
        (ms(3300), 0.75),
        (ms(3400), 1.),
    ] {
        close(
            upload(&mut tile, at),
            expect(lerp(k_orange, k_black, f)),
            &format!("orange→black {f}"),
        );
    }

    // Interrupted: black → orange from 4000 ms, back to black at 4200 (f = ½).
    set(&tile, orange);
    upload(&mut tile, ms(4000));
    set(&tile, black);
    let mid = lerp(k_black, k_orange, 0.5);
    close(
        upload(&mut tile, ms(4200)),
        expect(mid),
        "the restart begins where the fade was",
    );
    close(
        upload(&mut tile, ms(4300)),
        expect(lerp(mid, k_black, 0.25)),
        "and fades from there",
    );
    close(
        upload(&mut tile, ms(4600)),
        expect(k_black),
        "to the new target",
    );
}

/// A tile carrying the material "frost" with the given glass, whose only
/// response selects `focus`. Everything else is stock: `motion "full"`,
/// animations on.
fn material_tile(
    glass: niri_config::ResolvedGlass,
    focus: niri_config::FocusResponse,
    clock: Clock,
) -> Tile<TestWindow> {
    beam_tile(
        glass,
        niri_config::ResolvedResponse {
            focus,
            ..Default::default()
        },
        clock,
    )
}

fn focus_tile(focus: niri_config::FocusResponse, clock: Clock) -> Tile<TestWindow> {
    material_tile(niri_config::ResolvedGlass::default(), focus, clock)
}

#[test]
fn material_out_of_view_waits_for_the_whole_slab_band() {
    let clock = Clock::with_time(Duration::ZERO);
    let tile = focus_tile(niri_config::FocusResponse::None, clock);
    let view = Rectangle::from_size(Size::from((1280., 720.)));
    let glass = &tile.material.as_ref().unwrap().material().glass;
    let reach = crate::render_helpers::material::slab_reach(glass, tile.scale);
    let w = tile.tile_size().w;

    // Left of the view: the band reaches `reach` past the tile's right
    // edge, so the body is out of view only once that edge is too.
    // Two physical pixels of margin (scale 1) cover the slab's rounding.
    let left = |gap: f64| Point::from((-(w + reach + gap), 0.));
    assert!(!tile.material_out_of_view(left(-1.), view));
    assert!(!tile.material_out_of_view(left(1.5), view));
    assert!(tile.material_out_of_view(left(2.5), view));
    assert!(!tile.material_out_of_view(Point::default(), view));
    // Whatever is out of view has no band in view, so no deadline and
    // no signal visibility hold frames for an undrawn body.
    assert!(!crate::render_helpers::signal::slab_in_view(
        left(2.5),
        tile.tile_size(),
        reach,
        view
    ));
}

#[test]
fn focus_none_never_crossfades_the_filament() {
    // `focus "none"` has to cost a focus change nothing: no crossfade is
    // started, so the tile never reports itself as transitioning and the
    // output never wakes for it.
    let clock = Clock::with_time(Duration::ZERO);
    let mut tile = focus_tile(niri_config::FocusResponse::None, clock);
    let view = Rectangle::from_size(Size::from((1280., 720.)));

    for is_active in [true, false, true] {
        tile.update_render_elements(is_active, true, Some(view), view);
        assert!(tile.focus_crossfade.is_none(), "active {is_active}");
        assert!(!tile.are_transitions_ongoing(), "active {is_active}");
    }
}

#[test]
fn static_optics_report_no_deadline_without_a_signal_cache() {
    // An unfocused tile whose response lights nothing and that carries no
    // signal has no signal frame cache. Optic deadlines are still
    // evaluated; with only static optics registered they are None, and
    // the call must not short-circuit on the missing cache.
    let clock = Clock::with_time(Duration::ZERO);
    let mut tile = focus_tile(niri_config::FocusResponse::None, clock);
    let view = Rectangle::from_size(Size::from((1280., 720.)));
    tile.update_render_elements(false, true, Some(view), view);
    assert!(tile.signal_frame_cache.borrow().is_none());
    assert_eq!(
        tile.tick_deadline(Point::default(), view, Duration::ZERO),
        None
    );
}

#[test]
fn an_unfocused_signal_free_aurora_tile_reports_its_next_bucket() {
    // The optics' scheduling gate: no focus filament, no
    // signal, so no signal frame cache, and still a deadline from the
    // optic while the slab band is in view.
    let mut clock = Clock::with_time(Duration::ZERO);
    let lit = niri_config::ResolvedGlass {
        aurora: niri_config::ResolvedAurora {
            amount: 0.5,
            drift_hz: 4.,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut tile = material_tile(lit.clone(), niri_config::FocusResponse::None, clock.clone());
    let view = Rectangle::from_size(Size::from((1280., 720.)));
    tile.update_render_elements(false, true, Some(view), view);
    assert!(!tile.active);
    assert!(tile.signal_frame_cache.borrow().is_none());
    assert!(
        tile.activity_gated(),
        "Aurora alone needs both activity edges"
    );
    assert_eq!(
        tile.tick_deadline(Point::default(), view, Duration::ZERO),
        Some(Duration::from_millis(250))
    );
    let far = Point::from((10_000., 10_000.));
    assert_eq!(tile.tick_deadline(far, view, Duration::ZERO), None);

    clock.set_unadjusted(Duration::from_millis(100));
    let held = render_dynamics(&tile, 1280., 720.).optics;
    clock.set_optic_active(false, Duration::from_millis(100));
    clock.set_unadjusted(Duration::from_secs(1));
    assert_eq!(render_dynamics(&tile, 1280., 720.).optics, held);
    assert_eq!(
        tile.tick_deadline(Point::default(), view, Duration::from_secs(1)),
        None
    );
    assert_eq!(tile.tick_deadline(far, view, Duration::from_secs(1)), None);
    clock.set_optic_active(true, Duration::from_secs(1));
    assert_eq!(render_dynamics(&tile, 1280., 720.).optics, held);
    assert_eq!(
        tile.tick_deadline(Point::default(), view, Duration::from_secs(1)),
        Some(Duration::from_millis(1_150))
    );

    let mut off = material_tile(lit, niri_config::FocusResponse::None, clock.clone());
    let mut options = (*off.options).clone();
    options.signal.motion = niri_config::signal::SignalMotionPolicy::Off;
    off.options = Rc::new(options);
    assert!(!off.activity_gated(), "motion off needs no edge redraw");
    let mut options = (*off.options).clone();
    options.signal.motion = niri_config::signal::SignalMotionPolicy::Reduced;
    off.options = Rc::new(options);
    assert!(off.activity_gated(), "reduced motion still changes Aurora");
    let mut options = (*off.options).clone();
    options.animations.off = true;
    off.options = Rc::new(options);
    assert!(!off.activity_gated(), "animations off pins Aurora");

    let pinned = niri_config::ResolvedGlass {
        aurora: niri_config::ResolvedAurora {
            amount: 0.5,
            drift_hz: 0.,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut tile = material_tile(pinned, niri_config::FocusResponse::None, clock);
    tile.update_render_elements(false, true, Some(view), view);
    assert!(
        !tile.activity_gated(),
        "a pinned optic needs no edge redraw"
    );
    assert_eq!(
        tile.tick_deadline(Point::default(), view, Duration::ZERO),
        None
    );
}

/// A tile carrying the material "frost" with the given glass and
/// response. Everything else is stock: `motion "full"`, animations on.
fn beam_tile(
    glass: niri_config::ResolvedGlass,
    response: niri_config::ResolvedResponse,
    clock: Clock,
) -> Tile<TestWindow> {
    let material = niri_config::ResolvedMaterial {
        name: String::from("frost"),
        glass,
        responses: vec![(String::from("default"), response)],
    };
    let options = Options {
        materials: Rc::new(HashMap::from([(String::from("frost"), material)])),
        ..Default::default()
    };
    let mut params = TestWindowParams::new(1);
    params.rules = Some(ResolvedWindowRules {
        material: Some(MaterialRef {
            name: String::from("frost"),
            response: None,
        }),
        ..Default::default()
    });
    Tile::new(
        TestWindow::new(params),
        Size::from((1280., 720.)),
        1.,
        clock,
        Rc::new(options),
    )
}

/// A flat slab: no bevel, no offset, so the face is the window itself.
fn flat_glass() -> niri_config::ResolvedGlass {
    niri_config::ResolvedGlass {
        bevel: 0.,
        offset_x: 0.,
        offset_y: 0.,
        ..Default::default()
    }
}

fn beam_of(tile: &Tile<TestWindow>) -> Option<(Duration, f64, bool)> {
    tile.focus_beam
        .as_ref()
        .map(|b| (b.started, b.speed, b.done.get()))
}

/// The frame a render of a `w × h` window at (0, 0) builds, exactly as
/// `render_inner` does with the window texture covering the window.
fn frame_for(tile: &Tile<TestWindow>, w: f64, h: f64) -> MaterialFrame {
    let geo = Rectangle::from_size(Size::from((w, h)));
    let glass = &tile.material.as_ref().unwrap().material().glass;
    material_frame(geo, geo, glass, 1.)
}

/// What a render of a `w × h` window computes this frame: the dynamics
/// `render_inner` hands the element, with zero radii and zero residuals.
fn render_dynamics(tile: &Tile<TestWindow>, w: f64, h: f64) -> MaterialDynamics {
    let material = tile.material.as_ref().unwrap();
    let frame = frame_for(tile, w, h);
    tile.material_dynamics(
        material,
        &frame,
        CornerRadius::default(),
        Point::default(),
        (0., 0.),
        Size::from((w, h)),
    )
}

/// The face of that render and its beam perimeter and tail, from the same
/// frame values `material_dynamics` reads.
fn geometry_of(tile: &Tile<TestWindow>, w: f64, h: f64) -> (ring::Face, f64, f64) {
    let frame = frame_for(tile, w, h);
    let slab = [
        f64::from(frame.slab_rect[2] * frame.area_size[0]),
        f64::from(frame.slab_rect[3] * frame.area_size[1]),
    ];
    let face = ring::face(slab, f64::from(frame.chamfer), [0.; 4], [0., 0.]);
    let gap = tile
        .material
        .as_ref()
        .unwrap()
        .material()
        .response(None)
        .ring_gap;
    let p = ring::beam_perimeter(&face, gap);
    (face, p, ring::tail_length(p))
}

/// The beam part of the focus uniform: head, env, decay.
fn beam_uniforms(dynamics: &MaterialDynamics) -> [f32; 3] {
    let f = dynamics.signal_uniforms.focus;
    [f[1], f[2], f[3]]
}

fn secs(t: f64) -> Duration {
    Duration::from_secs_f64(t)
}

#[test]
fn settled_focus_reports_no_deadline_and_no_transition() {
    // Already focused, crossfade done, beam done: the three settled
    // gates.
    let clock = Clock::with_time(Duration::ZERO);
    let mut tile = focus_tile(niri_config::FocusResponse::RingLight, clock);
    tile.active = true;
    let view = Rectangle::from_size(Size::from((1280., 720.)));
    tile.update_render_elements(true, true, Some(view), view);
    assert!(tile.focus_crossfade.is_none());
    assert_eq!(beam_of(&tile), None, "no change of focus, no beam");
    assert!(tile.signal_frame_cache.borrow().is_some());
    assert_eq!(
        tile.tick_deadline(Point::default(), view, Duration::ZERO),
        None
    );
    assert!(!tile.are_transitions_ongoing());
}

#[test]
fn every_focus_gain_starts_a_beam_and_loss_ends_it() {
    let mut clock = Clock::with_time(Duration::ZERO);
    let mut tile = focus_tile(niri_config::FocusResponse::RingLight, clock.clone());
    let view = Rectangle::from_size(Size::from((1280., 720.)));

    tile.update_render_elements(false, true, Some(view), view);
    assert_eq!(beam_of(&tile), None);

    clock.set_unadjusted(Duration::from_millis(100));
    tile.update_render_elements(true, true, Some(view), view);
    assert_eq!(
        beam_of(&tile),
        Some((Duration::from_millis(100), 300., false))
    );
    assert!(tile.are_animations_ongoing());

    // A second gain a second later (another tile took focus, then this
    // one got it back) starts a fresh beam at the new instant.
    clock.set_unadjusted(Duration::from_millis(1100));
    tile.update_render_elements(false, true, Some(view), view);
    tile.update_render_elements(true, true, Some(view), view);
    assert_eq!(
        beam_of(&tile),
        Some((Duration::from_millis(1100), 300., false))
    );

    // Loss ends it.
    clock.set_unadjusted(Duration::from_millis(1500));
    tile.update_render_elements(false, true, Some(view), view);
    assert_eq!(beam_of(&tile), None);
}

#[test]
fn the_beam_ends_only_when_a_rendered_frame_sees_the_tail_clear() {
    let mut clock = Clock::with_time(Duration::ZERO);
    let mut tile = focus_tile(niri_config::FocusResponse::RingLight, clock.clone());
    let view = Rectangle::from_size(Size::from((1280., 720.)));
    tile.update_render_elements(true, true, Some(view), view);
    let (_, p, l) = geometry_of(&tile, 400., 300.);
    // slab 422 × 322 (default bevel 12, offset 6/6 -> inflate 11), chamfer 12, gap 8: a 382 × 282
    // line
    assert_eq!((p, l), (1328., 332.));
    let run = (p + l) / 300.;

    let first = render_dynamics(&tile, 400., 300.);
    assert!(tile.focus_beam.as_ref().unwrap().rendered.get());
    assert_eq!(beam_uniforms(&first), [0., 0., 1.], "launch: head at 0");

    clock.set_unadjusted(secs(run - 0.1));
    tile.update_render_elements(true, true, Some(view), view);
    let near_end = render_dynamics(&tile, 400., 300.);
    assert_eq!(beam_of(&tile).map(|b| b.2), Some(false));
    assert!(tile.are_animations_ongoing());
    assert!((beam_uniforms(&near_end)[0] - 300. * (run - 0.1) as f32).abs() < 1e-2);

    // Past the run, `advance_animations` alone changes nothing: no
    // frame has seen the new time against the geometry.
    clock.set_unadjusted(secs(run + 0.1));
    tile.advance_animations();
    assert_eq!(beam_of(&tile).map(|b| b.2), Some(false));
    tile.update_render_elements(true, true, Some(view), view);
    let ended = render_dynamics(&tile, 400., 300.);
    assert_eq!(beam_of(&tile).map(|b| b.2), Some(true));
    assert_eq!(beam_uniforms(&ended), [0., 0., 0.], "rest uniforms");
    assert!(!tile.are_animations_ongoing());
    tile.advance_animations();
    assert_eq!(beam_of(&tile), None);

    // Settled: the same fingerprint later, and no deadline.
    clock.set_unadjusted(secs(run + 5.));
    tile.advance_animations();
    tile.update_render_elements(true, true, Some(view), view);
    let later = render_dynamics(&tile, 400., 300.);
    assert_eq!(later.signal_fingerprint, ended.signal_fingerprint);
    assert_eq!(beam_uniforms(&later), [0., 0., 0.]);
    assert_eq!(
        tile.tick_deadline(Point::default(), view, secs(run + 5.)),
        None
    );
}

#[test]
fn growth_past_an_old_limit_keeps_the_beam() {
    let mut clock = Clock::with_time(Duration::ZERO);
    let mut tile = focus_tile(niri_config::FocusResponse::RingLight, clock.clone());
    let view = Rectangle::from_size(Size::from((1280., 720.)));
    tile.update_render_elements(true, true, Some(view), view);
    let (_, p1, l1) = geometry_of(&tile, 400., 300.);
    let (_, p2, l2) = geometry_of(&tile, 800., 600.);
    assert!(p2 + l2 > p1 + l1 + 200.);
    render_dynamics(&tile, 400., 300.);

    // One px past the old limit, the window has grown before any frame
    // evaluates: the beam stays, its head where elapsed time puts it.
    let t = (p1 + l1 + 1.) / 300.;
    clock.set_unadjusted(secs(t));
    tile.advance_animations();
    assert!(beam_of(&tile).is_some());
    tile.update_render_elements(true, true, Some(view), view);
    let grown = render_dynamics(&tile, 800., 600.);
    assert_eq!(beam_of(&tile).map(|b| b.2), Some(false));
    assert!((beam_uniforms(&grown)[0] - (300. * t) as f32).abs() < 1e-2);
    assert!(tile.are_animations_ongoing());

    // The shrink: past the old limit, under the new one, back to the
    // small geometry — the fresh evaluation ends the run.
    let t = (p1 + l1 + 100.) / 300.;
    assert!(300. * t < p2 + l2);
    clock.set_unadjusted(secs(t));
    tile.advance_animations();
    tile.update_render_elements(true, true, Some(view), view);
    let still = render_dynamics(&tile, 800., 600.);
    assert_eq!(beam_of(&tile).map(|b| b.2), Some(false));
    assert!((beam_uniforms(&still)[0] - (300. * t) as f32).abs() < 1e-2);
    let shrunk = render_dynamics(&tile, 400., 300.);
    assert_eq!(beam_of(&tile).map(|b| b.2), Some(true));
    assert_eq!(beam_uniforms(&shrunk), [0., 0., 0.]);
    tile.advance_animations();
    assert_eq!(beam_of(&tile), None);
}

#[test]
fn a_resize_during_the_tail_phase_behaves_the_same() {
    let mut clock = Clock::with_time(Duration::ZERO);
    let mut tile = focus_tile(niri_config::FocusResponse::RingLight, clock.clone());
    let view = Rectangle::from_size(Size::from((1280., 720.)));
    tile.update_render_elements(true, true, Some(view), view);
    let (_, p1, l1) = geometry_of(&tile, 400., 300.);
    let (_, p2, l2) = geometry_of(&tile, 800., 600.);
    render_dynamics(&tile, 400., 300.);

    // Mid-drain on the small face: the head is past P₁, env is 0.
    let t = (p1 + 50.) / 300.;
    clock.set_unadjusted(secs(t));
    tile.update_render_elements(true, true, Some(view), view);
    let draining = render_dynamics(&tile, 400., 300.);
    assert_eq!(
        beam_uniforms(&draining)[1],
        0.,
        "env is 0 through the drain"
    );
    assert!((beam_uniforms(&draining)[0] - (300. * t) as f32).abs() < 1e-2);

    // The window grows: the beam persists, the head keeps counting
    // from the same start, and the run now ends on the new geometry.
    // The head is never repositioned, so on the
    // longer line `elapsed < P₂ / speed` again: the head re-enters the
    // new lap, `env` returns to 1 and the head visibly reappears.
    let t = (p1 + l1 + 1.) / 300.;
    clock.set_unadjusted(secs(t));
    tile.advance_animations();
    assert!(beam_of(&tile).is_some());
    tile.update_render_elements(true, true, Some(view), view);
    let grown = render_dynamics(&tile, 800., 600.);
    assert_eq!(beam_of(&tile).map(|b| b.2), Some(false));
    assert!((beam_uniforms(&grown)[0] - (300. * t) as f32).abs() < 1e-2);
    assert_eq!(beam_uniforms(&grown)[2], 1., "plateau decay");
    assert!(tile.are_animations_ongoing());

    let t = (p2 + l2) / 300. + 0.1;
    clock.set_unadjusted(secs(t));
    tile.advance_animations();
    tile.update_render_elements(true, true, Some(view), view);
    let ended = render_dynamics(&tile, 800., 600.);
    assert_eq!(beam_of(&tile).map(|b| b.2), Some(true));
    assert_eq!(beam_uniforms(&ended), [0., 0., 0.]);
    tile.advance_animations();
    assert_eq!(beam_of(&tile), None);
}

#[test]
fn a_beam_nobody_renders_ends_at_the_backstop() {
    let mut clock = Clock::with_time(Duration::ZERO);
    let mut tile = focus_tile(niri_config::FocusResponse::RingLight, clock.clone());
    let view = Rectangle::from_size(Size::from((1280., 720.)));
    tile.update_render_elements(true, true, Some(view), view);
    assert!(beam_of(&tile).is_some());

    clock.set_unadjusted(ring::BEAM_MAX_RUN - Duration::from_secs(1));
    tile.advance_animations();
    tile.update_render_elements(true, true, Some(view), view);
    assert!(beam_of(&tile).is_some());
    assert!(!tile.focus_beam.as_ref().unwrap().rendered.get());
    assert!(tile.are_animations_ongoing());

    clock.set_unadjusted(ring::BEAM_MAX_RUN + Duration::from_secs(1));
    assert!(!tile.are_animations_ongoing());
    tile.advance_animations();
    assert_eq!(beam_of(&tile), None);
}

/// The slow fixture of the timeout cases: a flat 1800 × 1200
/// slab, gap 0, zero radii and zero jelly (`P = 6000`, `L = 1200`) at
/// 50 px/s: a 120 s lap and a 144 s run.
fn slow_tile(clock: Clock) -> Tile<TestWindow> {
    let response = niri_config::ResolvedResponse {
        ring_gap: 0.,
        ring_beam_speed: 50.,
        ..Default::default()
    };
    let tile = beam_tile(flat_glass(), response, clock);
    let (face, p, l) = geometry_of(&tile, 1800., 1200.);
    assert_eq!(face.half, [900., 600.]);
    assert_eq!((p, l), (6000., 1200.));
    tile
}

#[test]
fn a_rendered_slow_beam_outlives_the_unrendered_backstop() {
    let mut clock = Clock::with_time(Duration::ZERO);
    let mut tile = slow_tile(clock.clone());
    let view = Rectangle::from_size(Size::from((1280., 720.)));
    tile.update_render_elements(true, true, Some(view), view);
    assert_eq!(beam_of(&tile), Some((Duration::ZERO, 50., false)));

    clock.set_unadjusted(secs(10.));
    tile.update_render_elements(true, true, Some(view), view);
    let early = render_dynamics(&tile, 1800., 1200.);
    assert!(tile.focus_beam.as_ref().unwrap().rendered.get());
    assert_eq!(beam_uniforms(&early), [500., 1., 1.]);

    for t in [60., 119.] {
        clock.set_unadjusted(secs(t));
        tile.advance_animations();
        tile.update_render_elements(true, true, Some(view), view);
        let mid = render_dynamics(&tile, 1800., 1200.);
        assert_eq!(beam_uniforms(&mid)[0], (50. * t) as f32);
        assert!(beam_of(&tile).is_some());
    }

    // Past the unrendered backstop: a rendered beam has no wall-clock
    // cap, and its tail is still draining.
    clock.set_unadjusted(secs(121.));
    tile.advance_animations();
    assert_eq!(beam_of(&tile).map(|b| b.2), Some(false));
    tile.update_render_elements(true, true, Some(view), view);
    let draining = render_dynamics(&tile, 1800., 1200.);
    assert_eq!(beam_of(&tile).map(|b| b.2), Some(false));
    assert_eq!(beam_uniforms(&draining), [6050., 0., 1.]);
    assert!(tile.are_animations_ongoing());

    clock.set_unadjusted(secs(122.));
    tile.advance_animations();
    tile.update_render_elements(true, true, Some(view), view);
    let later = render_dynamics(&tile, 1800., 1200.);
    assert_ne!(
        later.signal_fingerprint, draining.signal_fingerprint,
        "the tail still advances"
    );
    assert_eq!(beam_uniforms(&later), [6100., 0., 1.]);

    clock.set_unadjusted(secs(144.));
    tile.advance_animations();
    assert!(beam_of(&tile).is_some());
    tile.update_render_elements(true, true, Some(view), view);
    let ended = render_dynamics(&tile, 1800., 1200.);
    assert_eq!(beam_of(&tile).map(|b| b.2), Some(true));
    assert_eq!(beam_uniforms(&ended), [0., 0., 0.]);
    tile.advance_animations();
    assert_eq!(beam_of(&tile), None);
}

#[test]
fn hiding_a_rendered_beam_does_not_rearm_the_backstop() {
    let mut clock = Clock::with_time(Duration::ZERO);
    let mut tile = slow_tile(clock.clone());
    let view = Rectangle::from_size(Size::from((1280., 720.)));
    tile.update_render_elements(true, true, Some(view), view);

    clock.set_unadjusted(secs(10.));
    tile.update_render_elements(true, true, Some(view), view);
    render_dynamics(&tile, 1800., 1200.);
    assert!(tile.focus_beam.as_ref().unwrap().rendered.get());

    // Hidden past 120 s without a render: the beam is retained, its
    // redraws suppressed by visibility, the backstop not re-armed.
    for t in [30., 121.] {
        clock.set_unadjusted(secs(t));
        tile.advance_animations();
        tile.update_render_elements(true, true, None, view);
        assert_eq!(beam_of(&tile).map(|b| b.2), Some(false));
        assert!(tile.focus_beam.as_ref().unwrap().rendered.get());
        assert!(!tile.are_animations_ongoing(), "hidden at {t} s");
    }

    // Revealed at 121 s: the tail is draining.
    tile.update_render_elements(true, true, Some(view), view);
    assert!(tile.are_animations_ongoing());
    let revealed = render_dynamics(&tile, 1800., 1200.);
    assert_eq!(beam_of(&tile).map(|b| b.2), Some(false));
    assert_eq!(beam_uniforms(&revealed), [6050., 0., 1.]);

    // Hidden again and revealed after 144 s instead: fresh geometry ends
    // the beam and the frame returns rest.
    clock.set_unadjusted(secs(130.));
    tile.advance_animations();
    tile.update_render_elements(true, true, None, view);
    clock.set_unadjusted(secs(150.));
    tile.advance_animations();
    assert_eq!(beam_of(&tile).map(|b| b.2), Some(false));
    tile.update_render_elements(true, true, Some(view), view);
    let ended = render_dynamics(&tile, 1800., 1200.);
    assert_eq!(beam_of(&tile).map(|b| b.2), Some(true));
    assert_eq!(beam_uniforms(&ended), [0., 0., 0.]);
    tile.advance_animations();
    assert_eq!(beam_of(&tile), None);
}

#[test]
fn the_beam_is_skipped_under_reduced_off_animations_off_and_zero_speed() {
    let view = Rectangle::from_size(Size::from((1280., 720.)));
    let cases: [(niri_config::SignalMotionPolicy, bool, f64); 4] = [
        (niri_config::SignalMotionPolicy::Reduced, false, 300.),
        (niri_config::SignalMotionPolicy::Off, false, 300.),
        (niri_config::SignalMotionPolicy::Full, true, 300.),
        (niri_config::SignalMotionPolicy::Full, false, 0.),
    ];
    for (policy, animations_off, speed) in cases {
        let mut clock = Clock::with_time(Duration::ZERO);
        let response = niri_config::ResolvedResponse {
            ring_beam_speed: speed,
            ..Default::default()
        };
        let mut tile = beam_tile(Default::default(), response, clock.clone());
        let mut options = (*tile.options).clone();
        options.signal.motion = policy;
        options.animations.off = animations_off;
        tile.options = Rc::new(options);
        tile.update_render_elements(true, true, Some(view), view);
        let label = format!("{policy:?} animations_off={animations_off} speed={speed}");
        assert_eq!(beam_of(&tile), None, "{label}");
        clock.set_unadjusted(secs(1.));
        tile.update_render_elements(true, true, Some(view), view);
        let dynamics = render_dynamics(&tile, 400., 300.);
        assert_eq!(beam_uniforms(&dynamics), [0., 0., 0.], "{label}");
    }
}

#[test]
fn only_sustained_attention_is_gated_by_input() {
    // The idle gate redraws only tiles it changes: a window whose signal
    // moves while input is active. No signal, a static one, or motion
    // "off" render the same either way.
    let signal = |motion| crate::window::signal::Folded {
        level: niri_ipc::SignalLevel::Demand,
        motion,
        accent: None,
        tag: None,
        sources: vec![String::from("demo")],
        impulses: vec![],
    };
    let clock = Clock::with_time(Duration::ZERO);
    let mut tile = focus_tile(niri_config::FocusResponse::RingLight, clock);
    assert!(!tile.attention_gated(), "no signal");

    tile.window()
        .set_signal(Some(signal(niri_ipc::SignalMotion::Static)));
    assert!(!tile.attention_gated(), "static signal");

    tile.window()
        .set_signal(Some(signal(niri_ipc::SignalMotion::Pulse)));
    assert!(tile.attention_gated(), "pulsing signal");

    let mut options = (*tile.options).clone();
    options.signal.motion = niri_config::SignalMotionPolicy::Off;
    tile.options = Rc::new(options);
    assert!(!tile.attention_gated(), "motion off");
}

#[test]
fn idle_input_freezes_attention_but_not_the_beam() {
    let clock = Clock::with_time(Duration::ZERO);
    let mut tile = focus_tile(niri_config::FocusResponse::RingLight, clock);
    tile.window()
        .set_signal(Some(crate::window::signal::Folded {
            level: niri_ipc::SignalLevel::Demand,
            motion: niri_ipc::SignalMotion::Pulse,
            accent: None,
            tag: None,
            sources: vec![String::from("demo")],
            impulses: vec![],
        }));
    let view = Rectangle::from_size(Size::from((1280., 720.)));

    tile.update_render_elements(true, true, Some(view), view);
    let (eff, _) = tile.signal_frame_cache.borrow().clone().unwrap();
    assert_eq!(eff.motion, niri_ipc::SignalMotion::Pulse);
    assert!(tile
        .tick_deadline(Point::default(), view, Duration::ZERO)
        .is_some());

    let mut clock = Clock::with_time(Duration::ZERO);
    let mut tile = focus_tile(niri_config::FocusResponse::RingLight, clock.clone());
    tile.window()
        .set_signal(Some(crate::window::signal::Folded {
            level: niri_ipc::SignalLevel::Demand,
            motion: niri_ipc::SignalMotion::Pulse,
            accent: None,
            tag: None,
            sources: vec![String::from("demo")],
            impulses: vec![],
        }));
    tile.update_render_elements(true, false, Some(view), view);
    assert!(
        beam_of(&tile).is_some(),
        "the beam is finite and not gated on idle"
    );
    let (eff, _) = tile.signal_frame_cache.borrow().clone().unwrap();
    assert_eq!(eff.motion, niri_ipc::SignalMotion::Static);
    assert_eq!(
        eff.level,
        niri_ipc::SignalLevel::Demand,
        "level is untouched"
    );
    assert_eq!(
        tile.tick_deadline(Point::default(), view, Duration::ZERO),
        None,
        "frozen attention reports no bucket deadline"
    );
    clock.set_optic_active(false, Duration::ZERO);
    clock.set_unadjusted(secs(1.));
    tile.update_render_elements(true, false, Some(view), view);
    let dynamics = render_dynamics(&tile, 400., 300.);
    assert_eq!(beam_uniforms(&dynamics), [300., 1., 1.], "the beam runs");
    clock.set_unadjusted(secs(30.));
    tile.advance_animations();
    tile.update_render_elements(true, false, Some(view), view);
    assert_eq!(
        beam_uniforms(&render_dynamics(&tile, 400., 300.)),
        [0., 0., 0.]
    );
}

/// `frost` with the given response, everything else stock.
fn frost_options(response: niri_config::ResolvedResponse) -> Options {
    let material = niri_config::ResolvedMaterial {
        name: String::from("frost"),
        glass: niri_config::ResolvedGlass::default(),
        responses: vec![(String::from("default"), response)],
    };
    Options {
        materials: Rc::new(HashMap::from([(String::from("frost"), material)])),
        ..Default::default()
    }
}

#[test]
fn a_speed_reload_keeps_the_running_beam_and_a_focus_none_reload_cuts_it() {
    let mut clock = Clock::with_time(Duration::ZERO);
    let mut tile = focus_tile(niri_config::FocusResponse::RingLight, clock.clone());
    let view = Rectangle::from_size(Size::from((1280., 720.)));
    let size = Size::from((1280., 720.));
    tile.update_render_elements(true, true, Some(view), view);
    assert_eq!(beam_of(&tile).map(|b| b.1), Some(300.));

    // A reload that changes `ring-beam-speed` leaves the running beam on
    // its snapshotted speed; the new value applies to the next beam.
    let faster = niri_config::ResolvedResponse {
        ring_beam_speed: 900.,
        ..Default::default()
    };
    tile.update_config(size, 1., Rc::new(frost_options(faster)));
    assert_eq!(beam_of(&tile).map(|b| b.1), Some(300.));

    // Even a reload to zero is not a cut: the beam finishes.
    let none = niri_config::ResolvedResponse {
        ring_beam_speed: 0.,
        ..Default::default()
    };
    tile.update_config(size, 1., Rc::new(frost_options(none)));
    assert_eq!(beam_of(&tile).map(|b| b.1), Some(300.));

    // ...and with zero configured, the next gain starts nothing.
    clock.set_unadjusted(Duration::from_millis(2000));
    tile.update_render_elements(false, true, Some(view), view);
    tile.advance_animations();
    tile.update_render_elements(true, true, Some(view), view);
    assert_eq!(beam_of(&tile), None);

    // A reload to `focus "none"` cuts a running beam at once.
    let mut tile = focus_tile(
        niri_config::FocusResponse::RingLight,
        Clock::with_time(Duration::ZERO),
    );
    tile.update_render_elements(true, true, Some(view), view);
    assert!(beam_of(&tile).is_some());
    let lights_off = niri_config::ResolvedResponse {
        focus: niri_config::FocusResponse::None,
        ..Default::default()
    };
    tile.update_config(size, 1., Rc::new(frost_options(lights_off)));
    assert_eq!(beam_of(&tile), None);

    // So does a policy change to reduced.
    let mut tile = focus_tile(
        niri_config::FocusResponse::RingLight,
        Clock::with_time(Duration::ZERO),
    );
    tile.update_render_elements(true, true, Some(view), view);
    assert!(beam_of(&tile).is_some());
    let mut options = (*tile.options).clone();
    options.signal.motion = niri_config::SignalMotionPolicy::Reduced;
    tile.update_config(size, 1., Rc::new(options));
    assert_eq!(beam_of(&tile), None);
}

#[test]
fn env_is_zero_through_the_drain_and_the_head_keeps_moving() {
    let mut clock = Clock::with_time(Duration::ZERO);
    let mut tile = focus_tile(niri_config::FocusResponse::RingLight, clock.clone());
    let view = Rectangle::from_size(Size::from((1280., 720.)));
    tile.update_render_elements(true, true, Some(view), view);
    let (_, p, l) = geometry_of(&tile, 400., 300.);
    render_dynamics(&tile, 400., 300.);

    let t = p / 300. + 0.5;
    assert!(t + 0.1 < (p + l) / 300., "still within the drain");
    clock.set_unadjusted(secs(t));
    tile.advance_animations();
    tile.update_render_elements(true, true, Some(view), view);
    let drain = render_dynamics(&tile, 400., 300.);
    let [head, env, decay] = beam_uniforms(&drain);
    assert_eq!(env, 0.);
    assert!((head - (p + 150.) as f32).abs() < 1e-2, "{head}");
    assert_eq!(decay, 1.);
    assert_eq!(beam_of(&tile).map(|b| b.2), Some(false));
    assert!(tile.are_animations_ongoing());

    clock.set_unadjusted(secs(t + 0.1));
    tile.advance_animations();
    tile.update_render_elements(true, true, Some(view), view);
    let next = render_dynamics(&tile, 400., 300.);
    let [head2, env2, _] = beam_uniforms(&next);
    assert_eq!(env2, 0.);
    assert!(head2 > head + 29., "{head2} vs {head}");
    assert_ne!(next.signal_fingerprint, drain.signal_fingerprint);
    // Only the head moved: the rest of the frame is settled.
    assert_eq!(
        next.signal_uniforms.focus[0],
        drain.signal_uniforms.focus[0]
    );
    assert_eq!(next.signal_uniforms.accent, drain.signal_uniforms.accent);
    assert_eq!(next.signal_uniforms.level, drain.signal_uniforms.level);
}

#[test]
fn a_flat_slab_carries_the_beam() {
    let mut clock = Clock::with_time(Duration::ZERO);
    let mut tile = beam_tile(flat_glass(), Default::default(), clock.clone());
    let view = Rectangle::from_size(Size::from((1280., 720.)));
    let (face, p, _) = geometry_of(&tile, 400., 300.);
    assert_eq!(frame_for(&tile, 400., 300.).chamfer, 0.);
    assert_eq!(face.half, [200., 150.], "the face is the slab");
    assert_eq!(p, 4. * (192. + 142.));

    tile.update_render_elements(true, true, Some(view), view);
    clock.set_unadjusted(secs(1.));
    tile.update_render_elements(true, true, Some(view), view);
    let dynamics = render_dynamics(&tile, 400., 300.);
    assert_eq!(beam_uniforms(&dynamics), [300., 1., 1.], "a live beam");
    assert_eq!(beam_of(&tile).map(|b| b.2), Some(false));
}

#[test]
fn the_head_wander_reaches_the_uniform_and_stops_with_the_beam() {
    let view = Rectangle::from_size(Size::from((1280., 720.)));
    let response = niri_config::ResolvedResponse {
        ring_beam_noise: 0.6,
        ring_beam_noise_hz: 5.,
        ..Default::default()
    };
    let mut clock = Clock::with_time(Duration::ZERO);
    let mut tile = beam_tile(flat_glass(), response, clock.clone());
    let (_, p, l) = geometry_of(&tile, 400., 300.);
    tile.update_render_elements(true, true, Some(view), view);

    // Through the plateau the head amplitude leaves 1, while the head
    // position and the shared decay stay exactly where they were.
    let mut wandered = false;
    let mut t = 0.4;
    while t < (p / 300.) - 0.4 {
        clock.set_unadjusted(secs(t));
        tile.update_render_elements(true, true, Some(view), view);
        let [head, env, decay] = beam_uniforms(&render_dynamics(&tile, 400., 300.));
        assert!((head - (300. * t) as f32).abs() < 1e-2, "head at {t}");
        assert_eq!(decay, 1., "plateau decay at {t}");
        assert!((0.4..=1.6).contains(&env), "env {env} out of band at {t}");
        wandered |= (env - 1.).abs() > 0.05;
        t += 0.05;
    }
    assert!(wandered, "the head never left its envelope amplitude");

    // Past the lap the head amplitude is exactly zero while the tail
    // drains, and the settled frame is the rest uniform: the wander
    // never puts the quiet ring back on a clock.
    clock.set_unadjusted(secs((p / 300.) + 0.5));
    tile.update_render_elements(true, true, Some(view), view);
    assert_eq!(beam_uniforms(&render_dynamics(&tile, 400., 300.))[1], 0.);
    clock.set_unadjusted(secs(((p + l) / 300.) + 0.5));
    tile.advance_animations();
    tile.update_render_elements(true, true, Some(view), view);
    assert_eq!(
        beam_uniforms(&render_dynamics(&tile, 400., 300.)),
        [0., 0., 0.]
    );
    tile.advance_animations();
    assert_eq!(beam_of(&tile), None);
}

#[test]
fn the_wander_and_decay_are_skipped_with_the_beam_under_reduced_and_off() {
    let view = Rectangle::from_size(Size::from((1280., 720.)));
    for (policy, animations_off) in [
        (niri_config::SignalMotionPolicy::Reduced, false),
        (niri_config::SignalMotionPolicy::Off, false),
        (niri_config::SignalMotionPolicy::Full, true),
    ] {
        let mut clock = Clock::with_time(Duration::ZERO);
        let response = niri_config::ResolvedResponse {
            ring_beam_noise: 1.,
            ring_beam_noise_hz: 20.,
            ring_beam_decay: 600.,
            ..Default::default()
        };
        let mut tile = beam_tile(flat_glass(), response, clock.clone());
        let mut options = (*tile.options).clone();
        options.signal.motion = policy;
        options.animations.off = animations_off;
        tile.options = Rc::new(options);
        tile.update_render_elements(true, true, Some(view), view);
        let label = format!("{policy:?} animations_off={animations_off}");
        assert_eq!(beam_of(&tile), None, "{label}");
        for t in [0.1, 0.5, 1., 2.] {
            clock.set_unadjusted(secs(t));
            tile.update_render_elements(true, true, Some(view), view);
            let dynamics = render_dynamics(&tile, 400., 300.);
            assert_eq!(beam_uniforms(&dynamics), [0., 0., 0.], "{label} at {t}");
        }
    }
}

#[test]
fn a_decay_shorter_than_the_lap_ends_the_run_where_the_comet_goes_dark() {
    let view = Rectangle::from_size(Size::from((1280., 720.)));
    let response = niri_config::ResolvedResponse {
        ring_beam_decay: 600.,
        ..Default::default()
    };
    let mut clock = Clock::with_time(Duration::ZERO);
    let mut tile = beam_tile(flat_glass(), response, clock.clone());
    let (_, p, _) = geometry_of(&tile, 400., 300.);
    assert!(p > 600., "the decay must fall inside the lap: P = {p}");
    tile.update_render_elements(true, true, Some(view), view);
    render_dynamics(&tile, 400., 300.);

    // Halfway to dark: a quarter of the brightness, the head on its path.
    clock.set_unadjusted(secs(1.));
    tile.update_render_elements(true, true, Some(view), view);
    let [head, _, decay] = beam_uniforms(&render_dynamics(&tile, 400., 300.));
    assert!((head - 300.).abs() < 1e-2);
    assert!((decay - 0.25).abs() < 1e-6, "decay {decay}");
    assert!(tile.are_animations_ongoing());

    // 600 px at 300 px/s is dark at 2 s, long before the lap closes:
    // the first frame past it ends the run, so the redraws stop there.
    clock.set_unadjusted(secs(2.1));
    tile.update_render_elements(true, true, Some(view), view);
    let ended = render_dynamics(&tile, 400., 300.);
    assert_eq!(beam_of(&tile).map(|b| b.2), Some(true));
    assert_eq!(beam_uniforms(&ended), [0., 0., 0.], "rest uniforms");
    assert!(!tile.are_animations_ongoing());
    tile.advance_animations();
    assert_eq!(beam_of(&tile), None);

    // The resting ring is the same constant it is without the knob.
    clock.set_unadjusted(secs(10.));
    tile.advance_animations();
    tile.update_render_elements(true, true, Some(view), view);
    let later = render_dynamics(&tile, 400., 300.);
    assert_eq!(later.signal_fingerprint, ended.signal_fingerprint);
    assert_eq!(tile.tick_deadline(Point::default(), view, secs(10.)), None);
}

#[test]
fn the_beam_schedules_frames_without_holding_layout_transitions() {
    // `are_transitions_ongoing` also gates the pointer-focus refresh in
    // `Niri::refresh_pointer_contents`; a beam run must not hold it.
    let mut clock = Clock::with_time(Duration::ZERO);
    let mut tile = focus_tile(niri_config::FocusResponse::RingLight, clock.clone());
    let view = Rectangle::from_size(Size::from((1280., 720.)));
    tile.update_render_elements(true, true, Some(view), view);
    let (_, p, l) = geometry_of(&tile, 400., 300.);
    render_dynamics(&tile, 400., 300.);

    // Mid-run, the focus crossfade long settled.
    clock.set_unadjusted(secs(2.));
    tile.advance_animations();
    tile.update_render_elements(true, true, Some(view), view);
    assert!(tile.focus_crossfade.is_none());
    assert_eq!(beam_of(&tile).map(|b| b.2), Some(false));
    assert!(tile.are_animations_ongoing(), "the beam wants frames");
    assert!(
        !tile.are_transitions_ongoing(),
        "but is not a layout transition"
    );

    // At rest, neither.
    clock.set_unadjusted(secs((p + l) / 300. + 0.1));
    tile.advance_animations();
    tile.update_render_elements(true, true, Some(view), view);
    render_dynamics(&tile, 400., 300.);
    assert_eq!(beam_of(&tile).map(|b| b.2), Some(true));
    assert!(!tile.are_animations_ongoing());
    assert!(!tile.are_transitions_ongoing());
    tile.advance_animations();
    assert_eq!(beam_of(&tile), None);
    assert!(!tile.are_animations_ongoing());
}

#[test]
fn a_gap_reload_mid_run_changes_the_perimeter_but_not_the_head() {
    let mut clock = Clock::with_time(Duration::ZERO);
    let mut tile = focus_tile(niri_config::FocusResponse::RingLight, clock.clone());
    let view = Rectangle::from_size(Size::from((1280., 720.)));
    let size = Size::from((1280., 720.));
    tile.update_render_elements(true, true, Some(view), view);
    let (_, p1, l1) = geometry_of(&tile, 400., 300.);
    render_dynamics(&tile, 400., 300.);
    assert_eq!(beam_of(&tile), Some((Duration::ZERO, 300., false)));

    // Reload to a wider gap: the beam is the same one, on a shorter line.
    let wider = niri_config::ResolvedResponse {
        ring_gap: 16.,
        ..Default::default()
    };
    tile.update_config(size, 1., Rc::new(frost_options(wider)));
    assert_eq!(beam_of(&tile), Some((Duration::ZERO, 300., false)));
    let (_, p2, l2) = geometry_of(&tile, 400., 300.);
    assert!(p2 < p1, "a wider gap shortens the line: {p2} vs {p1}");
    assert!(p2 + l2 + 50. < p1 + l1);

    // Under both limits: running, the head at `speed · elapsed`.
    let t = (p2 + l2 - 50.) / 300.;
    clock.set_unadjusted(secs(t));
    tile.advance_animations();
    tile.update_render_elements(true, true, Some(view), view);
    let running = render_dynamics(&tile, 400., 300.);
    assert_eq!(beam_of(&tile).map(|b| b.2), Some(false));
    assert!((beam_uniforms(&running)[0] - (300. * t) as f32).abs() < 1e-2);

    // Past the new limit, still under the old one: the fresh geometry
    // ends the run where the old perimeter would have kept it going.
    let t = (p2 + l2 + 50.) / 300.;
    assert!(300. * t < p1 + l1);
    clock.set_unadjusted(secs(t));
    tile.advance_animations();
    assert_eq!(beam_of(&tile).map(|b| b.2), Some(false));
    tile.update_render_elements(true, true, Some(view), view);
    let ended = render_dynamics(&tile, 400., 300.);
    assert_eq!(beam_of(&tile).map(|b| b.2), Some(true));
    assert_eq!(beam_uniforms(&ended), [0., 0., 0.]);
    tile.advance_animations();
    assert_eq!(beam_of(&tile), None);
}

fn swing_response() -> niri_config::ResolvedResponse {
    niri_config::ResolvedResponse {
        view_tilt: 10.,
        view_tilt_settle: 900.,
        view_distance: 6.,
        ring_beam_speed: 0.,
        ..Default::default()
    }
}

/// `beam_tile` with the focus ring off, which a swing needs.
fn swing_tile(response: niri_config::ResolvedResponse, clock: Clock) -> Tile<TestWindow> {
    swing_tile_with(flat_glass(), response, clock)
}

fn swing_tile_with(
    glass: niri_config::ResolvedGlass,
    response: niri_config::ResolvedResponse,
    clock: Clock,
) -> Tile<TestWindow> {
    let mut tile = beam_tile(glass, response, clock);
    let mut options = (*tile.options).clone();
    options.layout.focus_ring.off = true;
    tile.update_config(tile.view_size, tile.scale, Rc::new(options));
    tile
}

fn pose_of(tile: &Tile<TestWindow>) -> Option<crate::render_helpers::material::view::ViewPose> {
    render_dynamics(tile, 400., 300.).view
}

#[test]
fn the_swing_runs_its_curve_and_settles_to_exact_rest() {
    let view = Rectangle::from_size(Size::from((1280., 720.)));
    let mut clock = Clock::with_time(Duration::ZERO);
    let mut tile = swing_tile(swing_response(), clock.clone());
    tile.update_render_elements(false, true, Some(view), view);
    tile.start_view_swing(SwingFrom::Origin([1., 0.]));
    assert_eq!(
        pose_of(&tile),
        None,
        "the first frame is rest: the curve starts at 0"
    );
    assert!(tile.are_animations_ongoing());
    assert!(
        !tile.are_transitions_ongoing(),
        "a swing is not a layout transition"
    );

    clock.set_unadjusted(secs(0.9 * 0.190381));
    tile.update_render_elements(false, true, Some(view), view);
    let peak = pose_of(&tile).unwrap();
    assert!((peak.theta - 10f64.to_radians()).abs() < 1e-6 && (peak.weight - 1.).abs() < 1e-6);
    assert_eq!((peak.dir, peak.kappa), (DVec2::X, 6.));

    clock.set_unadjusted(secs(0.9 * 0.636));
    tile.update_render_elements(false, true, Some(view), view);
    assert!(pose_of(&tile).unwrap().theta < 0., "the overshoot");

    clock.set_unadjusted(secs(0.9));
    tile.update_render_elements(false, true, Some(view), view);
    assert_eq!(pose_of(&tile), None);
    tile.advance_animations();
    assert_eq!(tile.view_swing_start(), None);

    // Settled: no clock, no deadline, and the same fingerprint inputs at every later
    // instant.
    let settled = |tile: &Tile<TestWindow>| {
        let d = render_dynamics(tile, 400., 300.);
        (
            d.jelly_fingerprint,
            d.signal_fingerprint,
            d.glass_signal_fingerprint,
            d.optics,
            d.view,
        )
    };
    let first = settled(&tile);
    for t in [1.0, 1.5, 3.0, 10.0] {
        clock.set_unadjusted(secs(t));
        tile.update_render_elements(false, true, Some(view), view);
        tile.advance_animations();
        assert!(!tile.are_animations_ongoing(), "at {t}");
        assert_eq!(
            tile.tick_deadline(Point::default(), view, secs(t)),
            None,
            "at {t}"
        );
        assert_eq!(settled(&tile), first, "fingerprint inputs moved at {t}");
    }
}

#[test]
fn a_refocus_mid_swing_finishes_the_swing_it_has() {
    let mut clock = Clock::with_time(Duration::ZERO);
    let mut tile = swing_tile(swing_response(), clock.clone());
    tile.start_view_swing(SwingFrom::Origin([1., 0.]));
    clock.set_unadjusted(secs(0.5));
    tile.start_view_swing(SwingFrom::Origin([0., 1.]));
    assert_eq!(
        tile.view_swing_start(),
        Some((Duration::ZERO, [1., 0.])),
        "no restart"
    );
    clock.set_unadjusted(secs(1.0));
    tile.start_view_swing(SwingFrom::Origin([0., 1.]));
    assert_eq!(
        tile.view_swing_start(),
        Some((secs(1.0), [0., 1.])),
        "a new gain after the end"
    );
}

#[test]
fn focus_loss_lets_the_swing_finish() {
    let view = Rectangle::from_size(Size::from((1280., 720.)));
    let mut clock = Clock::with_time(Duration::ZERO);
    let mut tile = swing_tile(swing_response(), clock.clone());
    tile.update_render_elements(true, true, Some(view), view);
    tile.start_view_swing(SwingFrom::Origin([1., 0.]));
    tile.update_render_elements(false, true, Some(view), view);
    assert!(
        tile.view_swing_start().is_some(),
        "the loss does not cut the swing"
    );

    // It runs on the now-unfocused pane, then ends on time.
    clock.set_unadjusted(secs(0.9 * 0.190381));
    tile.update_render_elements(false, true, Some(view), view);
    tile.advance_animations();
    assert!(pose_of(&tile).is_some(), "still swinging after the loss");
    clock.set_unadjusted(secs(1.0));
    tile.update_render_elements(false, true, Some(view), view);
    tile.advance_animations();
    assert_eq!(tile.view_swing_start(), None, "the swing finished");
    assert_eq!(pose_of(&tile), None);
    assert!(!tile.are_animations_ongoing(), "nothing animates from it");
}

#[test]
fn a_material_with_no_ring_still_swings() {
    let response = niri_config::ResolvedResponse {
        focus: niri_config::FocusResponse::None,
        ..swing_response()
    };
    let mut tile = swing_tile(response, Clock::with_time(Duration::ZERO));
    tile.start_view_swing(SwingFrom::Fallback);
    assert!(tile.view_swing_start().is_some());
}

#[test]
fn no_swing_at_zero_tilt_or_on_an_ineligible_tile() {
    let zero = niri_config::ResolvedResponse {
        view_tilt: 0.,
        ..swing_response()
    };
    let mut tile = swing_tile(zero, Clock::with_time(Duration::ZERO));
    tile.start_view_swing(SwingFrom::Origin([1., 0.]));
    assert_eq!(tile.view_swing_start(), None, "view-tilt 0");

    let ring_on = beam_tile(
        flat_glass(),
        swing_response(),
        Clock::with_time(Duration::ZERO),
    );
    let mut ring_on = ring_on;
    ring_on.start_view_swing(SwingFrom::Origin([1., 0.]));
    assert_eq!(ring_on.view_swing_start(), None, "the focus ring is on");

    let mut bordered = swing_tile(swing_response(), Clock::with_time(Duration::ZERO));
    let mut options = (*bordered.options).clone();
    options.layout.border.off = false;
    bordered.update_config(bordered.view_size, bordered.scale, Rc::new(options));
    bordered.start_view_swing(SwingFrom::Origin([1., 0.]));
    assert_eq!(bordered.view_swing_start(), None, "the border is on");
}

#[test]
fn an_opening_tile_takes_no_swing() {
    let mut tile = swing_tile(swing_response(), Clock::with_time(Duration::ZERO));
    tile.start_open_animation();
    tile.start_view_swing(SwingFrom::Origin([1., 0.]));
    assert_eq!(tile.view_swing_start(), None);
}

#[test]
fn reduced_motion_and_animations_off_forbid_and_cut_the_swing() {
    for (policy, animations_off) in [
        (niri_config::SignalMotionPolicy::Reduced, false),
        (niri_config::SignalMotionPolicy::Off, false),
        (niri_config::SignalMotionPolicy::Full, true),
    ] {
        let label = format!("{policy:?} animations_off={animations_off}");
        let mut clock = Clock::with_time(Duration::ZERO);
        let mut tile = swing_tile(swing_response(), clock.clone());
        tile.start_view_swing(SwingFrom::Origin([1., 0.]));
        assert!(
            tile.view_swing_start().is_some(),
            "{label}: starts under full"
        );
        clock.set_unadjusted(secs(0.1));

        let mut options = (*tile.options).clone();
        options.signal.motion = policy;
        options.animations.off = animations_off;
        tile.update_config(tile.view_size, tile.scale, Rc::new(options));
        assert_eq!(tile.view_swing_start(), None, "{label}: cut to rest");
        assert_eq!(pose_of(&tile), None, "{label}");
        tile.start_view_swing(SwingFrom::Origin([1., 0.]));
        assert_eq!(tile.view_swing_start(), None, "{label}: not started");
    }
}

#[test]
fn a_reload_mid_swing_keeps_the_snapshot() {
    let mut clock = Clock::with_time(Duration::ZERO);
    let mut tile = swing_tile(swing_response(), clock.clone());
    tile.start_view_swing(SwingFrom::Origin([1., 0.]));
    let mut options = (*tile.options).clone();
    let mut material = options.materials["frost"].clone();
    material.responses[0].1.view_tilt = 0.;
    material.responses[0].1.view_distance = 50.;
    options.materials = Rc::new(HashMap::from([(String::from("frost"), material)]));
    tile.update_config(tile.view_size, tile.scale, Rc::new(options));
    clock.set_unadjusted(secs(0.9 * 0.190381));
    let pose = pose_of(&tile).unwrap();
    assert!(
        (pose.theta - 10f64.to_radians()).abs() < 1e-6 && pose.kappa == 6.,
        "{pose:?}"
    );
}

#[test]
fn a_material_swap_mid_swing_keeps_the_snapshot() {
    let mut clock = Clock::with_time(Duration::ZERO);
    let mut tile = swing_tile(swing_response(), clock.clone());
    tile.start_view_swing(SwingFrom::Origin([1., 0.]));
    let before = tile.material.as_ref().unwrap().id().clone();
    // Another definition under the same rule, as an is-focused rule swap gives: a new
    // MaterialState (apply_resolved rebuilds on a name change), here with no tilt at all.
    let mut options = (*tile.options).clone();
    let mut other = options.materials["frost"].clone();
    other.name = String::from("ice");
    other.responses[0].1.view_tilt = 0.;
    options.materials = Rc::new(HashMap::from([(String::from("frost"), other)]));
    tile.update_config(tile.view_size, tile.scale, Rc::new(options));
    assert_ne!(
        tile.material.as_ref().unwrap().id(),
        &before,
        "the state was rebuilt"
    );
    clock.set_unadjusted(secs(0.9 * 0.190381));
    let pose = pose_of(&tile).unwrap();
    assert!((pose.theta - 10f64.to_radians()).abs() < 1e-6, "{pose:?}");
}

#[test]
fn fallback_directions_are_unit_and_differ_between_panes() {
    let clock = Clock::with_time(Duration::ZERO);
    let mut a = swing_tile(swing_response(), clock.clone());
    let mut b = swing_tile(swing_response(), clock);
    a.start_view_swing(SwingFrom::Fallback);
    b.start_view_swing(SwingFrom::Fallback);
    let (_, da) = a.view_swing_start().unwrap();
    let (_, db) = b.view_swing_start().unwrap();
    assert!((da[0].hypot(da[1]) - 1.).abs() < 1e-12);
    assert_ne!(da, db, "each pane seeds its own direction");
    assert_eq!(da, a.fallback_direction_at(Duration::ZERO));
}

#[test]
fn the_pose_hook_overrides_the_swing() {
    use crate::render_helpers::material::view::{hooks, ViewPose};
    let tile = swing_tile(swing_response(), Clock::with_time(Duration::ZERO));
    let pose = ViewPose::identity(DVec2::X, 6.);
    hooks::POSE.with(|hook| hook.set(Some(pose)));
    assert_eq!(pose_of(&tile), Some(pose));
    hooks::POSE.with(|hook| hook.set(None));
    assert_eq!(pose_of(&tile), None);
}

#[test]
fn culling_uses_the_footprint_during_a_swing() {
    use crate::render_helpers::material::view::{hooks, ViewPose};
    let glass = niri_config::ResolvedGlass {
        thickness: 31.2,
        ..Default::default()
    };
    let tile = beam_tile(glass, swing_response(), Clock::with_time(Duration::ZERO));
    let view = Rectangle::from_size(Size::from((1280., 720.)));
    // Slide the tile left until its body is culled at rest: it is then within 0.25 px of
    // the view.
    let mut x = 0.;
    while !tile.material_out_of_view(Point::from((x, 100.)), view) {
        x -= 0.25;
    }
    // The positive lobe lifts the right edge toward the camera, and its projection reaches
    // a few percent of the half-width past its resting place.
    hooks::POSE.with(|hook| {
        hook.set(Some(ViewPose {
            theta: 20f64.to_radians(),
            dir: DVec2::X,
            weight: 1.,
            kappa: 1.5,
        }))
    });
    let culled = tile.material_out_of_view(Point::from((x, 100.)), view);
    hooks::POSE.with(|hook| hook.set(None));
    assert!(!culled, "the swing's footprint reaches into the view");
}

#[test]
fn a_swing_whose_wall_alone_is_in_view_keeps_animating() {
    // Regression: a 100 px pane with bevel 0 and thickness 200 at 20°, κ 6. Its
    // resting right edge sits 10 px left of the view; the lifted wall reaches 29.8 px into
    // it. The swing must keep requesting frames while only the wall is visible.
    let glass = niri_config::ResolvedGlass {
        bevel: 0.,
        offset_x: 0.,
        offset_y: 0.,
        thickness: 200.,
        ..Default::default()
    };
    let response = niri_config::ResolvedResponse {
        view_tilt: 20.,
        view_distance: 6.,
        ..swing_response()
    };
    let mut clock = Clock::with_time(Duration::ZERO);
    let mut tile = swing_tile_with(glass, response, clock.clone());
    let size = tile.tile_size();
    assert_eq!(size.w, 100., "the case's pane");
    let view = Rectangle::new(Point::from((size.w + 10., 0.)), Size::from((1280., 720.)));
    tile.update_render_elements(true, true, Some(view), view);
    tile.start_view_swing(SwingFrom::Origin([1., 0.]));
    clock.set_unadjusted(secs(0.9 * 0.190381));
    tile.update_render_elements(true, true, Some(view), view);
    let pose = tile.view_pose().unwrap();
    let reach = tile.swing_footprint(Point::default(), pose).unwrap();
    let into = reach.loc.x + reach.size.w - view.loc.x;
    assert!(
        into > 29.,
        "the case: the wall reaches {into} px into the view"
    );
    assert!(
        !tile.signal_render_visible,
        "the case: the resting slab is out of view"
    );
    assert!(
        tile.are_animations_ongoing(),
        "the swing stopped scheduling frames"
    );
    // At rest the same tile is out of view and schedules nothing.
    clock.set_unadjusted(secs(1.));
    tile.update_render_elements(true, true, Some(view), view);
    tile.advance_animations();
    assert!(!tile.are_animations_ongoing());
}

#[test]
fn a_hidden_swing_schedules_no_frames() {
    let view = Rectangle::from_size(Size::from((1280., 720.)));
    let mut clock = Clock::with_time(Duration::ZERO);
    let mut tile = swing_tile(swing_response(), clock.clone());
    tile.update_render_elements(true, true, Some(view), view);
    tile.start_view_swing(SwingFrom::Origin([1., 0.]));
    clock.set_unadjusted(secs(0.9 * 0.190381));
    tile.update_render_elements(true, true, Some(view), view);
    assert!(tile.view_swing_visible && tile.are_animations_ongoing());
    // The monitor clears every tile before it updates the visible ones: a tile it then
    // skips keeps no stale visibility.
    tile.clear_signal_render_visibility();
    assert!(!tile.view_swing_visible);
    assert!(
        !tile.are_animations_ongoing(),
        "a stale visibility held the loop"
    );
    // A hidden tile is updated with no view at all.
    tile.update_render_elements(true, true, Some(view), view);
    tile.update_render_elements(true, true, None, view);
    assert!(!tile.view_swing_visible);
    assert!(!tile.are_animations_ongoing());
    assert!(
        tile.view_swing_start().is_some(),
        "the swing runs on, undrawn"
    );
}

#[test]
fn a_zero_width_window_renders_at_rest_during_a_swing() {
    use crate::render_helpers::material::view::{hooks, ViewPose};
    // A flat slab of a 0 × 300 window has no extent along x: a swing along x has no camera
    // (λ = w / (κE)), so the element takes no view and draws at rest.
    let tile = swing_tile(swing_response(), Clock::with_time(Duration::ZERO));
    let along = |dir| ViewPose {
        theta: 10f64.to_radians(),
        dir,
        weight: 1.,
        kappa: 6.,
    };
    hooks::POSE.with(|hook| hook.set(Some(along(DVec2::X))));
    let across_nothing = render_dynamics(&tile, 0., 300.).view;
    let across_the_width = render_dynamics(&tile, 400., 300.).view;
    hooks::POSE.with(|hook| hook.set(Some(along(DVec2::Y))));
    let along_the_height = render_dynamics(&tile, 0., 300.).view;
    hooks::POSE.with(|hook| hook.set(None));
    assert_eq!(across_nothing, None);
    assert_eq!(across_the_width, Some(along(DVec2::X)));
    assert_eq!(along_the_height, Some(along(DVec2::Y)));
}
