//! `tint`: the slab's transmittance on the transmitted light, a colour stage
//! of the `transmit` chain. It has no parameter of its own: the body
//! attenuation it applies stays on the slab (`attenuation-color`,
//! `attenuation-distance`, `thickness`), computed once per fragment.

use niri_config::material::chains::StageKind;
use niri_config::ResolvedGlass;
use smithay::backend::renderer::gles::{Uniform, UniformType};

use super::{Optic, OpticFrame};

pub struct TintOptic;

impl Optic for TintOptic {
    const NAME: &'static str = "tint";
    const GLSL: &'static str = include_str!("../../shaders/material/tint.frag");
    const UNIFORMS: &'static [(&'static str, UniformType)] = &[];
    const COLOUR: Option<StageKind> = Some(StageKind::Tint);

    fn values(_glass: &ResolvedGlass, _ctx: &OpticFrame<'_>) -> Vec<Uniform<'static>> {
        Vec::new()
    }
}
