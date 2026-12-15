//! Frozen RGBA controls for checkpoint-to-checkpoint material shader comparisons.

use std::path::Path;
use std::time::Duration;

use glam::DVec2;
use niri_ipc::{ImpulseKind, SignalLevel, SignalMotion};

use super::ring_pair::{render_at, set_time};
use super::view_tilt::{
    fixture_pane, gain, renders, set_nodes, PoseHook, Scene, SpillHook, GAIN, REST, STOCK,
};
use crate::render_helpers::material::view::{hooks, ViewPose};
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
            "saturation 0.4",
            "iridescence 0.6",
            // The optic timeline starts at process time, independently of the frame clock.
            "aurora 0.6 { drift-hz 0; }",
            "distortion 0.8 scale=1",
            "anisotropic-blur 0.6",
            "jelly-ripple 0.4",
        ],
    );
    let mut scene = Scene::new(
        &format!(
            "{glass}\nnoise 0.1 type=\"fine\" site=\"backdrop\" scale=4\nnoise 0.1 type=\"lightness\" scale=6"
        ),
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
    set_time(&mut f, GAIN);
    gain(&mut f);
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

    let one_layer = Scene::new(r#"noise 0.2 type="lightness""#, "");
    hooks::reset_jelly_seed();
    let single = renders(&one_layer, None, &[REST]).pop().unwrap();
    assert!(
        rest != single,
        "a lone glass noise layer must affect the render"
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
    // only the backdrop layer must make it through to the composite.
    let mut no_source = active_scene.clone();
    no_source.glass = no_source
        .glass
        .lines()
        .filter(|line| !line.contains("site=\"backdrop\""))
        .collect::<Vec<_>>()
        .join("\n");
    let ungrained = render_active(&no_source, None, false);
    assert!(
        rest_active != ungrained,
        "source grain must affect the render"
    );
}
