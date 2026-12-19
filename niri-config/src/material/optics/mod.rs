//! Optics: the self-contained stages of the glass pipeline, config side.
//!
//! Each optic owns its node struct, its resolved struct and defaults, its
//! `resolve`, and its `params`. The renderer's `OPTICS` table must list the
//! optics in `ORDER`; a test in niri pins the two. Neither is render order:
//! the colour stages run in the order a material's chains give
//! (`super::chains`), everything else in the shader skeleton's.
//! Adding one: `docs/materials/adding-an-optic.md`.

use super::params::ParamSpec;

pub mod aurora;
pub mod edge_highlight;
pub mod iridescence;
pub mod noise;
pub mod reflection;
pub mod saturation;

/// The optics that exist, in the order of their rows in the parameter table.
/// `tint` has no node of its own: its parameters are the glass body's
/// (`attenuation-color`, `attenuation-distance`), which the core owns.
pub const ORDER: &[&str] = &[
    "saturation",
    "noise",
    "tint",
    "aurora",
    "reflection",
    "edge-highlight",
    "iridescence",
];

/// Every optic's parameter specs, in `ORDER`.
pub fn params() -> Vec<ParamSpec> {
    let mut specs = saturation::params();
    specs.extend(noise::params());
    specs.extend(aurora::params());
    specs.extend(reflection::params());
    specs.extend(edge_highlight::params());
    specs.extend(iridescence::params());
    specs
}
