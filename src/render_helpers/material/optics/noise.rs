//! `noise`: the material's `transmit` and `film` layers, up to four across the
//! two chains, each neutral at amount 0. A layer's values ride the component
//! of its seed slot. Only the layer an absent `transmit` block supplies
//! inherits its amount, and only when the glass writes no noise stage; type
//! and scale never do. The `source` chain's layers belong to the output's
//! grain pass (`render_helpers/grain.rs`), not to this optic: the program
//! learns only whether one is active (`mat_noise_source`).

use niri_config::material::chains::{Site, StageKind};
use niri_config::{ResolvedGlass, NOISE_LAYERS};
use smithay::backend::renderer::gles::{Uniform, UniformType};

use super::{Optic, OpticFrame};

pub struct NoiseOptic;

impl Optic for NoiseOptic {
    const NAME: &'static str = "noise";
    const GLSL: &'static str = include_str!("../../shaders/material/noise.frag");
    const UNIFORMS: &'static [(&'static str, UniformType)] = &[
        ("mat_noise", UniformType::_4f),
        ("mat_noise_type", UniformType::_4f),
        ("mat_noise_scale", UniformType::_4f),
        ("mat_noise_source", UniformType::_1f),
    ];
    const COLOUR: Option<StageKind> = Some(StageKind::Noise);

    fn values(glass: &ResolvedGlass, ctx: &OpticFrame<'_>) -> Vec<Uniform<'static>> {
        let mut amount = [0f32; NOISE_LAYERS];
        let mut kind = [0f32; NOISE_LAYERS];
        let mut scale = [1f32; NOISE_LAYERS];
        let inherited = if ctx.backdrop_blur {
            ctx.blur.noise
        } else {
            0.
        };
        for site in [Site::Transmit, Site::Film] {
            for layer in glass.chains.noise(site) {
                let k = usize::from(layer.slot);
                amount[k] = layer.amount.unwrap_or(inherited) as f32;
                kind[k] = layer.kind as u8 as f32;
                scale[k] = layer.scale as f32;
            }
        }
        let source = glass
            .chains
            .noise(Site::Source)
            .filter_map(|layer| layer.amount)
            .fold(0., f64::max);
        vec![
            Uniform::new("mat_noise", amount),
            Uniform::new("mat_noise_type", kind),
            Uniform::new("mat_noise_scale", scale),
            Uniform::new("mat_noise_source", source as f32),
        ]
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::time::Duration;

    use niri_config::{Blur, ResolvedGlass};
    use smithay::backend::renderer::gles::UniformValue;

    use super::*;
    use crate::render_helpers::material::optics::OpticFrame;
    use crate::render_helpers::material::test_chains;

    fn frame(backdrop_blur: bool, blur: &Blur) -> OpticFrame<'_> {
        OpticFrame {
            logical_now: Duration::ZERO,
            motion: niri_config::signal::SignalMotionPolicy::Full,
            animations_off: false,
            backdrop_blur,
            blur,
            seed: 0.,
        }
    }

    fn values(chains: &str, backdrop_blur: bool, blur: &Blur) -> Vec<Uniform<'static>> {
        let glass = ResolvedGlass {
            chains: test_chains(chains),
            ..Default::default()
        };
        let values = NoiseOptic::values(&glass, &frame(backdrop_blur, blur));
        let names: Vec<_> = values.iter().map(|u| u.name.clone()).collect();
        assert_eq!(
            names,
            [
                "mat_noise",
                "mat_noise_type",
                "mat_noise_scale",
                "mat_noise_source"
            ]
        );
        values
    }

    /// The three uniform vectors: amount, type, scale.
    fn vectors(chains: &str, backdrop_blur: bool, blur: &Blur) -> [[f32; 4]; 3] {
        let values = values(chains, backdrop_blur, blur);
        let v = |u: &UniformValue| match *u {
            UniformValue::_4f(a, b, c, d) => [a, b, c, d],
            ref other => panic!("{other:?}"),
        };
        [
            v(&values[0].value),
            v(&values[1].value),
            v(&values[2].value),
        ]
    }

    #[test]
    fn written_layers_ride_their_slots_across_transmit_and_film() {
        assert_eq!(
            vectors(
                "transmit { noise 0.04 type=\"lightness\"; noise 0.03 scale=4; tint; }\n\
                 film { noise 0.02 type=\"fine\" scale=2.5; }",
                true,
                &Blur::default()
            ),
            [[0.04, 0.03, 0.02, 0.], [2., 0., 1., 0.], [1., 4., 2.5, 1.],]
        );
    }

    #[test]
    fn a_pinned_slot_moves_the_layer_to_that_component() {
        // The film layer claims slot 0 explicitly; the two implicit transmit
        // layers take the lowest free slots in reading order.
        assert_eq!(
            vectors(
                "transmit { noise 0.04; tint; noise 0.03 slot=3; }\n\
                 film { noise 0.02 type=\"fine\" slot=0; }",
                true,
                &Blur::default()
            ),
            [[0.02, 0.04, 0., 0.03], [1., 0., 0., 0.], [1., 1., 1., 1.],]
        );
    }

    #[test]
    fn source_layers_are_not_the_material_programs() {
        // Source and transmit both use seed 0 of their own namespace; only
        // the transmit layer reaches the material program.
        let blur = Blur {
            noise: 0.05,
            ..Default::default()
        };
        assert_eq!(
            vectors(
                "source { noise 0.3 slot=0; }\ntransmit { noise 0.1 slot=0; tint; }",
                true,
                &blur
            )[0],
            [0.1, 0., 0., 0.]
        );
        // A source layer is a written noise stage, so nothing inherits.
        assert_eq!(vectors("source { noise 0.3; }", true, &blur)[0], [0.; 4]);
    }

    #[test]
    fn the_material_program_knows_whether_a_source_layer_is_active() {
        // The largest source amount: the transmit chain's slot-0 layer keeps
        // its single-layer arithmetic only while this is zero.
        let source = |chains: &str| match values(chains, true, &Blur::default())[3].value {
            UniformValue::_1f(v) => v,
            ref other => panic!("{other:?}"),
        };
        assert_eq!(source("transmit { noise 0.1; tint; }"), 0.);
        assert_eq!(
            source("source { noise 0.1; noise 0.3; }\ntransmit { noise 0.1; tint; }"),
            0.3
        );
        assert_eq!(
            source("source { noise 0; }\ntransmit { noise 0.1; tint; }"),
            0.
        );
    }

    #[test]
    fn omitted_noise_inherits_into_slot_zero_only_while_backdrop_blur_is_effective() {
        let blur = Blur {
            noise: 0.02,
            ..Default::default()
        };
        let on = vectors("", true, &blur);
        assert_eq!(on[0], [0.02, 0., 0., 0.]);
        assert_eq!(on[1], [0.; 4]);
        assert_eq!(on[2], [1.; 4]);
        assert_eq!(vectors("", false, &blur)[0], [0.; 4]);
    }

    #[test]
    fn a_written_layer_stops_inheritance_in_every_chain() {
        let blur = Blur {
            noise: 0.05,
            ..Default::default()
        };
        for chains in [
            "transmit { saturation 1; noise 0.2; tint; }",
            "film { noise 0.2; }",
        ] {
            assert_eq!(
                vectors(chains, true, &blur)[0],
                [0.2, 0., 0., 0.],
                "{chains}"
            );
        }
        // A written transmit block without noise has no layer to inherit into.
        assert_eq!(
            vectors("transmit { saturation 1; tint; }", true, &blur)[0],
            [0.; 4]
        );
    }

    /// Correlation of two fine-lattice values `d` apart, from the high-pass
    /// definition `h(p) - mean(h at p's eight neighbours)`, by enumerating
    /// each value's hash coefficients.
    fn fine_corner_correlation(d: (i32, i32)) -> f64 {
        let coefficients = |c: (i32, i32)| {
            let mut m = HashMap::new();
            for dy in -1..=1 {
                for dx in -1..=1 {
                    let w = if (dx, dy) == (0, 0) { 1. } else { -1. / 8. };
                    *m.entry((c.0 + dx, c.1 + dy)).or_insert(0.) += w;
                }
            }
            m
        };
        let cov = |a: (i32, i32), b: (i32, i32)| {
            let (a, b) = (coefficients(a), coefficients(b));
            a.iter()
                .map(|(k, v)| v * b.get(k).copied().unwrap_or(0.))
                .sum::<f64>()
        };
        cov((0, 0), d) / cov((0, 0), (0, 0))
    }

    #[test]
    fn the_fine_norm_coefficients_are_the_correlations_times_their_offset_counts() {
        let expected = [
            ((1, 0), -1. / 6.),
            ((1, 1), -7. / 36.),
            ((2, 0), 1. / 24.),
            ((2, 1), 1. / 36.),
            ((2, 2), 1. / 72.),
        ];
        for (d, want) in expected {
            let got = fine_corner_correlation(d);
            assert!((got - want).abs() < 1e-12, "{d:?}: {got}");
        }
        for d in [(3, 0), (3, 1), (3, 2), (3, 3)] {
            assert_eq!(fine_corner_correlation(d), 0., "{d:?}");
        }
        // Offsets (1, 0) and (2, 0) occur along each axis in both directions
        // (two each); (1, 1), (2, 1) and (2, 2) in all four sign combinations.
        let c = |d| fine_corner_correlation(d);
        let (adjacent, diagonal) = (-2. * c((1, 0)), -4. * c((1, 1)));
        let (two, knight, far) = (2. * c((2, 0)), 4. * c((2, 1)), 4. * c((2, 2)));
        // The comments name the coefficients too, so only code counts, and
        // the whole norm must be there, not the bare literals.
        let code = include_str!("../../shaders/material/noise_core.frag")
            .lines()
            .map(|line| line.split("//").next().unwrap())
            .collect::<Vec<_>>()
            .join(" ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let expected = format!(
            "norm = x0 * y0 - {adjacent:.8} * (x1 * y0 + x0 * y1) - {diagonal:.8} * x1 * y1 \
             + {two:.8} * (x2 * y0 + x0 * y2) + {knight:.8} * (x2 * y1 + x1 * y2) \
             + {far:.8} * x2 * y2;"
        );
        assert!(
            code.contains(&expected),
            "noise_core.frag's fine branch must carry the value covariance: `{expected}`"
        );
        for sums in [
            "float x1 = bx.x * bx.y + bx.y * bx.z + bx.z * bx.w;",
            "float x2 = bx.x * bx.z + bx.y * bx.w;",
        ] {
            assert!(code.contains(sums), "noise_core.frag must compute `{sums}`");
        }

        // Those sums with those coefficients are w^T C w over the sixteen
        // values, w the B-spline weights' outer product.
        let bspline = |t: f64| {
            let s = 1. - t;
            [
                s * s * s / 6.,
                (3. * t * t * t - 6. * t * t + 4.) / 6.,
                (-3. * t * t * t + 3. * t * t + 3. * t + 1.) / 6.,
                t * t * t / 6.,
            ]
        };
        let lag = |b: [f64; 4], k: usize| (0..4 - k).map(|j| b[j] * b[j + k]).sum::<f64>();
        for (tx, ty) in [(0., 0.), (0.5, 0.5), (0.2, 0.7), (0.9, 0.35)] {
            let (bx, by) = (bspline(tx), bspline(ty));
            let (x0, x1, x2) = (lag(bx, 0), lag(bx, 1), lag(bx, 2));
            let (y0, y1, y2) = (lag(by, 0), lag(by, 1), lag(by, 2));
            let grouped = x0 * y0 - adjacent * (x1 * y0 + x0 * y1) - diagonal * x1 * y1
                + two * (x2 * y0 + x0 * y2)
                + knight * (x2 * y1 + x1 * y2)
                + far * x2 * y2;
            let mut brute = 0.;
            for (a, b) in (0..16).flat_map(|a| (0..16).map(move |b| (a, b))) {
                let d = (
                    (b % 4) as i32 - (a % 4) as i32,
                    (b / 4) as i32 - (a / 4) as i32,
                );
                brute += bx[a % 4] * by[a / 4] * bx[b % 4] * by[b / 4] * fine_corner_correlation(d);
            }
            assert!(
                (grouped - brute).abs() < 1e-12,
                "t ({tx}, {ty}): {grouped} vs {brute}"
            );
        }
    }
}
