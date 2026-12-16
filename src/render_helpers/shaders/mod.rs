use std::cell::RefCell;

use glam::Mat3;
use smithay::backend::renderer::gles::{
    GlesError, GlesFrame, GlesRenderer, GlesTexProgram, Uniform, UniformName, UniformType,
    UniformValue,
};

use super::renderer::NiriRenderer;
use super::shader_element::ShaderProgram;
use crate::render_helpers::blur::BlurProgram;
use crate::render_helpers::material::optics::{self, FIXED_STAGES, OPTICS};

/// The material fragment shader assembles shared helpers, the geometry prelude,
/// the noise core, registered stages and main. Markers locate compile errors.
pub(crate) fn material_source() -> String {
    let mut source = String::from("precision highp float;\n// ---- common\n");
    source.push_str(include_str!("material/common.frag"));
    source.push_str("\n// ---- prelude\n");
    source.push_str(include_str!("material/prelude.frag"));
    source.push_str("\n// ---- noise core\n");
    source.push_str(include_str!("material/noise_core.frag"));
    for entry in OPTICS {
        source.push_str(&format!("\n// ---- optic: {}\n", entry.name));
        source.push_str(entry.glsl);
    }
    for stage in FIXED_STAGES {
        source.push_str(&format!("\n// ---- fixed stage: {}\n", stage.name));
        source.push_str(stage.glsl);
    }
    source.push_str("\n// ---- main\n");
    source.push_str(include_str!("material/main.frag"));
    source
}

/// The material program's view variant
/// (docs/materials/render-pipeline.md#under-a-swing-the-rigid-tilt): the same source
/// with `MATERIAL_VIEW` defined after the precision line, so the rigid tilt's `#ifdef` blocks
/// compile in. The rest program omits those blocks. The view variant is bound only while a
/// swing runs.
pub(crate) fn material_view_source() -> String {
    let precision = "precision highp float;\n";
    let source = material_source();
    let rest = source
        .strip_prefix(precision)
        .expect("material_source starts with the precision line");
    format!("{precision}#define MATERIAL_VIEW\n{rest}")
}

/// The effect-program grain pass (`noise site=backdrop`): a complete
/// `#version 100` fragment program over `blur.vert`'s `v_coords`, built from
/// the shared helpers, the noise core, the source wrapper and grain.frag.
pub(crate) fn grain_source() -> String {
    let mut source = String::from(
        "#version 100\nprecision highp float;\nvarying vec2 v_coords;\nuniform sampler2D tex;\n",
    );
    source.push_str("\n// ---- common\n");
    source.push_str(include_str!("material/common.frag"));
    source.push_str("\n// ---- noise core\n");
    source.push_str(include_str!("material/noise_core.frag"));
    source.push_str("\n// ---- noise source\n");
    source.push_str(include_str!("material/noise_source.frag"));
    source.push_str("\n// ---- main\n");
    source.push_str(include_str!("grain.frag"));
    source
}

/// The shared and stage-owned uniforms of the material program.
pub(crate) fn material_uniform_names() -> Vec<UniformName<'static>> {
    let mut names = vec![
        UniformName::new("mat_win_rect", UniformType::_4f),
        UniformName::new("mat_geo_rect", UniformType::_4f),
        UniformName::new("mat_slab_rect", UniformType::_4f),
        UniformName::new("mat_area_size", UniformType::_2f),
        UniformName::new("mat_chamfer", UniformType::_1f),
        UniformName::new("mat_corner_radius", UniformType::_4f),
        UniformName::new("mat_jelly_move", UniformType::_2f),
        UniformName::new("mat_jelly_resize", UniformType::_2f),
        UniformName::new("mat_jelly_activity", UniformType::_1f),
        UniformName::new("mat_jelly_time", UniformType::_1f),
        UniformName::new("mat_jelly_seed", UniformType::_3f),
        UniformName::new("mat_bg_rect", UniformType::_4f),
        UniformName::new("mat_backdrop_rect", UniformType::_4f),
        UniformName::new("mat_ws_rect", UniformType::_4f),
        UniformName::new("mat_ws_color", UniformType::_4f),
        UniformName::new("mat_backdrop_color", UniformType::_4f),
        UniformName::new("mat_bg_prefilter_mix", UniformType::_1f),
        UniformName::new("mat_backdrop_prefilter_mix", UniformType::_1f),
        UniformName::new("mat_ior", UniformType::_1f),
        UniformName::new("mat_thickness", UniformType::_1f),
        UniformName::new("mat_attenuation_color", UniformType::_4f),
        UniformName::new("mat_attenuation_distance", UniformType::_1f),
        UniformName::new("mat_chromatic_aberration", UniformType::_1f),
        UniformName::new("mat_distortion", UniformType::_1f),
        UniformName::new("mat_samples", UniformType::_1f),
        UniformName::new("mat_jelly_ripple", UniformType::_1f),
        UniformName::new("mat_sig_accent", UniformType::_4f),
        UniformName::new("mat_sig_level", UniformType::_1f),
        UniformName::new("mat_sig_breath", UniformType::_1f),
        UniformName::new("mat_sig_attention", UniformType::_3f),
        UniformName::new("mat_sig_attention_light", UniformType::_3f),
        UniformName::new("mat_sig_impulse_env", UniformType::_4f),
        UniformName::new("mat_sig_impulse_prog", UniformType::_4f),
        UniformName::new("mat_sig_impulse_rgb0", UniformType::_3f),
        UniformName::new("mat_sig_impulse_rgb1", UniformType::_3f),
        UniformName::new("mat_sig_impulse_rgb2", UniformType::_3f),
        UniformName::new("mat_sig_impulse_rgb3", UniformType::_3f),
        UniformName::new("mat_sig_impulse_resp", UniformType::_4i),
        UniformName::new("mat_sig_response", UniformType::_3i),
        UniformName::new("mat_sig_ring", UniformType::_4f),
        UniformName::new("mat_sig_focus", UniformType::_4f),
        UniformName::new("mat_sig_ring_color", UniformType::_3f),
        UniformName::new("mat_sig_ring_accent", UniformType::_1f),
        UniformName::new("mat_light_ior", UniformType::_1f),
        UniformName::new("mat_key_light_color", UniformType::_3f),
        UniformName::new("mat_key_light_dir", UniformType::_2f),
        UniformName::new("mat_bevel_profile", UniformType::_1f),
    ];
    names.extend(optics::fixed_uniform_names());
    names.extend(optics::uniform_names());
    names
}

/// The view variant's uniforms: the material program's, then the five view uniforms.
pub(crate) fn material_view_uniform_names() -> Vec<UniformName<'static>> {
    let mut names = material_uniform_names();
    names.extend([
        UniformName::new("mat_view_on", UniformType::_1i),
        UniformName::new("mat_view", UniformType::_4f),
        UniformName::new("mat_view_dir", UniformType::_2f),
        UniformName::new("mat_view_quad", UniformType::_4f),
        UniformName::new("mat_view_seed", UniformType::_4f),
    ]);
    names
}

pub struct Shaders {
    pub border: Option<ShaderProgram>,
    pub shadow: Option<ShaderProgram>,
    pub clipped_surface: Option<GlesTexProgram>,
    pub surface_remap: Option<GlesTexProgram>,
    pub postprocess_and_clip: Option<GlesTexProgram>,
    pub resize: Option<ShaderProgram>,
    pub gradient_fade: Option<GlesTexProgram>,
    pub blur: Option<BlurProgram>,
    pub material: Option<ShaderProgram>,
    /// The material program with the rigid tilt's view path compiled in.
    pub material_view: Option<ShaderProgram>,
    pub custom_resize: RefCell<Option<ShaderProgram>>,
    pub custom_close: RefCell<Option<ShaderProgram>>,
    pub custom_open: RefCell<Option<ShaderProgram>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProgramType {
    Border,
    Shadow,
    Resize,
    Material,
    MaterialView,
    Close,
    Open,
}

impl Shaders {
    fn compile(renderer: &mut GlesRenderer) -> Self {
        let _span = tracy_client::span!("Shaders::compile");

        let border = ShaderProgram::compile(
            renderer,
            concat!(
                include_str!("border.frag"),
                include_str!("rounding_alpha.frag")
            ),
            &[
                UniformName::new("colorspace", UniformType::_1f),
                UniformName::new("hue_interpolation", UniformType::_1f),
                UniformName::new("color_from", UniformType::_4f),
                UniformName::new("color_to", UniformType::_4f),
                UniformName::new("grad_offset", UniformType::_2f),
                UniformName::new("grad_width", UniformType::_1f),
                UniformName::new("grad_vec", UniformType::_2f),
                UniformName::new("input_to_geo", UniformType::Matrix3x3),
                UniformName::new("geo_size", UniformType::_2f),
                UniformName::new("outer_radius", UniformType::_4f),
                UniformName::new("border_width", UniformType::_1f),
            ],
            &[],
        )
        .map_err(|err| {
            warn!("error compiling border shader: {err:?}");
        })
        .ok();

        let shadow = ShaderProgram::compile(
            renderer,
            concat!(
                include_str!("shadow.frag"),
                include_str!("rounding_alpha.frag")
            ),
            &[
                UniformName::new("shadow_color", UniformType::_4f),
                UniformName::new("sigma", UniformType::_1f),
                UniformName::new("input_to_geo", UniformType::Matrix3x3),
                UniformName::new("geo_size", UniformType::_2f),
                UniformName::new("corner_radius", UniformType::_4f),
                UniformName::new("window_input_to_geo", UniformType::Matrix3x3),
                UniformName::new("window_geo_size", UniformType::_2f),
                UniformName::new("window_corner_radius", UniformType::_4f),
            ],
            &[],
        )
        .map_err(|err| {
            warn!("error compiling shadow shader: {err:?}");
        })
        .ok();

        let clipped_surface = renderer
            .compile_custom_texture_shader(
                concat!(
                    include_str!("clipped_surface.frag"),
                    include_str!("rounding_alpha.frag"),
                    "\nvec4 postprocess(vec4 color) { return color; }",
                ),
                &[
                    UniformName::new("niri_scale", UniformType::_1f),
                    UniformName::new("geo_size", UniformType::_2f),
                    UniformName::new("corner_radius", UniformType::_4f),
                    UniformName::new("input_to_geo", UniformType::Matrix3x3),
                ],
            )
            .map_err(|err| {
                warn!("error compiling clipped surface shader: {err:?}");
            })
            .ok();

        let surface_remap = renderer
            .compile_custom_texture_shader(
                concat!(
                    include_str!("surface_remap.frag"),
                    "\n// ---- common\n",
                    include_str!("material/common.frag"),
                ),
                &[
                    UniformName::new("remap_anchor0", UniformType::_3f),
                    UniformName::new("remap_anchor1", UniformType::_3f),
                    UniformName::new("remap_anchor2", UniformType::_3f),
                    UniformName::new("remap_offset0", UniformType::_3f),
                    UniformName::new("remap_offset1", UniformType::_3f),
                    UniformName::new("remap_offset2", UniformType::_3f),
                    UniformName::new("remap_radii", UniformType::_2f),
                ],
            )
            .map_err(|err| {
                warn!("error compiling surface remap shader: {err:?}");
            })
            .ok();

        let postprocess_and_clip = renderer
            .compile_custom_texture_shader(
                concat!(
                    include_str!("clipped_surface.frag"),
                    include_str!("rounding_alpha.frag"),
                    include_str!("postprocess.frag"),
                ),
                &[
                    UniformName::new("niri_scale", UniformType::_1f),
                    UniformName::new("geo_size", UniformType::_2f),
                    UniformName::new("corner_radius", UniformType::_4f),
                    UniformName::new("input_to_geo", UniformType::Matrix3x3),
                    UniformName::new("noise", UniformType::_1f),
                    UniformName::new("saturation", UniformType::_1f),
                    UniformName::new("bg_color", UniformType::_4f),
                ],
            )
            .map_err(|err| {
                warn!("error compiling postprocess_and_clip shader: {err:?}");
            })
            .ok();

        let resize = compile_resize_program(renderer, include_str!("resize.frag"))
            .map_err(|err| {
                warn!("error compiling resize shader: {err:?}");
            })
            .ok();

        let gradient_fade = renderer
            .compile_custom_texture_shader(
                include_str!("gradient_fade.frag"),
                &[UniformName::new("cutoff", UniformType::_2f)],
            )
            .map_err(|err| {
                warn!("error compiling gradient fade shader: {err:?}");
            })
            .ok();

        let blur = BlurProgram::compile(renderer)
            .map_err(|err| {
                warn!("error compiling blur shaders: {err:?}");
            })
            .ok();

        let material_textures = [
            "niri_tex_win",
            "niri_tex_bg",
            "niri_tex_bg_high",
            "niri_tex_backdrop",
            "niri_tex_backdrop_high",
        ];
        let material_source = material_source();
        let material_uniforms = material_uniform_names();
        let material = ShaderProgram::compile(
            renderer,
            &material_source,
            &material_uniforms,
            &material_textures,
        )
        .map_err(|err| {
            warn!("error compiling material shader: {err:?}");
        })
        .ok();

        let material_view_source = material_view_source();
        let material_view_uniforms = material_view_uniform_names();
        let material_view = ShaderProgram::compile(
            renderer,
            &material_view_source,
            &material_view_uniforms,
            &material_textures,
        )
        .map_err(|err| {
            warn!("error compiling material view shader: {err:?}");
        })
        .ok();

        Self {
            border,
            shadow,
            clipped_surface,
            surface_remap,
            postprocess_and_clip,
            resize,
            gradient_fade,
            blur,
            material,
            material_view,
            custom_resize: RefCell::new(None),
            custom_close: RefCell::new(None),
            custom_open: RefCell::new(None),
        }
    }

    pub fn get_from_frame<'a>(frame: &'a mut GlesFrame<'_, '_>) -> &'a Self {
        let data = frame.egl_context().user_data();
        data.get()
            .expect("shaders::init() must be called when creating the renderer")
    }

    pub fn get(renderer: &mut impl NiriRenderer) -> &Self {
        let renderer = renderer.as_gles_renderer();
        let data = renderer.egl_context().user_data();
        data.get()
            .expect("shaders::init() must be called when creating the renderer")
    }

    pub fn replace_custom_resize_program(
        &self,
        program: Option<ShaderProgram>,
    ) -> Option<ShaderProgram> {
        self.custom_resize.replace(program)
    }

    pub fn replace_custom_close_program(
        &self,
        program: Option<ShaderProgram>,
    ) -> Option<ShaderProgram> {
        self.custom_close.replace(program)
    }

    pub fn replace_custom_open_program(
        &self,
        program: Option<ShaderProgram>,
    ) -> Option<ShaderProgram> {
        self.custom_open.replace(program)
    }

    pub fn program(&self, program: ProgramType) -> Option<ShaderProgram> {
        match program {
            ProgramType::Border => self.border.clone(),
            ProgramType::Shadow => self.shadow.clone(),
            ProgramType::Resize => self
                .custom_resize
                .borrow()
                .clone()
                .or_else(|| self.resize.clone()),
            ProgramType::Material => self.material.clone(),
            ProgramType::MaterialView => self.material_view.clone(),
            ProgramType::Close => self.custom_close.borrow().clone(),
            ProgramType::Open => self.custom_open.borrow().clone(),
        }
    }
}

pub fn init(renderer: &mut GlesRenderer) {
    let shaders = Shaders::compile(renderer);
    let data = renderer.egl_context().user_data();
    if !data.insert_if_missing(|| shaders) {
        error!("shaders were already compiled");
    }
}

fn compile_resize_program(
    renderer: &mut GlesRenderer,
    src: &str,
) -> Result<ShaderProgram, GlesError> {
    let mut program = include_str!("resize_prelude.frag").to_string();
    program.push_str(src);
    program.push_str(include_str!("resize_epilogue.frag"));
    program.push_str(include_str!("rounding_alpha.frag"));

    ShaderProgram::compile(
        renderer,
        &program,
        &[
            UniformName::new("niri_input_to_curr_geo", UniformType::Matrix3x3),
            UniformName::new("niri_curr_geo_to_prev_geo", UniformType::Matrix3x3),
            UniformName::new("niri_curr_geo_to_next_geo", UniformType::Matrix3x3),
            UniformName::new("niri_curr_geo_size", UniformType::_2f),
            UniformName::new("niri_geo_to_tex_prev", UniformType::Matrix3x3),
            UniformName::new("niri_geo_to_tex_next", UniformType::Matrix3x3),
            UniformName::new("niri_progress", UniformType::_1f),
            UniformName::new("niri_clamped_progress", UniformType::_1f),
            UniformName::new("niri_corner_radius", UniformType::_4f),
            UniformName::new("niri_clip_to_geometry", UniformType::_1f),
        ],
        &["niri_tex_prev", "niri_tex_next"],
    )
}

pub fn set_custom_resize_program(renderer: &mut GlesRenderer, src: Option<&str>) {
    let program = if let Some(src) = src {
        match compile_resize_program(renderer, src) {
            Ok(program) => Some(program),
            Err(err) => {
                warn!("error compiling custom resize shader: {err:?}");
                return;
            }
        }
    } else {
        None
    };

    if let Some(prev) = Shaders::get(renderer).replace_custom_resize_program(program) {
        if let Err(err) = prev.destroy(renderer) {
            warn!("error destroying previous custom resize shader: {err:?}");
        }
    }
}

fn compile_close_program(
    renderer: &mut GlesRenderer,
    src: &str,
) -> Result<ShaderProgram, GlesError> {
    let mut program = include_str!("close_prelude.frag").to_string();
    program.push_str(src);
    program.push_str(include_str!("close_epilogue.frag"));

    ShaderProgram::compile(
        renderer,
        &program,
        &[
            UniformName::new("niri_input_to_geo", UniformType::Matrix3x3),
            UniformName::new("niri_geo_size", UniformType::_2f),
            UniformName::new("niri_geo_to_tex", UniformType::Matrix3x3),
            UniformName::new("niri_progress", UniformType::_1f),
            UniformName::new("niri_clamped_progress", UniformType::_1f),
            UniformName::new("niri_random_seed", UniformType::_1f),
        ],
        &["niri_tex"],
    )
}

pub fn set_custom_close_program(renderer: &mut GlesRenderer, src: Option<&str>) {
    let program = if let Some(src) = src {
        match compile_close_program(renderer, src) {
            Ok(program) => Some(program),
            Err(err) => {
                warn!("error compiling custom close shader: {err:?}");
                return;
            }
        }
    } else {
        None
    };

    if let Some(prev) = Shaders::get(renderer).replace_custom_close_program(program) {
        if let Err(err) = prev.destroy(renderer) {
            warn!("error destroying previous custom close shader: {err:?}");
        }
    }
}

fn compile_open_program(
    renderer: &mut GlesRenderer,
    src: &str,
) -> Result<ShaderProgram, GlesError> {
    let mut program = include_str!("open_prelude.frag").to_string();
    program.push_str(src);
    program.push_str(include_str!("open_epilogue.frag"));

    ShaderProgram::compile(
        renderer,
        &program,
        &[
            UniformName::new("niri_input_to_geo", UniformType::Matrix3x3),
            UniformName::new("niri_geo_size", UniformType::_2f),
            UniformName::new("niri_geo_to_tex", UniformType::Matrix3x3),
            UniformName::new("niri_progress", UniformType::_1f),
            UniformName::new("niri_clamped_progress", UniformType::_1f),
            UniformName::new("niri_random_seed", UniformType::_1f),
        ],
        &["niri_tex"],
    )
}

pub fn set_custom_open_program(renderer: &mut GlesRenderer, src: Option<&str>) {
    let program = if let Some(src) = src {
        match compile_open_program(renderer, src) {
            Ok(program) => Some(program),
            Err(err) => {
                warn!("error compiling custom open shader: {err:?}");
                return;
            }
        }
    } else {
        None
    };

    if let Some(prev) = Shaders::get(renderer).replace_custom_open_program(program) {
        if let Err(err) = prev.destroy(renderer) {
            warn!("error destroying previous custom open shader: {err:?}");
        }
    }
}

pub fn mat3_uniform(name: &str, mat: Mat3) -> Uniform<'_> {
    Uniform::new(
        name,
        UniformValue::Matrix3x3 {
            matrices: vec![mat.to_cols_array()],
            transpose: false,
        },
    )
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;
    use crate::render_helpers::material::optics::OPTICS;

    #[test]
    fn optic_order_matches_the_config_crate() {
        let renderer: Vec<&str> = OPTICS.iter().map(|entry| entry.name).collect();
        assert_eq!(renderer, niri_config::material::optics::ORDER);
    }

    #[test]
    fn every_optic_declares_its_uniforms_in_its_glsl() {
        for entry in OPTICS {
            for (name, _) in entry.uniforms {
                assert!(
                    entry.glsl.contains(&format!(" {name};")),
                    "{}: {name} is not declared in its GLSL",
                    entry.name
                );
            }
            let prefix = format!("{}_", entry.name.replace('-', "_"));
            assert!(
                entry.glsl.contains(&prefix),
                "{}: no hook function",
                entry.name
            );
        }
    }

    #[test]
    fn material_uniform_names_are_unique() {
        for names in [material_uniform_names(), material_view_uniform_names()] {
            let unique: HashSet<_> = names.iter().map(|n| n.name.clone()).collect();
            assert_eq!(unique.len(), names.len());
        }
    }

    #[test]
    fn material_source_is_prelude_then_optics_in_order_then_main() {
        let source = material_source();
        let mut last = 0;
        for marker in [
            "// ---- optic: saturation",
            "// ---- optic: noise",
            "// ---- optic: aurora",
            "// ---- optic: reflection",
            "// ---- optic: edge-highlight",
            "// ---- optic: iridescence",
            "// ---- main",
        ] {
            let at = source
                .find(marker)
                .unwrap_or_else(|| panic!("{marker} missing"));
            assert!(at > last, "{marker} out of order");
            last = at;
        }
        assert_eq!(source.matches("void main()").count(), 1);
        assert!(!source.starts_with("#version"));
        assert!(source.contains("iridescence_specular(specular"));
        assert!(source.contains("uniform float mat_scatter;"));
        assert!(source.contains("aurora_within(f)"));
        assert!(source.contains("filamentBand(f, q0, gap, width, mat_scatter)"));
        assert!(source.contains("uniform vec4 mat_sig_focus;"));
        assert!(source.contains("uniform vec4 mat_sig_ring;"));
        assert!(source.contains("uniform float mat_sig_ring_accent;"));
        assert!(material_uniform_names()
            .iter()
            .any(|name| { name.name == "mat_scatter" && name.type_ == UniformType::_1f }));
        let main = source.split_once("void main()").unwrap().1;
        let averaged = main.find("sampled = backdrop_taps_sample(").unwrap();
        let saturation = main.find("sampled = saturation_behind(").unwrap();
        let noise = main.find("sampled = noise_behind(").unwrap();
        let context = main.find("Frag f = buildFrag(").unwrap();
        let attenuation = main
            .find("vec3 transmitted = tint_colour(sampled, f, 0) * (1.0 - f.fresnel);")
            .unwrap();
        assert!(context < averaged);
        assert!(material_uniform_names()
            .iter()
            .any(|name| name.name == "mat_bevel_profile" && name.type_ == UniformType::_1f));
        assert!(source.contains("struct Frag {"));
        assert!(source.contains("vec3 iridescence_specular(vec3 specular, Frag f)"));
        assert!(main.contains("specular = reflection_specular(specular, f);"));
        assert!(main.contains("specular = edge_highlight_specular(specular, f);"));
        assert!(main.contains("specular = iridescence_specular(specular, f);"));
        assert!(include_str!("material/ring.frag").contains("spill = mat_sig_focus.x * BEAM_BASE * ringGlow * BEAM_SPILL * moving * (1.0 - f.across);"));
        assert!(!main.contains("innerDist / slabChamfer"));
        let within = main.find("vec3 within = ring_light(f);").unwrap();
        let specular = main.find("vec3 specular =").unwrap();
        assert!(averaged < saturation && saturation < noise && noise < attenuation);
        assert!(attenuation < within && within < specular);
        assert!(include_str!("material/ring.frag").contains("float depth = mat_thickness * 0.2;"));
        assert!(!include_str!("material/ring.frag").contains("float mask"));
        assert!(!include_str!("material/ring.frag").contains("* mask"));
        assert!(!main.contains("aurora_emissive"));
        assert!(!main.contains("saturation_post("));
        let encode = main.find("vec3 glassColor = linearToSrgb(").unwrap();
        let post = main
            .find("glassColor = noise_post(glassColor, f);")
            .unwrap();
        let coverage = main
            .find("glassed = vec4(glassColor, 1.0) * coverage;")
            .unwrap();
        assert!(
            encode < post && post < coverage,
            "the post hook sits between encode and coverage"
        );
        // GLSL ES needs the float precision declared before the first float
        // function; the shared helpers come right after it, before the prelude.
        assert!(source.starts_with("precision highp float;\n// ---- common\n"));
        assert_eq!(source.matches("precision highp float;").count(), 1);
        assert!(source.find("// ---- common").unwrap() < source.find("// ---- prelude").unwrap());
        assert!(source.contains("uniform vec4 mat_noise_site;"));
    }

    use niri_config::material::pipeline::{Program, STAGES};

    /// GLSL without its comments, so a commented-out call does not count.
    fn strip_comments(source: &str) -> String {
        let mut out = String::with_capacity(source.len());
        let mut rest = source;
        while !rest.is_empty() {
            if let Some(stripped) = rest.strip_prefix("/*") {
                let end = stripped.find("*/").map(|i| i + 2).unwrap_or(stripped.len());
                rest = &stripped[end..];
            } else if let Some(stripped) = rest.strip_prefix("//") {
                let end = stripped.find('\n').unwrap_or(stripped.len());
                rest = &stripped[end..];
            } else {
                let mut chars = rest.chars();
                out.push(chars.next().unwrap());
                rest = chars.as_str();
            }
        }
        out
    }

    /// Actual calls of `call` (`noise_behind(`): occurrences that are not a
    /// definition (preceded by a GLSL type) and not the tail of a longer
    /// identifier. Comments must already be stripped.
    fn hook_calls(source: &str, call: &str) -> Vec<usize> {
        const TYPES: &[&str] = &["void", "float", "vec2", "vec3", "vec4"];
        let bytes = source.as_bytes();
        let mut found = Vec::new();
        let mut from = 0;
        while let Some(at) = source[from..].find(call) {
            let at = from + at;
            from = at + 1;
            if at > 0 && (bytes[at - 1].is_ascii_alphanumeric() || bytes[at - 1] == b'_') {
                continue;
            }
            let before = source[..at].trim_end();
            let token_start = before
                .rfind(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .map(|i| i + 1)
                .unwrap_or(0);
            if TYPES.contains(&&before[token_start..]) {
                continue;
            }
            found.push(at);
        }
        found
    }

    #[test]
    fn hook_call_counter_ignores_comments_and_definitions() {
        let glsl = strip_comments(
            "vec3 noise_behind(vec3 c, vec2 p) { return c; }\n// sampled = noise_behind(sampled, p);\n/* noise_behind( */\nsampled = noise_behind(sampled, p);\nx = xnoise_behind(1);\n",
        );
        assert_eq!(hook_calls(&glsl, "noise_behind(").len(), 1);
        let twice = strip_comments("a = noise_behind(a, p);\nb = noise_behind(b, p);\n");
        assert_eq!(hook_calls(&twice, "noise_behind(").len(), 2);
    }

    /// `source` as the preprocessor leaves it with `MATERIAL_VIEW` defined (`view`) or not.
    /// The material files guard the view path with `#ifdef MATERIAL_VIEW`, an optional
    /// `#else` and `#endif`, never nested. Any other
    /// preprocessor line fails: this model of the preprocessor would not see what it does.
    fn variant(source: &str, view: bool) -> String {
        let mut out = String::with_capacity(source.len());
        let mut inside = false;
        let mut keep = true;
        for line in source.lines() {
            match line.trim() {
                "#ifdef MATERIAL_VIEW" => {
                    assert!(!inside, "a nested MATERIAL_VIEW block");
                    inside = true;
                    keep = view;
                }
                "#else" if inside => keep = !view,
                "#endif" if inside => {
                    inside = false;
                    keep = true;
                }
                t => {
                    assert!(
                        !t.starts_with('#'),
                        "a preprocessor line other than the MATERIAL_VIEW forms: {t}"
                    );
                    if keep {
                        out.push_str(line);
                        out.push('\n');
                    }
                }
            }
        }
        assert!(!inside, "an unterminated MATERIAL_VIEW block");
        out
    }

    /// The material program after the `// ---- main` marker, as the rest program (`view`
    /// false) or the view variant compiles it, comments stripped: hook calls are counted
    /// there, not in an optic's own GLSL where the function is defined.
    fn main_body(view: bool) -> String {
        let source = variant(&material_source(), view);
        let marker = "\n// ---- main\n";
        let at = source
            .find(marker)
            .expect("material_source carries the main marker");
        strip_comments(&source[at + marker.len()..])
    }

    #[test]
    fn pipeline_material_hooks_are_called_exactly_once_in_stage_order() {
        for view in [false, true] {
            let body = main_body(view);
            let mut last = 0;
            for stage in STAGES {
                let Some(optic) = stage.optic else { continue };
                if optic.program != Program::Material {
                    continue;
                }
                // GLSL identifiers spell a hyphenated optic name with underscores.
                let call = format!("{}_{}(", optic.name.replace('-', "_"), optic.hook);
                let calls = hook_calls(&body, &call);
                assert_eq!(
                    calls.len(),
                    1,
                    "{} (view {view}): main.frag calls {call} {} times, expected exactly one",
                    stage.id,
                    calls.len()
                );
                assert!(
                    calls[0] >= last,
                    "{} (view {view}): {call} is called before an earlier stage's hook",
                    stage.id
                );
                last = calls[0];
            }
        }
    }

    /// The non-material programs, each as its files: an Effect hook must be
    /// called exactly once in exactly one effect file.
    fn program_files(program: Program) -> Vec<(&'static str, String)> {
        match program {
            Program::Material => Vec::new(),
            Program::Effect => vec![
                (
                    "blur_down.frag",
                    strip_comments(include_str!("blur_down.frag")),
                ),
                ("blur_up.frag", strip_comments(include_str!("blur_up.frag"))),
                ("grain.frag", strip_comments(&grain_source())),
            ],
            Program::Postprocess => vec![(
                "postprocess.frag",
                strip_comments(include_str!("postprocess.frag")),
            )],
        }
    }

    #[test]
    fn pipeline_other_programs_call_their_hooks_exactly_once() {
        for stage in STAGES {
            let Some(optic) = stage.optic else { continue };
            if optic.program == Program::Material {
                continue;
            }
            // GLSL identifiers spell a hyphenated optic name with underscores.
            let call = format!("{}_{}(", optic.name.replace('-', "_"), optic.hook);
            let calling: Vec<&str> = program_files(optic.program)
                .iter()
                .filter_map(|(file, source)| match hook_calls(source, &call).len() {
                    0 => None,
                    1 => Some(*file),
                    n => panic!("{}: {file} calls {call} {n} times", stage.id),
                })
                .collect();
            assert_eq!(
                calling.len(),
                1,
                "{}: the {:?} program must call {call} in exactly one file, found {calling:?}",
                stage.id,
                optic.program
            );
        }
    }

    #[test]
    fn grain_source_is_a_complete_effect_program_over_the_noise_optic() {
        let source = grain_source();
        assert!(source.starts_with("#version 100\n"));
        assert_eq!(source.matches("void main()").count(), 1);
        assert!(source.contains("uniform sampler2D tex;"));
        assert!(source.contains("vec4 noise_source(vec4 texel, vec2 fragCoord)"));
        assert!(source.contains("float hash12(vec2 p)"));
        assert!(
            !source.contains("niri_v_coords"),
            "the grain program has no material prelude"
        );
        let body = strip_comments(source.split_once("// ---- main").unwrap().1);
        assert_eq!(hook_calls(&body, "noise_source(").len(), 1);
    }

    #[test]
    fn material_pipeline_stage_boundaries_noise() {
        let grain = strip_comments(&grain_source());
        assert!(grain.contains("vec4 noise_source("));
        assert!(!grain.contains("mat_noise_site"));
        for material_only in ["noise_behind(", "noise_post(", "Frag "] {
            assert!(!grain.contains(material_only), "{material_only}");
        }
        for view in [false, true] {
            let material = strip_comments(&variant(&material_source(), view));
            assert!(!material.contains("noise_source("));
            assert_eq!(material.matches("float noiseValue(").count(), 1);
        }
    }

    #[test]
    fn material_pipeline_stage_boundaries_frag() {
        for view in [false, true] {
            let source = strip_comments(&variant(&material_source(), view));
            assert!(
                source.contains("struct Frag {"),
                "the fragment context is missing"
            );
            assert_eq!(hook_calls(&main_body(view), "buildFrag(").len(), 1);
        }
        for optic in ["noise", "reflection", "edge-highlight"] {
            let entry = OPTICS.iter().find(|entry| entry.name == optic).unwrap();
            assert!(
                !strip_comments(entry.glsl)
                    .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                    .any(|token| token.starts_with("g_")),
                "{optic} reads geometry state outside Frag"
            );
        }
    }

    #[test]
    fn material_pipeline_frag_optics_run_after_noise_behind() {
        for view in [false, true] {
            let source = variant(&material_source(), view);
            let build_frag = strip_comments(
                source
                    .split_once("Frag buildFrag(")
                    .expect("buildFrag definition")
                    .1
                    .split_once("// ---- noise core\n")
                    .expect("noise core after prelude")
                    .0,
            );
            assert!(
                hook_calls(&build_frag, "setFragOptics(").is_empty(),
                "buildFrag (view {view}) must not call setFragOptics before noise_behind"
            );
            let main = main_body(view);
            let calls = hook_calls(&main, "setFragOptics(");
            assert_eq!(
                calls.len(),
                1,
                "main (view {view}) must call setFragOptics once, found {}",
                calls.len()
            );
            let noise = hook_calls(&main, "noise_behind(")[0];
            let tint = hook_calls(&main, "tint_colour(")[0];
            assert!(
                noise < calls[0] && calls[0] < tint,
                "setFragOptics (view {view}) must run after noise_behind and before tint_colour"
            );
        }
    }

    fn assert_fixed_stage(name: &str, call: &str) {
        let source = material_source();
        let marker = format!("// ---- fixed stage: {name}\n");
        let body = source
            .split_once(&marker)
            .unwrap_or_else(|| panic!("{name} is not registered"))
            .1
            .split_once("// ---- ")
            .unwrap()
            .0;
        assert!(strip_comments(body).contains(call), "{name} defines {call}");
        for view in [false, true] {
            let calls = hook_calls(&main_body(view), call);
            assert_eq!(calls.len(), 1, "{name} is called once (view {view})");
        }
    }

    #[test]
    fn material_pipeline_stage_boundaries_distortion() {
        assert_fixed_stage("distortion", "distortion_normal(");
    }

    #[test]
    fn material_pipeline_stage_boundaries_ripple() {
        assert_fixed_stage("ripple", "ripple_normal(");
    }

    #[test]
    fn material_pipeline_stage_boundaries_backdrop_taps() {
        assert_fixed_stage("backdrop-taps", "backdrop_taps_sample(");
    }

    #[test]
    fn material_pipeline_stage_boundaries_tint() {
        assert_fixed_stage("tint", "tint_colour(");
    }

    #[test]
    fn material_pipeline_stage_boundaries_ring() {
        assert_fixed_stage("ring", "ring_light(");
    }

    #[test]
    fn material_pipeline_stage_boundaries_glint() {
        assert_fixed_stage("glint", "glint_light(");
    }

    #[test]
    fn material_pipeline_stage_boundaries_sweeps() {
        assert_fixed_stage("sweeps", "sweeps_light(");
    }

    #[test]
    fn material_pipeline_stage_boundaries_attention_light() {
        assert_fixed_stage("attention-light", "attention_light_light(");
    }

    /// Uniform names that are not parameters: slab geometry, jelly and signal
    /// state, textures, and the window's seed.
    const NON_PARAMETER_UNIFORMS: &[&str] = &[
        "mat_area_size",
        "mat_geo_rect",
        "mat_win_rect",
        "mat_slab_rect",
        "mat_bg_rect",
        "mat_backdrop_rect",
        "mat_ws_rect",
        "mat_ws_color",
        "mat_backdrop_color",
        "mat_corner_radius",
        "mat_chamfer",
        "mat_samples",
        "mat_bg_prefilter_mix",
        "mat_backdrop_prefilter_mix",
        "mat_jelly_seed",
        "mat_jelly_time",
        "mat_jelly_activity",
        "mat_jelly_move",
        "mat_jelly_resize",
        "mat_aurora_phase",
    ];

    /// Uniforms whose name is not the parameter's node: each maps to the
    /// nodes it carries.
    fn uniform_nodes(uniform: &str) -> Vec<&'static str> {
        match uniform {
            "mat_scatter" => vec!["roughness", "ior"],
            "mat_noise_scale" => vec!["noise scale="],
            "mat_noise_site" => vec!["noise site="],
            "mat_noise_type" => vec!["noise type="],
            "mat_aurora_color_a" | "mat_aurora_color_b" => vec!["aurora color"],
            "mat_distortion_scale" => vec!["distortion scale="],
            "mat_edge_highlight_alpha" => vec!["roughness"],
            "mat_key_light_color" => vec!["key-light-color", "key-light-intensity"],
            "mat_key_light_dir" => vec!["key-light-azimuth"],
            _ => Vec::new(),
        }
    }

    #[test]
    fn pipeline_optic_glsl_reads_are_declared() {
        for stage in STAGES {
            let Some(optic) = stage.optic else { continue };
            let entry = OPTICS.iter().find(|e| e.name == optic.name).unwrap();
            let mut seen = HashSet::new();
            for token in entry
                .glsl
                .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            {
                if !token.starts_with("mat_") || !seen.insert(token) {
                    continue;
                }
                if token.starts_with("mat_sig_") || NON_PARAMETER_UNIFORMS.contains(&token) {
                    continue;
                }
                let nodes = match uniform_nodes(token) {
                    v if v.is_empty() => {
                        vec![token.trim_start_matches("mat_").replace('_', "-").leak() as &str]
                    }
                    v => v,
                };
                for node in nodes {
                    assert!(
                        stage.reads.contains(&node),
                        "{}: its GLSL reads {token} ({node}), which `reads` omits",
                        stage.id
                    );
                }
            }
        }
    }

    #[test]
    fn the_view_uniforms_are_declared() {
        let source = material_view_source();
        assert!(
            source.starts_with("precision highp float;\n#define MATERIAL_VIEW\n// ---- common\n")
        );
        for (name, glsl, ty) in [
            ("mat_view_on", "uniform int mat_view_on;", UniformType::_1i),
            ("mat_view", "uniform vec4 mat_view;", UniformType::_4f),
            (
                "mat_view_dir",
                "uniform vec2 mat_view_dir;",
                UniformType::_2f,
            ),
            (
                "mat_view_quad",
                "uniform vec4 mat_view_quad;",
                UniformType::_4f,
            ),
            (
                "mat_view_seed",
                "uniform vec4 mat_view_seed;",
                UniformType::_4f,
            ),
        ] {
            assert!(source.contains(glsl), "{glsl}");
            assert!(
                material_view_uniform_names()
                    .iter()
                    .any(|n| n.name == name && n.type_ == ty),
                "{name}"
            );
        }
        // The rest program takes none of them.
        assert!(
            material_uniform_names()
                .iter()
                .all(|n| !n.name.starts_with("mat_view")),
            "the rest program's uniforms name a view uniform"
        );
        // And the rest program's text is the base's: no view state or the view-only frame.
        let rest = variant(&material_source(), false);
        for token in ["mat_view", "g_view", "g_seed_glide", "slabFrame("] {
            assert!(!rest.contains(token), "the rest program names {token}");
        }
        for (ty, field) in [
            ("bool", "viewOn"),
            ("vec3", "view"),
            ("vec3", "ray"),
            ("vec2", "seedGlide"),
            ("bool", "wall"),
        ] {
            assert!(source.contains(&format!("{ty} {field};")));
            assert!(!rest.contains(&format!("{ty} {field};")));
            assert!(!rest.contains(&format!("f.{field}")));
        }
        let main = source.split_once("void main()").unwrap().1;
        assert!(main.contains("if (mat_view_on == 1)\n        v = mat_view_quad.xy + niri_v_coords * mat_view_quad.zw;"));
    }
}
