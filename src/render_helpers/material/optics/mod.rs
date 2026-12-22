//! Optics: the self-contained stages of the glass pipeline, renderer side.
//!
//! `OPTICS` registers the public optics and their timed uniform values: an
//! inventory, not an order. The colour stages among them (`saturation`,
//! `noise`, `tint`) run in the order a material's chains give, and a program
//! carries only the ones its shape uses; the others sit at fixed places in the
//! skeleton. `FIXED_STAGES` adds shader source and exclusively owned static
//! uniforms. The fixed stages have no independent redraw deadlines.
//! Stages: `docs/materials/render-pipeline.md`.

use std::time::Duration;

use niri_config::material::chains::StageKind;
use niri_config::signal::SignalMotionPolicy;
use niri_config::{Blur, ResolvedGlass};
use smithay::backend::renderer::gles::{Uniform, UniformName, UniformType};

use crate::activity::OpticTime;
use crate::render_helpers::shaders::material_programs::MaterialShape;

pub mod edge_highlight;
pub mod iridescence;
pub mod noise;
pub mod reflection;
pub mod saturation;
pub mod tint;

/// One pipeline stage. Implemented on a marker type per optic; the resolved
/// configuration arrives as `ResolvedGlass`, which owns every optic's state.
pub trait Optic {
    /// The registry name; matches `niri_config::material::optics::ORDER`. A
    /// hyphenated name keeps its hyphen here, in `ORDER` and in the KDL node, and
    /// becomes underscores in file, module, hook and uniform names.
    const NAME: &'static str;
    /// The optic's GLSL: its `uniform` declarations and `<NAME>_<hook>`
    /// functions.
    const GLSL: &'static str;
    /// The uniforms the GLSL declares, in declaration order.
    const UNIFORMS: &'static [(&'static str, UniformType)];
    /// The colour stage this optic is, when it is one: a program carries its
    /// GLSL and uniforms only when the program's shape uses that stage.
    const COLOUR: Option<StageKind> = None;
    /// This frame's uniforms, one per entry of `UNIFORMS`, in the same order.
    fn values(glass: &ResolvedGlass, ctx: &OpticFrame<'_>) -> Vec<Uniform<'static>>;
    /// The next instant `values` changes with no config change, as a logical
    /// instant on the shared optic timeline (`ctx.logical_now`'s domain), not
    /// a real scheduler time: the module-level `next_change` maps it. `None` for a
    /// static optic.
    fn next_change(_glass: &ResolvedGlass, _ctx: &OpticFrame<'_>) -> Option<Duration> {
        None
    }
}

/// What an optic may depend on beyond its own configuration.
#[derive(Debug, Clone, Copy)]
pub struct OpticFrame<'a> {
    /// Shared optic timeline sample.
    pub logical_now: Duration,
    pub motion: SignalMotionPolicy,
    pub animations_off: bool,
    /// Effective: configured and the global `blur` block is not off.
    pub backdrop_blur: bool,
    /// The global block, for the inherit-or-neutral rule.
    pub blur: &'a Blur,
    /// The window's jelly seed, component 0: per-window variation.
    pub seed: f32,
}

pub struct OpticEntry {
    pub name: &'static str,
    pub glsl: &'static str,
    pub uniforms: &'static [(&'static str, UniformType)],
    pub colour: Option<StageKind>,
    pub values: fn(&ResolvedGlass, &OpticFrame<'_>) -> Vec<Uniform<'static>>,
    pub next_change: fn(&ResolvedGlass, &OpticFrame<'_>) -> Option<Duration>,
}

impl OpticEntry {
    pub const fn of<O: Optic>() -> Self {
        Self {
            name: O::NAME,
            glsl: O::GLSL,
            uniforms: O::UNIFORMS,
            colour: O::COLOUR,
            values: O::values,
            next_change: O::next_change,
        }
    }

    /// Whether a program of `shape` carries this optic: every optic that is
    /// not a colour stage, and the colour stages the shape uses.
    pub fn in_shape(&self, shape: &MaterialShape) -> bool {
        self.colour.is_none_or(|kind| shape.uses(kind))
    }
}

/// The optics, in `niri_config::material::optics::ORDER`.
pub static OPTICS: &[OpticEntry] = &[
    OpticEntry::of::<saturation::SaturationOptic>(),
    OpticEntry::of::<noise::NoiseOptic>(),
    OpticEntry::of::<tint::TintOptic>(),
    OpticEntry::of::<reflection::ReflectionOptic>(),
    OpticEntry::of::<edge_highlight::EdgeHighlightOptic>(),
    OpticEntry::of::<iridescence::IridescenceOptic>(),
];

/// Fixed stages join shader assembly and upload without entering v1 optic metadata.
pub(crate) struct FixedStage {
    pub(crate) name: &'static str,
    pub(crate) glsl: &'static str,
    uniforms: &'static [FixedUniform],
}

struct FixedUniform {
    name: &'static str,
    value: fn(&ResolvedGlass) -> f32,
}

pub(crate) static FIXED_STAGES: &[FixedStage] = &[
    FixedStage {
        name: "distortion",
        glsl: include_str!("../../shaders/material/distortion.frag"),
        uniforms: &[FixedUniform {
            name: "mat_distortion_scale",
            value: |g| g.distortion_scale as f32,
        }],
    },
    FixedStage {
        name: "ripple",
        glsl: include_str!("../../shaders/material/ripple.frag"),
        uniforms: &[],
    },
    FixedStage {
        name: "backdrop-taps",
        glsl: include_str!("../../shaders/material/backdrop_taps.frag"),
        uniforms: &[FixedUniform {
            name: "mat_anisotropic_blur",
            value: |g| g.anisotropic_blur as f32,
        }],
    },
    FixedStage {
        name: "ring",
        glsl: include_str!("../../shaders/material/ring.frag"),
        uniforms: &[FixedUniform {
            name: "mat_scatter",
            value: |g| super::scatter(g.roughness, g.ior),
        }],
    },
    FixedStage {
        name: "glint",
        glsl: include_str!("../../shaders/material/glint.frag"),
        uniforms: &[],
    },
    FixedStage {
        name: "sweeps",
        glsl: include_str!("../../shaders/material/sweeps.frag"),
        uniforms: &[],
    },
    FixedStage {
        name: "attention-light",
        glsl: include_str!("../../shaders/material/attention_light.frag"),
        uniforms: &[],
    },
];

pub(crate) fn fixed_uniform_names() -> impl Iterator<Item = UniformName<'static>> {
    FIXED_STAGES.iter().flat_map(|stage| {
        stage
            .uniforms
            .iter()
            .map(|uniform| UniformName::new(uniform.name, UniformType::_1f))
    })
}

pub(crate) fn fixed_uniform_values(
    glass: &ResolvedGlass,
) -> impl Iterator<Item = Uniform<'static>> + '_ {
    FIXED_STAGES.iter().flat_map(move |stage| {
        stage
            .uniforms
            .iter()
            .map(move |uniform| Uniform::new(uniform.name, (uniform.value)(glass)))
    })
}

/// The uniform names of the optics a program of `shape` carries, in `OPTICS`
/// order.
pub fn uniform_names(shape: &MaterialShape) -> Vec<UniformName<'static>> {
    OPTICS
        .iter()
        .filter(|entry| entry.in_shape(shape))
        .flat_map(|entry| {
            entry
                .uniforms
                .iter()
                .map(|(name, ty)| UniformName::new(*name, *ty))
        })
        .collect()
}

/// This frame's uniform values for the optics a program of `shape` carries,
/// in `OPTICS` order: exactly the uniforms `uniform_names` declares.
pub fn values(
    glass: &ResolvedGlass,
    ctx: &OpticFrame<'_>,
    shape: &MaterialShape,
) -> Vec<Uniform<'static>> {
    OPTICS
        .iter()
        .filter(|entry| entry.in_shape(shape))
        .flat_map(|entry| (entry.values)(glass, ctx))
        .collect()
}

/// The earliest logical instant any optic in `entries` changes on its own.
fn next_logical_change_from(
    entries: &[OpticEntry],
    glass: &ResolvedGlass,
    ctx: &OpticFrame<'_>,
) -> Option<Duration> {
    entries
        .iter()
        .filter_map(|entry| (entry.next_change)(glass, ctx))
        .min()
}

/// The earliest logical instant any optic changes on its own.
pub(crate) fn next_logical_change(glass: &ResolvedGlass, ctx: &OpticFrame<'_>) -> Option<Duration> {
    next_logical_change_from(OPTICS, glass, ctx)
}

/// Map the earliest logical change among `entries` to the real scheduler clock.
fn next_change_from(
    entries: &[OpticEntry],
    glass: &ResolvedGlass,
    frame: &OpticFrame<'_>,
    time: &OpticTime,
) -> Option<Duration> {
    debug_assert_eq!(
        frame.logical_now, time.logical_now,
        "optic frame and timeline samples must match",
    );
    if !time.running {
        return None;
    }
    next_logical_change_from(entries, glass, frame)
        .map(|boundary| time.real_anchor + (boundary - time.logical_anchor))
}

/// Map the earliest logical change to the real scheduler clock.
pub(crate) fn next_change(
    glass: &ResolvedGlass,
    frame: &OpticFrame<'_>,
    time: &OpticTime,
) -> Option<Duration> {
    next_change_from(OPTICS, glass, frame, time)
}

#[cfg(test)]
mod tests {
    use niri_config::ResolvedIridescence;

    use super::*;
    use crate::animation::Clock;
    use crate::render_helpers::material::test_chains;
    use crate::render_helpers::signal::{drift_rate, next_boundary_on, phase_on};

    const TEST_PERIOD: Duration = Duration::from_secs(600);

    /// Synthetic timed optic used only in unit tests to verify the shared
    /// optic-timeline scheduling and hold/resume contract. Reads `iridescence`
    /// as strength (> 0 lit) and `light_ior` as bucket rate in Hz.
    struct TestTimedOptic;

    impl TestTimedOptic {
        fn rate(glass: &ResolvedGlass, ctx: &OpticFrame<'_>) -> f64 {
            if glass.iridescence.amount <= 0. {
                return 0.;
            }
            drift_rate(glass.light_ior, ctx.motion, ctx.animations_off)
        }
    }

    impl Optic for TestTimedOptic {
        const NAME: &'static str = "test-timed";
        const GLSL: &'static str = "";
        const UNIFORMS: &'static [(&'static str, UniformType)] =
            &[("mat_test_phase", UniformType::_1f)];

        fn values(glass: &ResolvedGlass, ctx: &OpticFrame<'_>) -> Vec<Uniform<'static>> {
            vec![Uniform::new(
                "mat_test_phase",
                phase_on(
                    TEST_PERIOD,
                    Self::rate(glass, ctx),
                    ctx.logical_now,
                    ctx.seed,
                ),
            )]
        }

        fn next_change(glass: &ResolvedGlass, ctx: &OpticFrame<'_>) -> Option<Duration> {
            next_boundary_on(TEST_PERIOD, Self::rate(glass, ctx), ctx.logical_now)
        }
    }

    static TEST_OPTICS: &[OpticEntry] = &[OpticEntry::of::<TestTimedOptic>()];

    fn test_values(glass: &ResolvedGlass, ctx: &OpticFrame<'_>) -> Vec<Uniform<'static>> {
        let mut out = super::values(glass, ctx, &MaterialShape::from_chains(&glass.chains));
        out.extend(TestTimedOptic::values(glass, ctx));
        out
    }

    #[test]
    fn optic_settling_translates_deadline_and_suppresses_it_while_paused() {
        let clock = Clock::with_time(Duration::ZERO);
        let blur = Blur::default();
        let glass = ResolvedGlass {
            iridescence: ResolvedIridescence { amount: 0.5 },
            light_ior: 4.,
            ..Default::default()
        };
        clock.set_optic_active(false, Duration::from_millis(100));
        clock.set_optic_active(true, Duration::from_secs(10));
        let time = clock.optic_time(Duration::from_secs(10));
        let frame = OpticFrame {
            logical_now: time.logical_now,
            motion: SignalMotionPolicy::Full,
            animations_off: false,
            backdrop_blur: false,
            blur: &blur,
            seed: 0.37,
        };
        assert_eq!(
            next_logical_change_from(TEST_OPTICS, &glass, &frame),
            Some(Duration::from_millis(250))
        );
        assert_eq!(
            next_change_from(TEST_OPTICS, &glass, &frame, &time),
            Some(Duration::from_millis(10_150))
        );
        clock.set_optic_active(false, Duration::from_secs(10));
        let paused = clock.optic_time(Duration::from_secs(20));
        assert_eq!(
            next_logical_change_from(TEST_OPTICS, &glass, &frame),
            Some(Duration::from_millis(250))
        );
        assert_eq!(next_change_from(TEST_OPTICS, &glass, &frame, &paused), None);
        // Shipped static optics schedule nothing.
        assert_eq!(next_logical_change(&glass, &frame), None);
        assert_eq!(next_change(&glass, &frame, &time), None);
    }

    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(expected = "optic frame and timeline samples must match")]
    fn optic_settling_rejects_mismatched_samples() {
        let clock = Clock::with_time(Duration::ZERO);
        let time = clock.optic_time(Duration::from_secs(1));
        let blur = Blur::default();
        let frame = OpticFrame {
            logical_now: Duration::ZERO,
            motion: SignalMotionPolicy::Full,
            animations_off: false,
            backdrop_blur: false,
            blur: &blur,
            seed: 0.,
        };
        next_change(&ResolvedGlass::default(), &frame, &time);
    }

    #[test]
    fn optic_settling_holds_every_uniform_and_uses_future_boundaries() {
        let clock = Clock::with_time(Duration::ZERO);
        let blur = Blur::default();
        let glass = ResolvedGlass {
            chains: test_chains("transmit { saturation 0.7; noise 0.2; tint; }"),
            iridescence: ResolvedIridescence { amount: 0.8 },
            light_ior: 4.,
            ..Default::default()
        };
        let frame = |time: &OpticTime| OpticFrame {
            logical_now: time.logical_now,
            motion: SignalMotionPolicy::Full,
            animations_off: false,
            backdrop_blur: true,
            blur: &blur,
            seed: 0.37,
        };
        let before = clock.optic_time(Duration::from_nanos(249_999_999));
        assert_eq!(
            next_change_from(TEST_OPTICS, &glass, &frame(&before), &before),
            Some(Duration::from_millis(250))
        );
        let at = clock.optic_time(Duration::from_millis(250));
        assert_eq!(
            next_change_from(TEST_OPTICS, &glass, &frame(&at), &at),
            Some(Duration::from_millis(500))
        );
        assert_ne!(
            test_values(&glass, &frame(&before)),
            test_values(&glass, &frame(&at))
        );

        clock.set_optic_active(false, Duration::from_millis(250));
        let held = clock.optic_time(Duration::from_secs(10_000));
        let held_frame = frame(&held);
        for real in [Duration::from_secs(10_000), Duration::from_secs(20_000)] {
            let sample = clock.optic_time(real);
            let sampled_frame = frame(&sample);
            assert_eq!(
                test_values(&glass, &sampled_frame),
                test_values(&glass, &held_frame)
            );
            for entry in OPTICS {
                assert_eq!(
                    (entry.values)(&glass, &sampled_frame),
                    (entry.values)(&glass, &held_frame)
                );
            }
            assert_eq!(
                next_change_from(TEST_OPTICS, &glass, &sampled_frame, &sample),
                None
            );
            assert_eq!(
                next_logical_change_from(TEST_OPTICS, &glass, &sampled_frame),
                Some(Duration::from_millis(500))
            );
        }
        clock.set_optic_active(true, Duration::from_secs(20_000));
        let resumed = clock.optic_time(Duration::from_secs(20_000));
        assert_eq!(
            next_change_from(TEST_OPTICS, &glass, &frame(&resumed), &resumed),
            Some(Duration::from_millis(20_000_250))
        );
        let individual = TEST_OPTICS
            .iter()
            .filter_map(|entry| (entry.next_change)(&glass, &frame(&resumed)))
            .min()
            .map(|boundary| resumed.real_anchor + (boundary - resumed.logical_anchor));
        assert_eq!(
            next_change_from(TEST_OPTICS, &glass, &frame(&resumed), &resumed),
            individual
        );
        clock.set_optic_active(false, Duration::from_millis(20_000_050));
        let second_hold = clock.optic_time(Duration::from_secs(21_000));
        assert_eq!(second_hold.logical_now, Duration::from_millis(300));
        clock.set_optic_active(true, Duration::from_secs(21_000));
        let second_resume = clock.optic_time(Duration::from_secs(21_000));
        assert_eq!(
            next_change_from(TEST_OPTICS, &glass, &frame(&second_resume), &second_resume),
            Some(Duration::from_millis(21_000_200))
        );

        for (rate, motion, expected_ns) in [
            (2.3, SignalMotionPolicy::Full, 434_782_609_u64),
            (2.3, SignalMotionPolicy::Reduced, 869_565_218_u64),
        ] {
            let mut changed = glass.clone();
            changed.light_ior = rate;
            let initial = clock.optic_time(Duration::from_secs(21_000));
            let sample = OpticFrame {
                motion,
                ..frame(&initial)
            };
            assert_eq!(
                next_logical_change_from(TEST_OPTICS, &changed, &sample),
                Some(Duration::from_nanos(expected_ns))
            );
            let before_boundary = OpticFrame {
                logical_now: Duration::from_nanos(expected_ns - 1),
                ..sample
            };
            let at_boundary = OpticFrame {
                logical_now: Duration::from_nanos(expected_ns),
                ..sample
            };
            assert_ne!(
                test_values(&changed, &before_boundary),
                test_values(&changed, &at_boundary)
            );
        }
        let mut neutral = glass.clone();
        neutral.iridescence.amount = 0.;
        assert_eq!(
            next_logical_change_from(TEST_OPTICS, &neutral, &frame(&resumed)),
            None
        );
        neutral.iridescence.amount = 0.5;
        neutral.light_ior = 0.;
        assert_eq!(
            next_logical_change_from(TEST_OPTICS, &neutral, &frame(&resumed)),
            None
        );
        assert_eq!(
            next_logical_change_from(
                TEST_OPTICS,
                &glass,
                &OpticFrame {
                    motion: SignalMotionPolicy::Off,
                    ..frame(&resumed)
                }
            ),
            None
        );
        assert_eq!(
            next_logical_change_from(
                TEST_OPTICS,
                &glass,
                &OpticFrame {
                    animations_off: true,
                    ..frame(&resumed)
                }
            ),
            None
        );

        let period_clock = Clock::with_time(Duration::ZERO);
        let before_wrap = period_clock.optic_time(Duration::from_nanos(599_999_999_999));
        let at_wrap = period_clock.optic_time(Duration::from_secs(600));
        assert_eq!(
            next_change_from(TEST_OPTICS, &glass, &frame(&before_wrap), &before_wrap),
            Some(Duration::from_secs(600))
        );
        assert_eq!(
            next_change_from(TEST_OPTICS, &glass, &frame(&at_wrap), &at_wrap),
            Some(Duration::from_millis(600_250))
        );
        assert_ne!(
            test_values(&glass, &frame(&before_wrap)),
            test_values(&glass, &frame(&at_wrap))
        );
    }
}

#[cfg(test)]
mod shape_tests {
    use niri_config::Blur;

    use super::*;
    use crate::render_helpers::material::test_chains;

    fn names(values: &[Uniform<'static>]) -> Vec<String> {
        values.iter().map(|u| u.name.to_string()).collect()
    }

    #[test]
    fn material_chain_program_values_are_the_uniforms_the_shape_declares() {
        let blur = Blur::default();
        let ctx = OpticFrame {
            logical_now: Duration::ZERO,
            motion: SignalMotionPolicy::Full,
            animations_off: false,
            backdrop_blur: true,
            blur: &blur,
            seed: 0.,
        };
        for chains in [
            "",
            "transmit { }",
            "transmit { saturation 0.5; }",
            "transmit { tint; }",
            "transmit { tint; }\nfilm { noise 0.2; }",
            "transmit { noise 0.1; tint; saturation 2; }\nfilm { noise 0.2; noise 0.1 slot=3; }",
        ] {
            let glass = ResolvedGlass {
                chains: test_chains(chains),
                ..Default::default()
            };
            let shape = MaterialShape::from_chains(&glass.chains);
            let declared: Vec<String> = uniform_names(&shape)
                .into_iter()
                .map(|name| name.name.into_owned())
                .collect();
            assert_eq!(names(&values(&glass, &ctx, &shape)), declared, "{chains}");
            assert_eq!(
                declared.iter().any(|name| name == "mat_saturation"),
                shape.uses(StageKind::Saturation),
                "{chains}"
            );
            assert_eq!(
                declared.iter().any(|name| name == "mat_noise"),
                shape.uses(StageKind::Noise),
                "{chains}"
            );
        }
    }

    #[test]
    fn optics_and_the_placement_table_name_the_same_colour_stages() {
        let colour: Vec<StageKind> = OPTICS.iter().filter_map(|entry| entry.colour).collect();
        let placed: Vec<StageKind> = niri_config::PLACEMENTS
            .iter()
            .map(|placement| placement.kind)
            .collect();
        assert_eq!(colour, placed);
        for entry in OPTICS {
            if let Some(kind) = entry.colour {
                assert_eq!(entry.name, kind.name());
            }
        }
    }
}
