//! Frozen RGBA controls for checkpoint-to-checkpoint material shader comparisons.

use std::collections::HashSet;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use glam::DVec2;
use niri_config::material::chains::StageKind;
use niri_config::ResolvedGlass;
use niri_ipc::{ImpulseKind, SignalLevel, SignalMotion};
use smithay::reexports::calloop::timer::TimeoutAction;

use super::frozen_clock::{diff, focus_gain, render_at};
use super::view_tilt::{
    config, fixture_pane, grain0, pane_glass, pane_rect, renders, set_nodes, PoseHook, Scene,
    SpillHook, CLEAR, GAIN, OUT_H, OUT_W, REST, STOCK,
};
use super::*;
use crate::render_helpers::material::take_bound_programs;
use crate::render_helpers::material::view::{hooks, ViewPose};
use crate::render_helpers::shader_element::{debug_faults, RetireQueue, ShaderProgram};
use crate::render_helpers::shaders::material_programs::hooks::{
    break_compiles, break_debug_links, break_view_programs, finished_count, issued_count,
    stall_completion,
};
use crate::render_helpers::shaders::material_programs::{
    self, material_source, MaterialShape, MaterialVariant, ProgramKey,
};
use crate::window::signal::{parse_accent, SetSlot};

const FRAME: Duration = Duration::from_millis(1180);
const ACTIVE_RESPONSE: &str = r#"
    focus "ring-light"
    ring-beam-speed 600
    attention "rim-orbit"
    accent-tint 0.7
    ping "ripple"
    done "sweep"
"#;

fn active_scene() -> Scene {
    let glass = set_nodes(
        STOCK,
        &[
            // The v1 list's order and seeds: film on 0, the transmit layers on 1 and 3
            // (the source layer sat between them at 2, and seeds from its own 0).
            "transmit { saturation 0.4; noise 0.1 type=\"white\" slot=1; \
             noise 0.1 type=\"lightness\" scale=6 slot=3; tint; }",
            "iridescence 0.6",
            // The optic timeline starts at process time, independently of the frame clock.
            "aurora 0.6 { drift-hz 0; }",
            "distortion 0.8 scale=1",
            "anisotropic-blur 0.6",
            "jelly-ripple 0.4",
        ],
    );
    let mut scene = Scene::new(
        &format!("{glass}\nsource {{ noise 0.1 type=\"fine\" scale=4; }}"),
        ACTIVE_RESPONSE,
    );
    scene.top = r#"
        blur { passes 3; offset 3; noise 0; saturation 1; }
        layer-rule { match namespace="^frost-checker$"; place-within-backdrop true; }
    "#
    .into();
    scene
}

fn render_active(scene: &Scene, pose: Option<ViewPose>, wall_probe: bool) -> Vec<u8> {
    hooks::reset_jelly_seed();
    let _pose = PoseHook::set(pose);
    let _probe = wall_probe.then(|| SpillHook::set(-1.));
    let (mut f, pane) = fixture_pane(scene);
    let backdrop = f.add_client();
    super::frost_drag::wallpaper(&mut f, backdrop);
    focus_gain(&mut f, GAIN);
    let mapped = f
        .niri()
        .layout
        .find_window_mut_by(|window| window.id() == pane.window)
        .unwrap();
    let accent = parse_accent("#ffaa44").unwrap();
    let signals = mapped.signals_mut();
    signals
        .set(
            "fixture",
            SetSlot {
                accent: Some(accent),
                level: SignalLevel::Demand,
                motion: SignalMotion::Static,
                tag: None,
                expiry: None,
                until_focus: false,
            },
            GAIN,
        )
        .unwrap();
    for kind in [ImpulseKind::Ping, ImpulseKind::Done] {
        signals.pulse("fixture", kind, Some(accent), GAIN).unwrap();
    }
    mapped.signal_changed();
    render_at(&mut f, GAIN);
    render_at(&mut f, FRAME)
}

fn save(name: &str, pixels: &[u8]) {
    if let Some(dir) = std::env::var_os("MATERIAL_PIPELINE_DUMP") {
        std::fs::write(Path::new(&dir).join(format!("{name}.rgba")), pixels).unwrap();
    }
}

#[test]
fn material_pipeline_identity() {
    let rest_scene = Scene::new("", "");
    hooks::reset_jelly_seed();
    let rest = renders(&rest_scene, None, &[REST]).pop().unwrap();
    save("default-rest", &rest);

    let one_layer = Scene::new(
        r#"transmit { saturation 1; noise 0.2 type="lightness"; tint; }"#,
        "",
    );
    hooks::reset_jelly_seed();
    let single = renders(&one_layer, None, &[REST]).pop().unwrap();
    assert!(
        rest != single,
        "a lone transmit noise layer must affect the render"
    );
    save("single-noise", &single);

    let active_scene = active_scene();
    let rest_active = render_active(&active_scene, None, false);
    assert!(
        rest_active == render_active(&active_scene, None, false),
        "the active control must repeat on a fresh compositor"
    );
    save("active-rest", &rest_active);
    let tilt = ViewPose {
        theta: 10_f64.to_radians(),
        dir: DVec2::new(0., -1.),
        weight: 1.,
        kappa: 6.,
    };
    let tilted = render_active(&active_scene, Some(tilt), false);
    assert!(rest_active != tilted, "the tilted frame must change");
    save("active-tilt", &tilted);

    let grazing = ViewPose {
        theta: 20_f64.to_radians(),
        dir: DVec2::X,
        ..tilt
    };
    let wall = render_active(&active_scene, Some(grazing), true);
    assert!(
        wall.chunks_exact(4)
            .any(|pixel| pixel == [255, 0, 255, 255]),
        "the grazing pose must expose a wall"
    );
    save(
        "active-wall",
        &render_active(&active_scene, Some(grazing), false),
    );

    // The source and material programs both draw in the active scene. Changing
    // only the source layer must make it through to the composite.
    let mut no_source = active_scene.clone();
    no_source.glass = no_source
        .glass
        .lines()
        .filter(|line| line.split_whitespace().next() != Some("source"))
        .collect::<Vec<_>>()
        .join("\n");
    let ungrained = render_active(&no_source, None, false);
    assert!(
        rest_active != ungrained,
        "source grain must affect the render"
    );
}

/// The stock body with `chains` as its only grain, over the active scene's wallpaper.
fn pair_scene(chains: &str) -> Scene {
    let mut scene = Scene::new(&format!("{}\n{chains}", grain0(STOCK)), "");
    scene.top = r#"
        blur { passes 3; offset 3; noise 0; saturation 1; }
        layer-rule { match namespace="^frost-checker$"; place-within-backdrop true; }
    "#
    .into();
    scene
}

/// A transmit layer on slot 0 beside an active source layer: before chain blocks, a glass
/// layer first in the flat list and a backdrop layer second. The old program counted the
/// backdrop layer among its own and so ran its layered noise path; the dumps are compared
/// with that build's (`MATERIAL_PIPELINE_DUMP`).
#[test]
fn material_pipeline_slot_zero_pair() {
    let tilt = ViewPose {
        theta: 10_f64.to_radians(),
        dir: DVec2::new(0., -1.),
        weight: 1.,
        kappa: 6.,
    };
    for kind in ["lightness", "white", "fine"] {
        let transmit = format!("transmit {{ saturation 1; noise 0.2 type=\"{kind}\"; tint; }}");
        let scene = pair_scene(&format!(
            "{transmit}\nsource {{ noise 0.1 type=\"fine\" scale=4; }}"
        ));
        let rest = render_active(&scene, None, false);
        save(&format!("pair-{kind}-rest"), &rest);
        let tilted = render_active(&scene, Some(tilt), false);
        assert!(rest != tilted, "{kind}: the tilted frame must change");
        save(&format!("pair-{kind}-tilt"), &tilted);
        let alone = render_active(&pair_scene(&transmit), None, false);
        assert!(
            rest != alone,
            "{kind}: the source layer must affect the render"
        );
        save(&format!("alone-{kind}-rest"), &alone);
    }
}

/// A strongly tinted body with every other colour contribution off: no reflection, no edge
/// highlight, no aberration, no grain unless a case writes one.
const TINTED: &str = r##"
                ior 1.5
                thickness 20
                attenuation-color "#ff5030"
                attenuation-distance 20
                bevel 12
                bevel-profile 2
                chromatic-aberration 0
                anisotropic-blur 0
                roughness 0
                reflection 0
                edge-highlight 0
                iridescence 0
                aurora 0 { drift-hz 0; }
                jelly-flex 0
                jelly-ripple 0"##;

/// One clear pane of the tinted body, alone on its output, with `chains` as its chain blocks.
fn tinted(chains: &str) -> Scene {
    let mut scene = Scene::new(&format!("{TINTED}\n{chains}"), "");
    scene.content = CLEAR;
    scene.second = false;
    scene
}

/// `tinted`, over the checker wallpaper that `active_scene` uses: the source chain grains the
/// backdrop buffer, which only a layer placed within the backdrop fills.
fn papered(chains: &str) -> Scene {
    let mut scene = tinted(chains);
    scene.top = r#"
        blur { passes 3; offset 3; noise 0; saturation 1; }
        layer-rule { match namespace="^frost-checker$"; place-within-backdrop true; }
    "#
    .into();
    scene
}

/// `papered(chains)`'s fixture with its wallpaper up.
fn papered_pane(chains: &str) -> (Fixture, super::view_tilt::Pane) {
    let (mut f, pane) = fixture_pane(&papered(chains));
    let backdrop = f.add_client();
    super::frost_drag::wallpaper(&mut f, backdrop);
    (f, pane)
}

fn shape_of(glass: &ResolvedGlass) -> Rc<MaterialShape> {
    Rc::new(MaterialShape::from_chains(&glass.chains))
}

/// The RGB of a 32 px square at the middle of the pane: flat interior, far from the bevel and
/// from any coverage edge.
fn interior(pixels: &[u8], f: &mut Fixture, pane: &super::view_tilt::Pane) -> Vec<[u8; 3]> {
    let rect = pane_rect(f, pane.window);
    let (cx, cy) = (
        (rect.loc.x + rect.size.w / 2.) as usize,
        (rect.loc.y + rect.size.h / 2.) as usize,
    );
    let mut patch = Vec::new();
    for y in cy - 16..cy + 16 {
        for x in cx - 16..cx + 16 {
            let i = (y * usize::from(OUT_W) + x) * 4;
            patch.push([pixels[i], pixels[i + 1], pixels[i + 2]]);
        }
    }
    patch
}

/// The first position of each colour call inside the generated `chain_transmit`.
fn transmit_calls(glass: &ResolvedGlass) -> Vec<&'static str> {
    let source = material_source(&shape_of(glass), MaterialVariant::Rest);
    let body = source
        .split_once("vec3 chain_transmit(")
        .expect("the generated transmit chain")
        .1;
    let body = &body[..body.find("\n}").expect("the chain's end")];
    let mut calls: Vec<_> = ["saturation_colour(", "tint_colour("]
        .into_iter()
        .filter_map(|call| body.find(call).map(|at| (at, call)))
        .collect();
    calls.sort();
    calls.into_iter().map(|(_, call)| call).collect()
}

/// Order is real, and it has one source: the two orders of the same two stages resolve apart,
/// generate apart and render apart. Over a neutral grey backdrop, saturation 0 before the tint
/// has no chroma to remove and the tinted body shows; after it, the tinted body goes grey.
#[test]
fn material_chain_reorder_changes_colour() {
    let case = |transmit: &str| {
        let mut scene = tinted(transmit);
        scene.backdrop = "#808080";
        let (mut f, pane) = fixture_pane(&scene);
        let pixels = render_at(&mut f, REST);
        let patch = interior(&pixels, &mut f, &pane);
        (patch, pane_glass(&mut f, pane.window))
    };
    let (saturation_first, glass_s) = case("transmit { saturation 0; tint; }");
    let (tint_first, glass_t) = case("transmit { tint; saturation 0; }");

    // The resolved order is the written one.
    let kinds = |glass: &ResolvedGlass| -> Vec<StageKind> {
        glass.chains.transmit.iter().map(|s| s.kind()).collect()
    };
    assert_eq!(kinds(&glass_s), [StageKind::Saturation, StageKind::Tint]);
    assert_eq!(kinds(&glass_t), [StageKind::Tint, StageKind::Saturation]);
    // The generated call sequence follows it.
    assert_eq!(
        transmit_calls(&glass_s),
        ["saturation_colour(", "tint_colour("]
    );
    assert_eq!(
        transmit_calls(&glass_t),
        ["tint_colour(", "saturation_colour("]
    );

    // And so does the picture.
    let spread = |px: &[u8; 3]| px.iter().max().unwrap() - px.iter().min().unwrap();
    for patch in [&saturation_first, &tint_first] {
        let first = patch[0];
        assert!(
            patch
                .iter()
                .all(|px| (0..3).all(|c| px[c].abs_diff(first[c]) <= 1)),
            "the patch is flat: {first:?}"
        );
    }
    let tinted_spread = saturation_first.iter().map(spread).min().unwrap();
    let grey_spread = tint_first.iter().map(spread).max().unwrap();
    assert!(
        tinted_spread >= 40,
        "saturation before the tint leaves the body tinted: {:?}",
        saturation_first[0]
    );
    assert!(
        grey_spread <= 1,
        "saturation after the tint greys the body: {:?}",
        tint_first[0]
    );
}

/// The base of the reload cases: every colour stage, in all three chains.
const EVERY_STAGE: &str = "transmit { saturation 0.4; noise 0.1 type=\"white\"; tint; }\n\
     film { noise 0.1 type=\"fine\"; }\n\
     source { noise 0.1 type=\"fine\" scale=4; }";

fn reload(f: &mut Fixture, scene: &Scene) {
    f.niri_state().reload_config(Ok(config(scene)));
    f.niri_state().refresh_and_flush_clients();
}

/// A render at rest and one under the identity pose, which binds the view variant.
fn render_both(f: &mut Fixture) -> (Vec<u8>, Vec<u8>) {
    take_bound_programs();
    let rest = render_at(f, REST);
    let bound = take_bound_programs();
    assert!(
        !bound.is_empty() && bound.iter().all(|(v, _)| *v == MaterialVariant::Rest),
        "the rest render bound {bound:?}"
    );
    let _pose = PoseHook::set(Some(ViewPose::identity(DVec2::new(0.6, 0.8), 6.)));
    let view = render_at(f, REST);
    let bound = take_bound_programs();
    assert!(
        !bound.is_empty() && bound.iter().all(|(v, _)| *v == MaterialVariant::View),
        "the view render bound {bound:?}"
    );
    (rest, view)
}

/// The idle bound the real-renderer cases run under: a cold compile costs the driver seconds,
/// so they fill four idle programs, not `IDLE_PROGRAMS` (whose bound the cache's own tests
/// hold with a counting compiler).
const IDLE: usize = 4;

fn lower_idle_bound(f: &mut Fixture) {
    f.niri_state()
        .backend
        .with_primary_renderer(|r| material_programs::programs(r).borrow_mut().set_idle(IDLE))
        .unwrap();
}

/// `n` chain texts of distinct shapes, none of them `EVERY_STAGE`'s.
fn other_shapes(n: usize) -> Vec<String> {
    let orders = [
        ["saturation 1", "tint", "noise 0.1 slot=S"],
        ["saturation 1", "noise 0.1 slot=S", "tint"],
        ["tint", "saturation 1", "noise 0.1 slot=S"],
        ["tint", "noise 0.1 slot=S", "saturation 1"],
        ["noise 0.1 slot=S", "saturation 1", "tint"],
        ["noise 0.1 slot=S", "tint", "saturation 1"],
    ];
    let mut shapes = Vec::new();
    for slot in 1..4 {
        for order in orders {
            let stages = order.join("; ").replace('S', &slot.to_string());
            shapes.push(format!("transmit {{ {stages}; }}"));
        }
    }
    assert!(shapes.len() >= n);
    shapes.truncate(n);
    shapes
}

/// Values never compile: a reload that changes only stage values runs on the programs the
/// context already holds, at rest and in view, with the idle set full too. Only a new shape
/// compiles.
#[test]
fn material_chain_program_value_reloads_compile_nothing() {
    let (mut f, _pane) = papered_pane(EVERY_STAGE);
    let mut last = render_both(&mut f);
    let compiled = issued_count();
    assert!(
        compiled > 0,
        "the first configuration compiled its programs"
    );

    let values = [
        ("saturation 0.4", "saturation 0.9"),
        ("noise 0.1 type=\"white\"", "noise 0.3 type=\"white\""),
        ("noise 0.3 type=\"white\"", "noise 0.3 type=\"lightness\""),
        (
            "noise 0.3 type=\"lightness\"",
            "noise 0.3 type=\"lightness\" scale=5",
        ),
        (
            "film { noise 0.1 type=\"fine\"; }",
            "film { noise 0.25 type=\"white\" scale=3; }",
        ),
        (
            "source { noise 0.1 type=\"fine\" scale=4; }",
            "source { noise 0.3 type=\"white\"; }",
        ),
    ];
    let mut chains = EVERY_STAGE.to_owned();
    for (from, to) in values {
        assert!(chains.contains(from), "{from}");
        chains = chains.replace(from, to);
        let finished = finished_count();
        reload(&mut f, &papered(&chains));
        assert!(
            f.niri().pending_reload.is_none(),
            "{to} applied in the same call"
        );
        let now = render_both(&mut f);
        assert_eq!(issued_count(), compiled, "{to} compiled a program");
        assert_eq!(finished_count(), finished, "{to} finished a program");
        assert_ne!(
            diff(&last.0, &now.0),
            (0, 0),
            "{to} changed the rest render"
        );
        assert_ne!(
            diff(&last.1, &now.1),
            (0, 0),
            "{to} changed the view render"
        );
        last = now;
    }

    // A swap of two stages is another shape, and that does compile.
    let swapped = chains
        .replace("saturation 0.9; noise", "noise")
        .replace("scale=5; tint;", "scale=5; saturation 0.9; tint;");
    assert_ne!(swapped, chains);
    reload(&mut f, &papered(&swapped));
    render_both(&mut f);
    assert!(issued_count() > compiled, "a new shape compiles");

    // Fill the idle set: enough other shapes that the context holds its bound.
    lower_idle_bound(&mut f);
    let others = other_shapes(IDLE / 2 + 1);
    for shape in &others {
        reload(&mut f, &papered(shape));
    }
    let held = f
        .niri_state()
        .backend
        .with_primary_renderer(|r| material_programs::programs(r).borrow().len())
        .unwrap();
    assert_eq!(held, 2 + IDLE, "the active pair and a full idle set");
    render_both(&mut f);
    let compiled = issued_count();
    let current = others.last().unwrap();
    reload(
        &mut f,
        &papered(&current.replace("noise 0.1", "noise 0.35")),
    );
    reload(
        &mut f,
        &papered(&current.replace("saturation 1", "saturation 0.2")),
    );
    render_both(&mut f);
    assert_eq!(
        issued_count(),
        compiled,
        "a value reload compiled with the idle set full"
    );
}

/// Every kind of shape draws through its own program, at rest and in view: an upload of a
/// uniform the program did not declare fails the draw, so each case also shows its values and
/// its text agree. The identity pose gives the view variant the rest variant's picture.
#[test]
fn material_chain_program_every_shape_draws_at_rest_and_in_view() {
    let cases = [
        ("no colour stage", "transmit { }"),
        ("saturation alone", "transmit { saturation 0.3; }"),
        ("tint alone", "transmit { tint; }"),
        ("noise alone", "transmit { noise 0.3 type=\"white\"; }"),
        (
            "a noise run split by the tint, and film grain",
            "transmit { noise 0.2; tint; noise 0.2 type=\"white\"; }\n\
             film { noise 0.1 type=\"fine\"; }",
        ),
        ("every stage", EVERY_STAGE),
    ];
    // One compositor, reloaded from shape to shape, so the pictures compare.
    let (mut f, _pane) = papered_pane(cases[0].1);
    let mut renders = Vec::new();
    for (name, chains) in cases {
        reload(&mut f, &papered(chains));
        let (rest, view) = render_both(&mut f);
        assert_eq!(diff(&rest, &view), (0, 0), "{name}: view at the identity");
        renders.push((name, rest));
    }
    // No two of these shapes draw the same picture.
    for (i, (a_name, a)) in renders.iter().enumerate() {
        for (b_name, b) in &renders[i + 1..] {
            assert_ne!(diff(a, b), (0, 0), "{a_name} and {b_name}");
        }
    }
}

/// A renderer created after a reload prepares the configuration current then, not the one
/// the compositor started with.
#[test]
fn material_chain_program_a_late_renderer_prepares_the_reloaded_shape() {
    let started = tinted("transmit { saturation 0.3; tint; }");
    let reloaded = tinted("transmit { tint; saturation 0.3; }");
    let mut f = Fixture::with_config(config(&started));
    f.niri_state().reload_config(Ok(config(&reloaded)));
    assert_eq!(issued_count(), 0, "no renderer, no program");
    f.niri_state().backend.headless().add_renderer().unwrap();
    f.add_output(1, (OUT_W, OUT_H));

    let shape = |scene: &Scene| {
        let glass = config(scene).materials[0].resolve().glass;
        shape_of(&glass)
    };
    let (has_started, has_reloaded) = f
        .niri_state()
        .backend
        .with_primary_renderer(|r| {
            let programs = material_programs::programs(r);
            let programs = programs.borrow();
            (
                programs.has(&shape(&started)),
                programs.has(&shape(&reloaded)),
            )
        })
        .unwrap();
    assert!(has_reloaded, "the reloaded shape is ready");
    assert!(!has_started, "the replaced shape was never compiled");

    let client = f.add_client();
    super::frozen_clock::open(&mut f, client, (640, 480), CLEAR);
    f.niri_state().update_keyboard_focus();
    f.niri().refresh_window_rules();
    let compiled = issued_count();
    render_both(&mut f);
    assert_eq!(issued_count(), compiled, "the draw compiled nothing");
}

/// A legal shape that fails to compile rejects the whole reload: the running configuration
/// and its picture stay, a value-only reload still applies (it compiles nothing), and the
/// same candidate applies once the compiler works.
#[test]
fn material_chain_program_a_failed_compile_rejects_the_reload() {
    struct Broken;
    impl Drop for Broken {
        fn drop(&mut self) {
            break_compiles(false);
        }
    }

    let running = tinted("transmit { saturation 0.3; tint; }");
    let candidate = tinted("transmit { tint; saturation 0.3; }");
    let (mut f, pane) = fixture_pane(&running);
    let before = render_both(&mut f);
    let kinds = |f: &mut Fixture| -> Vec<StageKind> {
        pane_glass(f, pane.window)
            .chains
            .transmit
            .iter()
            .map(|s| s.kind())
            .collect()
    };

    {
        break_compiles(true);
        let _broken = Broken;
        let compiled = issued_count();
        reload(&mut f, &candidate);
        assert!(issued_count() > compiled, "the candidate's shape was tried");
        assert_eq!(kinds(&mut f), [StageKind::Saturation, StageKind::Tint]);
        let after = render_both(&mut f);
        assert_eq!(diff(&before.0, &after.0), (0, 0), "the rest render stayed");
        assert_eq!(diff(&before.1, &after.1), (0, 0), "the view render stayed");

        // The running shape with another value needs no compiler.
        let compiled = issued_count();
        reload(&mut f, &tinted("transmit { saturation 0.9; tint; }"));
        assert_eq!(issued_count(), compiled);
        let revalued = render_both(&mut f);
        assert_ne!(diff(&before.0, &revalued.0), (0, 0), "the value applied");
    }

    reload(&mut f, &candidate);
    assert_eq!(kinds(&mut f), [StageKind::Tint, StageKind::Saturation]);
    let applied = render_both(&mut f);
    assert_ne!(diff(&before.0, &applied.0), (0, 0), "the candidate applied");
}

/// A program an element still holds outlives its eviction from the cache: the GL program is
/// deleted only after the last holder lets go, through the context's retire queue.
#[test]
fn material_chain_program_a_held_program_survives_eviction_on_the_renderer() {
    let first = "transmit { saturation 0.3; tint; }";
    let (mut f, pane) = fixture_pane(&tinted(first));
    take_bound_programs();
    render_at(&mut f, REST);
    let held: Vec<ShaderProgram> = take_bound_programs()
        .into_iter()
        .map(|(_, program)| program)
        .collect();
    let (normal, debug) = held[0].handles();
    let shape = shape_of(&pane_glass(&mut f, pane.window));

    // Enough other shapes to push the first out of the idle set.
    lower_idle_bound(&mut f);
    for shape in other_shapes(IDLE / 2 + 1) {
        reload(&mut f, &tinted(&shape));
    }
    let live = |f: &mut Fixture, handle: u32| {
        f.niri_state()
            .backend
            .with_primary_renderer(|r| {
                r.with_context(|gl| unsafe { gl.IsProgram(handle) != 0 })
                    .unwrap()
            })
            .unwrap()
    };
    let (cached, pending) = f
        .niri_state()
        .backend
        .with_primary_renderer(|r| {
            (
                material_programs::programs(r).borrow().has(&shape),
                RetireQueue::of(r).pending(),
            )
        })
        .unwrap();
    assert!(!cached, "the first shape left the cache");
    assert!(!pending.contains(&normal) && !pending.contains(&debug));
    assert!(
        live(&mut f, normal) && live(&mut f, debug),
        "held, so alive"
    );

    drop(held);
    let pending = f
        .niri_state()
        .backend
        .with_primary_renderer(|r| RetireQueue::of(r).pending())
        .unwrap();
    assert!(
        pending.contains(&normal) && pending.contains(&debug),
        "the last holder queued both links: {pending:?}"
    );
    // The next reload drains the queue.
    reload(&mut f, &tinted(first));
    // A deleted program lingers while it is the context's current one: draw with another.
    render_at(&mut f, REST);
    assert!(!live(&mut f, normal) && !live(&mut f, debug), "deleted");
}

/// Puts the compiler hooks back when a case ends, however it ends.
struct ResetHooks;

impl Drop for ResetHooks {
    fn drop(&mut self) {
        break_compiles(false);
        break_debug_links(false);
        break_view_programs(false);
        stall_completion(0);
    }
}

fn transmit_kinds(f: &mut Fixture, pane: &super::view_tilt::Pane) -> Vec<StageKind> {
    pane_glass(f, pane.window)
        .chains
        .transmit
        .iter()
        .map(|s| s.kind())
        .collect()
}

/// The pairs the context's current configuration needs, and whether it holds `shape`.
fn prepared(f: &mut Fixture, shape: &Rc<MaterialShape>) -> (HashSet<ProgramKey>, bool) {
    f.niri_state()
        .backend
        .with_primary_renderer(|r| {
            let programs = material_programs::programs(r);
            let programs = programs.borrow();
            (programs.active().clone(), programs.has(shape))
        })
        .unwrap()
}

fn scene_shape(scene: &Scene) -> Rc<MaterialShape> {
    shape_of(&config(scene).materials[0].resolve().glass)
}

/// A reload whose programs the driver is still compiling is held: the running configuration,
/// its programs and its picture stay in force, no draw compiles or finishes anything, and the
/// candidate applies whole when its last program is finished, one program per pass.
#[test]
fn material_chain_program_a_held_reload_applies_when_its_last_program_finishes() {
    let running = tinted("transmit { saturation 0.3; tint; }");
    let candidate = tinted("transmit { tint; saturation 0.3; }");
    let (mut f, pane) = fixture_pane(&running);
    let _reset = ResetHooks;
    let before = render_at(&mut f, REST);
    let candidate_shape = scene_shape(&candidate);
    let (running_set, _) = prepared(&mut f, &candidate_shape);

    // The driver is not done at the reload, nor at the next two polls.
    stall_completion(3);
    let (issued, finished) = (issued_count(), finished_count());
    reload(&mut f, &candidate);
    assert_eq!(issued_count(), issued + 2, "the rest and the view program");

    let held = |f: &mut Fixture| {
        assert!(f.niri().pending_reload.is_some());
        assert_eq!(
            transmit_kinds(f, &pane),
            [StageKind::Saturation, StageKind::Tint]
        );
        assert_eq!(prepared(f, &candidate_shape), (running_set.clone(), false));
        let now = render_at(f, REST);
        assert_eq!(diff(&before, &now), (0, 0), "the running picture stays");
    };
    held(&mut f);
    for _ in 0..2 {
        let next = f.niri_state().poll_pending_reload();
        assert!(matches!(next, TimeoutAction::ToDuration(wait) if !wait.is_zero()));
        held(&mut f);
    }
    assert_eq!(
        finished_count(),
        finished,
        "nothing is waited for while the driver compiles"
    );

    // Compiled: one program is finished per pass, and the last one applies the candidate.
    let next = f.niri_state().poll_pending_reload();
    assert!(matches!(next, TimeoutAction::ToDuration(wait) if wait.is_zero()));
    assert_eq!(finished_count(), finished + 1);
    held(&mut f);
    let next = f.niri_state().poll_pending_reload();
    assert!(matches!(next, TimeoutAction::Drop));
    assert!(f.niri().pending_reload.is_none());
    f.niri_state().refresh_and_flush_clients();
    assert_eq!(
        transmit_kinds(&mut f, &pane),
        [StageKind::Tint, StageKind::Saturation]
    );
    let (active, has_candidate) = prepared(&mut f, &candidate_shape);
    assert!(has_candidate);
    assert!(active.iter().all(|(shape, _)| *shape == candidate_shape));
    let after = render_at(&mut f, REST);
    assert_ne!(diff(&before, &after), (0, 0), "the candidate applied");
    assert_eq!(
        (issued_count(), finished_count()),
        (issued + 2, finished + 2),
        "no draw issued or finished a program"
    );
    // Nothing is left to poll.
    assert!(matches!(
        f.niri_state().poll_pending_reload(),
        TimeoutAction::Drop
    ));
}

/// A reload that arrives while another is held replaces it and is the one applied; a failed
/// parse that arrives meanwhile cancels the held one.
#[test]
fn material_chain_program_a_newer_reload_replaces_a_held_one_and_a_failed_parse_cancels_it() {
    let running = tinted("transmit { saturation 0.3; tint; }");
    let first = tinted("transmit { tint; saturation 0.3; }");
    let second = tinted("transmit { tint; }");
    let (mut f, pane) = fixture_pane(&running);
    let _reset = ResetHooks;
    let first_shape = scene_shape(&first);
    let settle = |f: &mut Fixture| {
        stall_completion(0);
        for _ in 0..4 {
            if matches!(f.niri_state().poll_pending_reload(), TimeoutAction::Drop) {
                break;
            }
        }
        assert!(f.niri().pending_reload.is_none());
        f.niri_state().refresh_and_flush_clients();
    };

    stall_completion(usize::MAX);
    reload(&mut f, &first);
    assert!(f.niri().pending_reload.is_some());
    let issued = issued_count();
    reload(&mut f, &second);
    assert!(f.niri().pending_reload.is_some());
    assert_eq!(issued_count(), issued + 2, "the newer candidate's programs");
    settle(&mut f);
    assert_eq!(transmit_kinds(&mut f, &pane), [StageKind::Tint]);
    assert!(
        !prepared(&mut f, &first_shape).1,
        "the replaced candidate's programs never arrived"
    );

    // A failed parse cancels a held reload, and shows as any failed parse does.
    stall_completion(usize::MAX);
    reload(&mut f, &first);
    assert!(f.niri().pending_reload.is_some());
    f.niri_state().reload_config(Err(()));
    assert!(f.niri().pending_reload.is_none());
    settle(&mut f);
    assert_eq!(transmit_kinds(&mut f, &pane), [StageKind::Tint]);
    assert!(!prepared(&mut f, &first_shape).1);
}

/// The `ConfigLoaded` results an event stream client received since the last call.
fn config_loads(events: &async_channel::Receiver<niri_ipc::Event>) -> Vec<bool> {
    let mut loads = Vec::new();
    while let Ok(event) = events.try_recv() {
        if let niri_ipc::Event::ConfigLoaded { failed } = event {
            loads.push(failed);
        }
    }
    loads
}

/// What a client connecting now is told of the last load: whether it failed.
fn replayed_config_load(f: &mut Fixture) -> Vec<bool> {
    let replay = f.niri().ipc_server.as_ref().unwrap().replay();
    replay
        .into_iter()
        .filter_map(|event| match event {
            niri_ipc::Event::ConfigLoaded { failed } => Some(failed),
            _ => None,
        })
        .collect()
}

/// The event stream tells of a reload when its outcome is known. A held candidate is
/// announced when it applies or is refused, never while the running configuration is still
/// in force; a replaced candidate is not announced; and a client connecting later is told
/// the last outcome.
#[test]
fn material_chain_program_reload_outcome_reaches_the_event_stream_when_it_is_known() {
    let running = tinted("transmit { saturation 0.3; tint; }");
    let first = tinted("transmit { tint; saturation 0.3; }");
    let second = tinted("transmit { tint; }");
    let third = tinted("transmit { saturation 0.3; }");
    let (mut f, pane) = fixture_pane(&running);
    let _reset = ResetHooks;
    let (events, _connected) = f.niri().ipc_server.as_ref().unwrap().subscribe();
    const NONE: [bool; 0] = [];
    let settle = |f: &mut Fixture| {
        stall_completion(0);
        for _ in 0..4 {
            if matches!(f.niri_state().poll_pending_reload(), TimeoutAction::Drop) {
                break;
            }
        }
        assert!(f.niri().pending_reload.is_none());
        f.niri_state().refresh_and_flush_clients();
    };

    // No program is missing: applied and announced in the reload's own call.
    reload(&mut f, &running);
    assert!(f.niri().pending_reload.is_none());
    assert_eq!(config_loads(&events), [false]);

    // Held, then replaced, then applied: one success, when the newer candidate applies.
    stall_completion(usize::MAX);
    reload(&mut f, &first);
    assert!(f.niri().pending_reload.is_some());
    assert_eq!(
        config_loads(&events),
        NONE,
        "the running configuration is in force"
    );
    reload(&mut f, &second);
    assert!(f.niri().pending_reload.is_some());
    assert_eq!(config_loads(&events), NONE, "the replaced candidate");
    settle(&mut f);
    assert_eq!(transmit_kinds(&mut f, &pane), [StageKind::Tint]);
    assert_eq!(config_loads(&events), [false]);
    assert_eq!(replayed_config_load(&mut f), [false]);

    // A failed parse cancels a held reload: one failure, the cancelled candidate unsaid.
    stall_completion(usize::MAX);
    reload(&mut f, &first);
    assert!(f.niri().pending_reload.is_some());
    f.niri_state().reload_config(Err(()));
    assert_eq!(config_loads(&events), [true]);
    settle(&mut f);
    assert_eq!(config_loads(&events), NONE);
    assert_eq!(replayed_config_load(&mut f), [true]);

    // A program that fails when the held candidate is finished: nothing while it is held,
    // then the failure.
    break_compiles(true);
    stall_completion(2);
    reload(&mut f, &first);
    break_compiles(false);
    assert!(f.niri().pending_reload.is_some());
    assert_eq!(config_loads(&events), NONE);
    while !matches!(f.niri_state().poll_pending_reload(), TimeoutAction::Drop) {}
    assert_eq!(config_loads(&events), [true]);
    assert_eq!(transmit_kinds(&mut f, &pane), [StageKind::Tint]);

    // A program that fails in the reload's own call.
    break_compiles(true);
    reload(&mut f, &third);
    break_compiles(false);
    assert!(f.niri().pending_reload.is_none());
    assert_eq!(config_loads(&events), [true]);
    assert_eq!(replayed_config_load(&mut f), [true]);

    // Held and applied.
    stall_completion(2);
    reload(&mut f, &first);
    assert!(f.niri().pending_reload.is_some());
    assert_eq!(config_loads(&events), NONE);
    assert_eq!(
        replayed_config_load(&mut f),
        [true],
        "the last known outcome"
    );
    settle(&mut f);
    assert_eq!(
        transmit_kinds(&mut f, &pane),
        [StageKind::Tint, StageKind::Saturation]
    );
    assert_eq!(config_loads(&events), [false]);
    assert_eq!(replayed_config_load(&mut f), [false]);
}

/// A held reload one of whose programs fails when it is finished is rejected: the running
/// configuration and its programs stay, and nothing of the candidate is kept.
#[test]
fn material_chain_program_a_held_reload_whose_program_fails_is_rejected() {
    let running = tinted("transmit { saturation 0.3; tint; }");
    let candidate = tinted("transmit { tint; saturation 0.3; }");
    let (mut f, pane) = fixture_pane(&running);
    let _reset = ResetHooks;
    let before = render_at(&mut f, REST);
    let candidate_shape = scene_shape(&candidate);
    let (running_set, _) = prepared(&mut f, &candidate_shape);

    break_compiles(true);
    stall_completion(2);
    reload(&mut f, &candidate);
    break_compiles(false);
    assert!(
        f.niri().pending_reload.is_some(),
        "issuing reads no status, so the failure is not known yet"
    );
    let next = f.niri_state().poll_pending_reload();
    assert!(matches!(next, TimeoutAction::ToDuration(wait) if !wait.is_zero()));
    let next = f.niri_state().poll_pending_reload();
    assert!(matches!(next, TimeoutAction::Drop), "the finish failed");
    assert!(f.niri().pending_reload.is_none());
    f.niri_state().refresh_and_flush_clients();

    assert_eq!(
        transmit_kinds(&mut f, &pane),
        [StageKind::Saturation, StageKind::Tint]
    );
    assert_eq!(prepared(&mut f, &candidate_shape), (running_set, false));
    let after = render_at(&mut f, REST);
    assert_eq!(diff(&before, &after), (0, 0), "the running picture stays");
}

/// The view program fails at its finish after the rest program finished, the candidate
/// still held: the running configuration and its programs stay together, nothing of the
/// candidate is kept, and a newer reload that arrives between the two finishes is the one
/// applied.
#[test]
fn material_chain_program_a_held_reload_whose_view_program_fails_after_the_rest_finished() {
    let running = tinted("transmit { saturation 0.3; tint; }");
    let candidate = tinted("transmit { tint; saturation 0.3; }");
    let newer = tinted("transmit { tint; }");
    let (mut f, pane) = fixture_pane(&running);
    let _reset = ResetHooks;
    let before = render_at(&mut f, REST);
    let candidate_shape = scene_shape(&candidate);
    let (running_set, _) = prepared(&mut f, &candidate_shape);
    // Holds the candidate and finishes its rest program, leaving the view program.
    let hold_past_the_rest_program = |f: &mut Fixture| {
        break_view_programs(true);
        stall_completion(1);
        let finished = finished_count();
        reload(f, &candidate);
        break_view_programs(false);
        let next = f.niri_state().poll_pending_reload();
        assert!(matches!(next, TimeoutAction::ToDuration(wait) if wait.is_zero()));
        assert_eq!(finished_count(), finished + 1, "the rest program finished");
        assert!(f.niri().pending_reload.is_some());
        assert_eq!(
            transmit_kinds(f, &pane),
            [StageKind::Saturation, StageKind::Tint]
        );
        assert_eq!(prepared(f, &candidate_shape), (running_set.clone(), false));
    };

    hold_past_the_rest_program(&mut f);
    let next = f.niri_state().poll_pending_reload();
    assert!(
        matches!(next, TimeoutAction::Drop),
        "the view finish failed"
    );
    assert!(f.niri().pending_reload.is_none());
    f.niri_state().refresh_and_flush_clients();
    assert_eq!(
        transmit_kinds(&mut f, &pane),
        [StageKind::Saturation, StageKind::Tint]
    );
    assert_eq!(
        prepared(&mut f, &candidate_shape),
        (running_set.clone(), false),
        "the finished rest program went with the candidate"
    );
    let after = render_at(&mut f, REST);
    assert_eq!(diff(&before, &after), (0, 0), "the running picture stays");

    // The same candidate again; a newer reload arrives before its view program is read.
    hold_past_the_rest_program(&mut f);
    reload(&mut f, &newer);
    assert!(
        f.niri().pending_reload.is_none(),
        "the newer one applied in its call"
    );
    assert_eq!(transmit_kinds(&mut f, &pane), [StageKind::Tint]);
    assert!(!prepared(&mut f, &candidate_shape).1);
    assert!(matches!(
        f.niri_state().poll_pending_reload(),
        TimeoutAction::Drop
    ));
    assert_eq!(transmit_kinds(&mut f, &pane), [StageKind::Tint]);
}

/// A debug link is finished when debug flags first draw with its program. One that fails
/// then is reported once, and its program draws with its normal link from then on.
#[test]
fn material_chain_program_a_debug_link_that_fails_at_first_use_draws_with_the_normal_link() {
    use smithay::backend::renderer::{DebugFlags, Renderer as _};

    let (mut f, _pane) = fixture_pane(&tinted("transmit { saturation 0.3; tint; }"));
    let _reset = ResetHooks;
    let debug_flags = |f: &mut Fixture, flags: DebugFlags| {
        f.niri_state()
            .backend
            .with_primary_renderer(|r| r.set_debug_flags(flags))
            .unwrap();
    };
    let drawn = |f: &mut Fixture| -> Vec<ShaderProgram> {
        take_bound_programs();
        render_at(f, REST);
        let programs: Vec<_> = take_bound_programs().into_iter().map(|(_, p)| p).collect();
        assert!(!programs.is_empty());
        programs
    };

    // A sound debug link: finished at its first draw, with no fault.
    let faults = debug_faults();
    debug_flags(&mut f, DebugFlags::TINT);
    let sound = drawn(&mut f);
    assert!(sound.iter().all(|program| program.handles().1 != 0));
    assert_eq!(debug_faults(), faults);

    // A shape whose debug link is broken prepares and draws like any other.
    debug_flags(&mut f, DebugFlags::empty());
    break_debug_links(true);
    reload(&mut f, &tinted("transmit { tint; saturation 0.3; }"));
    break_debug_links(false);
    assert!(f.niri().pending_reload.is_none());
    let plain = drawn(&mut f);
    assert_ne!(plain[0], sound[0], "the reloaded shape's program");
    let (_, debug_link) = plain[0].handles();
    assert_ne!(debug_link, 0);
    assert_eq!(debug_faults(), faults);

    // Debug flags find the fault, once, and the same program keeps drawing.
    debug_flags(&mut f, DebugFlags::TINT);
    let first = drawn(&mut f);
    assert_eq!(first, plain);
    assert_eq!(debug_faults(), faults + 1);
    assert_eq!(first[0].handles().1, 0, "the failed link is let go");
    let retired = f
        .niri_state()
        .backend
        .with_primary_renderer(|r| RetireQueue::of(r).pending())
        .unwrap();
    assert!(
        retired.contains(&debug_link),
        "on its own context: {retired:?}"
    );
    assert_eq!(drawn(&mut f), plain);
    assert_eq!(debug_faults(), faults + 1, "reported once");
}
