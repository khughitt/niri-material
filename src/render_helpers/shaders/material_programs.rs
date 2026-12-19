//! The material programs: one per colour-chain shape and variant, generated
//! from the shape and kept per GL context
//! (docs/materials/render-pipeline.md#colour-chains-and-programs).
//!
//! A shape is the ordered stage kinds and noise slots of a material's
//! `transmit` and `film` chains, without their values. Program text is a pure
//! function of the shape and the variant: the shared files, the GLSL of the
//! colour stages the shape uses, the fixed stages, two generated chain
//! functions and the skeleton `main`. Programs are prepared when a
//! configuration is loaded, never inside a draw.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::rc::Rc;

use niri_config::material::chains::StageKind;
use niri_config::{Chains, ColourStage, Config, NOISE_LAYERS};
use smithay::backend::renderer::gles::{GlesError, GlesRenderer, UniformName, UniformType};

use super::Shaders;
use crate::render_helpers::material::optics::{self, FIXED_STAGES, OPTICS};
use crate::render_helpers::shader_element::{RetireQueue, ShaderProgram};

/// One colour stage of a shape: its kind, and for noise its seed slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ShapeStage {
    Saturation,
    Noise { slot: u8 },
    Tint,
}

impl ShapeStage {
    pub const fn kind(self) -> StageKind {
        match self {
            ShapeStage::Saturation => StageKind::Saturation,
            ShapeStage::Noise { .. } => StageKind::Noise,
            ShapeStage::Tint => StageKind::Tint,
        }
    }

    fn of(stage: &ColourStage) -> Self {
        match stage {
            ColourStage::Saturation(_) => ShapeStage::Saturation,
            ColourStage::Noise(layer) => ShapeStage::Noise { slot: layer.slot },
            ColourStage::Tint => ShapeStage::Tint,
        }
    }
}

impl fmt::Display for ShapeStage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ShapeStage::Noise { slot } => write!(f, "noise#{slot}"),
            other => f.write_str(other.kind().name()),
        }
    }
}

/// What a material program is compiled for: the material's `transmit` and
/// `film` stages in order. The `source` chain is not part of it; it drives
/// the output's grain pass.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct MaterialShape {
    pub transmit: Vec<ShapeStage>,
    pub film: Vec<ShapeStage>,
}

impl MaterialShape {
    pub fn from_chains(chains: &Chains) -> Self {
        Self {
            transmit: chains.transmit.iter().map(ShapeStage::of).collect(),
            film: chains.film.iter().map(ShapeStage::of).collect(),
        }
    }

    /// Whether either chain holds a stage of `kind`.
    pub fn uses(&self, kind: StageKind) -> bool {
        self.stages().any(|stage| stage.kind() == kind)
    }

    fn stages(&self) -> impl Iterator<Item = ShapeStage> + '_ {
        self.transmit.iter().chain(&self.film).copied()
    }

    /// The noise slots of both chains, in reading order.
    fn noise_slots(&self) -> impl Iterator<Item = u8> + '_ {
        self.stages().filter_map(|stage| match stage {
            ShapeStage::Noise { slot } => Some(slot),
            _ => None,
        })
    }
}

impl fmt::Display for MaterialShape {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let list = |stages: &[ShapeStage]| {
            stages
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        };
        write!(
            f,
            "transmit [{}], film [{}]",
            list(&self.transmit),
            list(&self.film)
        )
    }
}

/// The rest program, or the one with the rigid tilt's view path compiled in
/// (docs/materials/render-pipeline.md#under-a-swing-the-rigid-tilt), bound
/// only while a swing runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MaterialVariant {
    Rest,
    View,
}

impl MaterialVariant {
    pub const ALL: [MaterialVariant; 2] = [MaterialVariant::Rest, MaterialVariant::View];

    pub const fn name(self) -> &'static str {
        match self {
            MaterialVariant::Rest => "rest",
            MaterialVariant::View => "view",
        }
    }
}

/// The texture samplers every material program declares.
pub(crate) const MATERIAL_TEXTURES: [&str; 5] = [
    "niri_tex_win",
    "niri_tex_bg",
    "niri_tex_bg_high",
    "niri_tex_backdrop",
    "niri_tex_backdrop_high",
];

const COMPONENTS: [char; NOISE_LAYERS] = ['x', 'y', 'z', 'w'];

/// One noise layer's arguments: its slot's amount and type, its scale when
/// `scale`, and its slot's seed offset.
fn noise_args(slot: u8, scale: bool) -> String {
    let c = COMPONENTS[usize::from(slot)];
    let scale = if scale {
        format!("mat_noise_scale.{c}, ")
    } else {
        String::new()
    };
    format!("mat_noise.{c}, mat_noise_type.{c}, {scale}NOISE_SEED_{slot}")
}

/// A run of adjacent `transmit` noise layers on the linear colour `c`. The
/// neutral check sits outside the conversion, and the layers share one
/// encode and one decode. The slot-0 layer alone at scale 1 keeps its own
/// arithmetic (`noise_colour_lone`), chosen while every other layer of the
/// material is inactive.
fn transmit_noise_run(shape: &MaterialShape, run: &[u8]) -> String {
    let amount = |slot: &u8| format!("mat_noise.{}", COMPONENTS[usize::from(*slot)]);
    let any_active = run
        .iter()
        .map(|slot| format!("{} > 0.0", amount(slot)))
        .collect::<Vec<_>>()
        .join(" || ");
    let mut layered = String::from("vec3 v = linearToSrgb(c);\nbool isLinear = false;\n");
    for slot in run {
        layered.push_str(&format!(
            "noise_colour_layer(v, isLinear, f, {});\n",
            noise_args(*slot, true)
        ));
    }
    layered.push_str("c = isLinear ? v : srgbToLinear(v);\n");
    let indent = |text: &str, by: usize| {
        text.lines()
            .map(|line| format!("{}{line}\n", " ".repeat(by)))
            .collect::<String>()
    };

    let mut out = format!("    if ({any_active}) {{\n");
    if run.contains(&0) {
        let mut lone = String::from("mat_noise_scale.x <= 1.0");
        for slot in shape.noise_slots().filter(|slot| *slot != 0) {
            lone.push_str(&format!(" && {} <= 0.0", amount(&slot)));
        }
        out.push_str(&format!("        if ({lone}) {{\n"));
        out.push_str(&format!(
            "            c = noise_colour_lone(c, f, {});\n",
            noise_args(0, false)
        ));
        out.push_str("        } else {\n");
        out.push_str(&indent(&layered, 12));
        out.push_str("        }\n");
    } else {
        out.push_str(&indent(&layered, 8));
    }
    out.push_str("    }\n");
    out
}

/// `chain_transmit`: the `transmit` stages in order on the averaged linear
/// backdrop. `setFragOptics` runs just before tint, which reads the
/// transmittance it computes, or last when the chain has no tint: `main`
/// reads the Fresnel term after the chain either way.
fn chain_transmit(shape: &MaterialShape) -> String {
    let mut body = String::new();
    let mut optics_set = false;
    let mut stages = shape.transmit.iter().peekable();
    while let Some(stage) = stages.next() {
        match stage {
            ShapeStage::Saturation => body.push_str("    c = saturation_colour(c, f, 0);\n"),
            ShapeStage::Tint => {
                body.push_str("    setFragOptics(f);\n    c = tint_colour(c, f, 0);\n");
                optics_set = true;
            }
            ShapeStage::Noise { slot } => {
                let mut run = vec![*slot];
                while let Some(ShapeStage::Noise { slot }) = stages.peek() {
                    run.push(*slot);
                    stages.next();
                }
                body.push_str(&transmit_noise_run(shape, &run));
            }
        }
    }
    if !optics_set {
        body.push_str("    setFragOptics(f);\n");
    }
    format!("vec3 chain_transmit(vec3 c, inout Frag f) {{\n{body}    return c;\n}}\n")
}

/// `chain_film`: the `film` stages in order on the encoded glass.
fn chain_film(shape: &MaterialShape) -> String {
    let mut body = String::new();
    for stage in &shape.film {
        match stage {
            ShapeStage::Noise { slot } => body.push_str(&format!(
                "    e = noise_colour_film(e, f, {});\n",
                noise_args(*slot, true)
            )),
            // The placement table admits only noise here.
            other => unreachable!("{other} is not a film stage"),
        }
    }
    format!("vec3 chain_film(vec3 e, Frag f) {{\n{body}    return e;\n}}\n")
}

/// The material fragment shader for `shape`: shared helpers, the geometry
/// prelude, the noise core when a chain uses noise, the optics the shape
/// carries, the fixed stages, the two chain functions and main. Markers
/// locate compile errors. The view variant defines `MATERIAL_VIEW` after the
/// precision line, so the rigid tilt's `#ifdef` blocks compile in.
pub(crate) fn material_source(shape: &MaterialShape, variant: MaterialVariant) -> String {
    let mut source = String::from("precision highp float;\n");
    if variant == MaterialVariant::View {
        source.push_str("#define MATERIAL_VIEW\n");
    }
    source.push_str("// ---- common\n");
    source.push_str(include_str!("material/common.frag"));
    source.push_str("\n// ---- prelude\n");
    source.push_str(include_str!("material/prelude.frag"));
    if shape.uses(StageKind::Noise) {
        source.push_str("\n// ---- noise core\n");
        source.push_str(include_str!("material/noise_core.frag"));
    }
    for entry in OPTICS.iter().filter(|entry| entry.in_shape(shape)) {
        source.push_str(&format!("\n// ---- optic: {}\n", entry.name));
        source.push_str(entry.glsl);
    }
    for stage in FIXED_STAGES {
        source.push_str(&format!("\n// ---- fixed stage: {}\n", stage.name));
        source.push_str(stage.glsl);
    }
    source.push_str("\n// ---- chains\n");
    source.push_str(&chain_transmit(shape));
    source.push_str(&chain_film(shape));
    source.push_str("\n// ---- main\n");
    source.push_str(include_str!("material/main.frag"));
    source
}

/// The uniforms a program of `shape` and `variant` declares: the shared ones,
/// the fixed stages', the carried optics', and for the view variant the five
/// view uniforms.
pub(crate) fn material_uniform_names(
    shape: &MaterialShape,
    variant: MaterialVariant,
) -> Vec<UniformName<'static>> {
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
    names.extend(optics::uniform_names(shape));
    if variant == MaterialVariant::View {
        names.extend([
            UniformName::new("mat_view_on", UniformType::_1i),
            UniformName::new("mat_view", UniformType::_4f),
            UniformName::new("mat_view_dir", UniformType::_2f),
            UniformName::new("mat_view_quad", UniformType::_4f),
            UniformName::new("mat_view_seed", UniformType::_4f),
        ]);
    }
    names
}

/// The two programs a tile of one shape draws with.
#[derive(Debug, Clone, PartialEq)]
pub struct ProgramPair {
    pub rest: ShaderProgram,
    pub view: ShaderProgram,
}

impl ProgramPair {
    pub fn get(&self, variant: MaterialVariant) -> &ShaderProgram {
        match variant {
            MaterialVariant::Rest => &self.rest,
            MaterialVariant::View => &self.view,
        }
    }
}

/// One program's identity in a context's cache.
pub type ProgramKey = (Rc<MaterialShape>, MaterialVariant);

/// How many programs a context keeps beyond the ones its current
/// configuration needs: the least recently needed go first.
pub const IDLE_PROGRAMS: usize = 32;

/// What compiles a material program. The renderer is the one in service; a
/// test substitutes a counting or failing one.
pub(crate) trait MaterialCompiler {
    fn compile(
        &mut self,
        shape: &MaterialShape,
        variant: MaterialVariant,
    ) -> Result<ShaderProgram, GlesError>;
}

#[cfg(test)]
thread_local! {
    /// Material programs the renderer compiled on this thread.
    static COMPILED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// A test's switch: while set, the text handed to the GL compiler is broken.
    static BROKEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Makes every material program the renderers on this thread compile from now
/// on fail in the GL compiler, or stops doing so.
#[cfg(test)]
pub(crate) fn break_compiles(broken: bool) {
    BROKEN.set(broken);
}

/// The number of material programs renderers on this thread compiled so far.
#[cfg(test)]
pub(crate) fn compiled_count() -> usize {
    COMPILED.get()
}

impl MaterialCompiler for GlesRenderer {
    fn compile(
        &mut self,
        shape: &MaterialShape,
        variant: MaterialVariant,
    ) -> Result<ShaderProgram, GlesError> {
        let _span = tracy_client::span!("material_programs::compile");
        #[cfg(test)]
        COMPILED.set(COMPILED.get() + 1);
        let source = material_source(shape, variant);
        #[cfg(test)]
        let source = if BROKEN.get() {
            format!("{source}\n#error broken for a test\n")
        } else {
            source
        };
        ShaderProgram::compile(
            self,
            &source,
            &material_uniform_names(shape, variant),
            &MATERIAL_TEXTURES,
        )
    }
}

/// A legal shape that failed to compile: a renderer defect, reported with
/// what it was compiling. No other order is substituted.
#[derive(Debug)]
pub struct PrepareError {
    pub shape: Rc<MaterialShape>,
    pub variant: MaterialVariant,
    pub error: GlesError,
}

impl fmt::Display for PrepareError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "the {} material program for {} failed to compile: {}",
            self.variant.name(),
            self.shape,
            self.error
        )
    }
}

impl std::error::Error for PrepareError {}

#[derive(Debug)]
struct Entry {
    program: ShaderProgram,
    /// When the pair was last part of the needed set.
    needed_at: u64,
}

/// One GL context's material programs: the pairs its current configuration
/// needs, which stay, and up to `IDLE_PROGRAMS` others. An element holds its
/// program for as long as it lives, whatever this cache keeps.
#[derive(Debug)]
pub struct MaterialPrograms {
    entries: HashMap<ProgramKey, Entry>,
    active: HashSet<ProgramKey>,
    clock: u64,
    /// How many programs outside the active set stay: `IDLE_PROGRAMS`, unless a
    /// test lowered it.
    idle: usize,
}

impl Default for MaterialPrograms {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            active: HashSet::new(),
            clock: 0,
            idle: IDLE_PROGRAMS,
        }
    }
}

impl MaterialPrograms {
    /// Lowers the idle bound, so a test on a real renderer fills it with a few
    /// compiles (each costs the driver seconds).
    #[cfg(test)]
    pub(crate) fn set_idle(&mut self, idle: usize) {
        self.idle = idle;
    }

    /// The pairs of `needed` this context has no program for.
    pub(crate) fn missing(&self, needed: &HashSet<ProgramKey>) -> Vec<ProgramKey> {
        needed
            .iter()
            .filter(|key| !self.entries.contains_key(*key))
            .cloned()
            .collect()
    }

    /// Makes `needed` the active set, taking in the programs `compiled` for the
    /// pairs it was missing, and lets go of the least recently needed programs
    /// beyond `IDLE_PROGRAMS` outside it.
    pub(crate) fn publish(
        &mut self,
        needed: &HashSet<ProgramKey>,
        compiled: Vec<(ProgramKey, ShaderProgram)>,
    ) {
        self.clock += 1;
        for (key, program) in compiled {
            self.entries.insert(
                key,
                Entry {
                    program,
                    needed_at: self.clock,
                },
            );
        }
        for key in needed {
            self.entries
                .get_mut(key)
                .expect("every needed pair is present")
                .needed_at = self.clock;
        }
        self.active = needed.clone();

        let mut idle: Vec<(u64, ProgramKey)> = self
            .entries
            .iter()
            .filter(|(key, _)| !self.active.contains(*key))
            .map(|(key, entry)| (entry.needed_at, key.clone()))
            .collect();
        if idle.len() > self.idle {
            idle.sort_by_key(|(needed_at, _)| *needed_at);
            for (_, key) in idle.drain(..idle.len() - self.idle) {
                self.entries.remove(&key);
            }
        }
    }

    /// Makes every pair in `needed` available and marks exactly those as the
    /// active set. On a compile failure nothing changes: the active set and
    /// its programs stay, and the pairs compiled for this call are released.
    pub(crate) fn prepare(
        &mut self,
        compiler: &mut impl MaterialCompiler,
        needed: &HashSet<ProgramKey>,
    ) -> Result<(), PrepareError> {
        let mut compiled = Vec::new();
        for key in self.missing(needed) {
            let (shape, variant) = &key;
            let program = compiler
                .compile(shape, *variant)
                .map_err(|error| PrepareError {
                    shape: shape.clone(),
                    variant: *variant,
                    error,
                })?;
            compiled.push((key, program));
        }
        self.publish(needed, compiled);
        Ok(())
    }

    /// The prepared program for `shape` and `variant`.
    pub fn get(
        &self,
        shape: &Rc<MaterialShape>,
        variant: MaterialVariant,
    ) -> Option<ShaderProgram> {
        self.entries
            .get(&(shape.clone(), variant))
            .map(|entry| entry.program.clone())
    }

    /// Both variants of `shape`, when both are prepared: a tile draws the
    /// rest program and, while a swing runs, the view variant, so one without
    /// the other is no material path.
    pub fn pair(&self, shape: &Rc<MaterialShape>) -> Option<ProgramPair> {
        Some(ProgramPair {
            rest: self.get(shape, MaterialVariant::Rest)?,
            view: self.get(shape, MaterialVariant::View)?,
        })
    }

    /// Whether both variants of `shape` are prepared.
    pub fn has(&self, shape: &Rc<MaterialShape>) -> bool {
        self.pair(shape).is_some()
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }
}

/// The pairs `config` needs: both variants of every material's shape.
pub fn needed_pairs(config: &Config) -> HashSet<ProgramKey> {
    let mut needed = HashSet::new();
    for material in &config.materials {
        let shape = Rc::new(MaterialShape::from_chains(&material.resolve().glass.chains));
        for variant in MaterialVariant::ALL {
            needed.insert((shape.clone(), variant));
        }
    }
    needed
}

/// The material programs of `renderer`'s GL context.
pub fn programs(renderer: &mut GlesRenderer) -> Rc<RefCell<MaterialPrograms>> {
    Shaders::get(renderer).material_programs.clone()
}

/// Prepares the programs `config` needs on `renderer`'s context, and retires
/// the programs the context no longer references.
pub fn prepare(renderer: &mut GlesRenderer, config: &Config) -> Result<(), PrepareError> {
    let _span = tracy_client::span!("material_programs::prepare");
    let programs = programs(renderer);
    let result = programs
        .borrow_mut()
        .prepare(renderer, &needed_pairs(config));
    RetireQueue::drain(renderer);
    result
}

#[cfg(test)]
mod tests {
    use niri_config::material::chains::Site;

    use super::*;

    fn shape(glass: &str) -> MaterialShape {
        let config =
            Config::parse_mem(&format!("material \"m\" {{ glass {{\n{glass}\n}}; }}\n")).unwrap();
        MaterialShape::from_chains(&config.materials[0].resolve().glass.chains)
    }

    /// The body of a generated chain function, one statement per line.
    fn chain_body(source: &str, name: &str) -> Vec<String> {
        let start = source
            .find(&format!("vec3 {name}("))
            .unwrap_or_else(|| panic!("{name} is not defined"));
        let body = &source[start..];
        let end = body.find("\n}\n").expect("the function ends");
        body[..end]
            .lines()
            .skip(1)
            .map(|line| line.trim().to_owned())
            .collect()
    }

    fn transmit(glass: &str) -> Vec<String> {
        chain_body(
            &material_source(&shape(glass), MaterialVariant::Rest),
            "chain_transmit",
        )
    }

    fn film(glass: &str) -> Vec<String> {
        chain_body(
            &material_source(&shape(glass), MaterialVariant::Rest),
            "chain_film",
        )
    }

    #[test]
    fn material_chain_program_shape_is_kinds_and_slots_without_values() {
        let written = shape(
            "source { noise 0.3; }\n\
             transmit { saturation 0.45; noise 0.03; tint; noise 0.02 type=\"fine\" scale=2; }\n\
             film { noise 0.02 slot=3; }",
        );
        assert_eq!(
            written,
            MaterialShape {
                transmit: vec![
                    ShapeStage::Saturation,
                    ShapeStage::Noise { slot: 0 },
                    ShapeStage::Tint,
                    ShapeStage::Noise { slot: 1 },
                ],
                film: vec![ShapeStage::Noise { slot: 3 }],
            }
        );
        assert_eq!(
            written.to_string(),
            "transmit [saturation, noise#0, tint, noise#1], film [noise#3]"
        );
        // Values, the noise type among them, are not in it; neither is the
        // source chain.
        assert_eq!(
            written,
            shape(
                "transmit { saturation 2; noise 1 type=\"lightness\" scale=8; tint; noise 0; }\n\
                 film { noise 0.5 type=\"fine\" slot=3; }"
            )
        );
        // Order and slots are.
        assert_ne!(
            shape("transmit { saturation 1; tint; }"),
            shape("transmit { tint; saturation 1; }")
        );
        assert_ne!(
            shape("transmit { noise 0.1 slot=0; tint; }"),
            shape("transmit { noise 0.1 slot=1; tint; }")
        );
        // An absent transmit block and its default written out are one shape.
        assert_eq!(
            shape(""),
            shape("transmit { saturation 1; noise 0; tint; }")
        );
        assert_eq!(
            MaterialShape::from_chains(&Chains::default()).transmit,
            vec![
                ShapeStage::Saturation,
                ShapeStage::Noise { slot: 0 },
                ShapeStage::Tint
            ]
        );
        let _ = Site::Source;
    }

    #[test]
    fn material_chain_program_text_is_deterministic() {
        let a = shape("transmit { saturation 1; noise 0.1; tint; }\nfilm { noise 0.1; }");
        for variant in MaterialVariant::ALL {
            assert_eq!(material_source(&a, variant), material_source(&a, variant));
            assert_eq!(
                material_source(&a, variant),
                material_source(&a.clone(), variant)
            );
        }
        assert_ne!(
            material_source(&a, MaterialVariant::Rest),
            material_source(&a, MaterialVariant::View)
        );
    }

    #[test]
    fn material_chain_program_default_order_is_todays_call_sequence() {
        assert_eq!(
            transmit(""),
            [
                "c = saturation_colour(c, f, 0);",
                "if (mat_noise.x > 0.0) {",
                "if (mat_noise_scale.x <= 1.0) {",
                "c = noise_colour_lone(c, f, mat_noise.x, mat_noise_type.x, NOISE_SEED_0);",
                "} else {",
                "vec3 v = linearToSrgb(c);",
                "bool isLinear = false;",
                "noise_colour_layer(v, isLinear, f, mat_noise.x, mat_noise_type.x, \
                 mat_noise_scale.x, NOISE_SEED_0);",
                "c = isLinear ? v : srgbToLinear(v);",
                "}",
                "}",
                "setFragOptics(f);",
                "c = tint_colour(c, f, 0);",
                "return c;",
            ]
        );
        assert_eq!(film(""), ["return e;"]);
    }

    #[test]
    fn material_chain_program_calls_follow_the_written_order() {
        // Tint first: the transmittance is computed before it, once.
        assert_eq!(
            transmit("transmit { tint; saturation 0; }"),
            [
                "setFragOptics(f);",
                "c = tint_colour(c, f, 0);",
                "c = saturation_colour(c, f, 0);",
                "return c;",
            ]
        );
        assert_eq!(
            transmit("transmit { saturation 0; tint; }"),
            [
                "c = saturation_colour(c, f, 0);",
                "setFragOptics(f);",
                "c = tint_colour(c, f, 0);",
                "return c;",
            ]
        );
    }

    #[test]
    fn material_chain_program_adjacent_noise_layers_share_one_conversion() {
        let body = transmit("transmit { noise 0.1 slot=1; noise 0.1 slot=3; tint; }");
        assert_eq!(
            body,
            [
                "if (mat_noise.y > 0.0 || mat_noise.w > 0.0) {",
                "vec3 v = linearToSrgb(c);",
                "bool isLinear = false;",
                "noise_colour_layer(v, isLinear, f, mat_noise.y, mat_noise_type.y, \
                 mat_noise_scale.y, NOISE_SEED_1);",
                "noise_colour_layer(v, isLinear, f, mat_noise.w, mat_noise_type.w, \
                 mat_noise_scale.w, NOISE_SEED_3);",
                "c = isLinear ? v : srgbToLinear(v);",
                "}",
                "setFragOptics(f);",
                "c = tint_colour(c, f, 0);",
                "return c;",
            ]
        );
    }

    #[test]
    fn material_chain_program_a_noise_run_split_by_tint_is_two_runs() {
        let body =
            transmit("transmit { noise 0.1; tint; noise 0.1; }\nfilm { noise 0.1; noise 0.2; }");
        assert_eq!(
            body,
            [
                "if (mat_noise.x > 0.0) {",
                // The lone path only while every other layer is inactive.
                "if (mat_noise_scale.x <= 1.0 && mat_noise.y <= 0.0 && mat_noise.z <= 0.0 \
                 && mat_noise.w <= 0.0) {",
                "c = noise_colour_lone(c, f, mat_noise.x, mat_noise_type.x, NOISE_SEED_0);",
                "} else {",
                "vec3 v = linearToSrgb(c);",
                "bool isLinear = false;",
                "noise_colour_layer(v, isLinear, f, mat_noise.x, mat_noise_type.x, \
                 mat_noise_scale.x, NOISE_SEED_0);",
                "c = isLinear ? v : srgbToLinear(v);",
                "}",
                "}",
                "setFragOptics(f);",
                "c = tint_colour(c, f, 0);",
                "if (mat_noise.y > 0.0) {",
                "vec3 v = linearToSrgb(c);",
                "bool isLinear = false;",
                "noise_colour_layer(v, isLinear, f, mat_noise.y, mat_noise_type.y, \
                 mat_noise_scale.y, NOISE_SEED_1);",
                "c = isLinear ? v : srgbToLinear(v);",
                "}",
                "return c;",
            ]
        );
        assert_eq!(
            film("transmit { noise 0.1; tint; noise 0.1; }\nfilm { noise 0.1; noise 0.2; }"),
            [
                "e = noise_colour_film(e, f, mat_noise.z, mat_noise_type.z, mat_noise_scale.z, \
                 NOISE_SEED_2);",
                "e = noise_colour_film(e, f, mat_noise.w, mat_noise_type.w, mat_noise_scale.w, \
                 NOISE_SEED_3);",
                "return e;",
            ]
        );
    }

    #[test]
    fn material_chain_program_an_empty_chain_is_the_identity() {
        // No colour stage: the transmitted colour passes through, and the
        // Fresnel term main reads is still computed.
        assert_eq!(transmit("transmit { }"), ["setFragOptics(f);", "return c;"]);
        assert_eq!(film("transmit { }"), ["return e;"]);
    }

    fn declared(shape: &MaterialShape, variant: MaterialVariant) -> Vec<String> {
        material_uniform_names(shape, variant)
            .into_iter()
            .map(|name| name.name.into_owned())
            .collect()
    }

    #[test]
    fn material_chain_program_leaves_out_unused_colour_code_and_uniforms() {
        let colour_uniforms = [
            "mat_saturation",
            "mat_noise",
            "mat_noise_type",
            "mat_noise_scale",
        ];
        let colour_code = [
            "saturation_colour(",
            "noise_colour_layer(",
            "noise_colour_lone(",
            "noise_colour_film(",
            "tint_colour(",
            "noiseValue(",
            "NOISE_SEED_0",
        ];
        let empty = shape("transmit { }");
        for variant in MaterialVariant::ALL {
            let source = material_source(&empty, variant);
            for token in colour_code.iter().chain(&colour_uniforms) {
                assert!(!source.contains(token), "{}: {token}", variant.name());
            }
            let names = declared(&empty, variant);
            for uniform in colour_uniforms {
                assert!(!names.iter().any(|name| name == uniform), "{uniform}");
            }
        }

        // Each stage brings its own code and uniforms and nothing else's.
        for (glass, present, absent) in [
            (
                "transmit { saturation 0.5; }",
                vec!["saturation_colour(", "uniform float mat_saturation;"],
                vec!["noise_colour_layer(", "tint_colour(", "mat_noise"],
            ),
            (
                "transmit { tint; }",
                vec!["vec3 tint_colour("],
                vec![
                    "saturation_colour(",
                    "mat_saturation",
                    "mat_noise",
                    "noiseValue(",
                ],
            ),
            (
                "transmit { }\nfilm { noise 0.2; }",
                vec![
                    "noise_colour_film(",
                    "uniform vec4 mat_noise;",
                    "uniform vec4 mat_noise_type;",
                    "uniform vec4 mat_noise_scale;",
                    "float noiseValue(",
                ],
                vec!["saturation_colour(", "tint_colour(", "mat_saturation"],
            ),
        ] {
            let shape = shape(glass);
            for variant in MaterialVariant::ALL {
                let source = material_source(&shape, variant);
                for token in &present {
                    assert!(source.contains(token), "{glass}: {token} is missing");
                }
                for token in &absent {
                    assert!(!source.contains(token), "{glass}: {token} is present");
                }
            }
        }
        // No program takes the old site vector.
        let all = shape("transmit { saturation 1; noise 0; tint; }\nfilm { noise 0; }");
        assert!(!material_source(&all, MaterialVariant::Rest).contains("mat_noise_site"));
        assert_eq!(
            declared(&all, MaterialVariant::Rest)
                .iter()
                .filter(|name| name.starts_with("mat_noise") || *name == "mat_saturation")
                .collect::<Vec<_>>(),
            [
                "mat_saturation",
                "mat_noise",
                "mat_noise_type",
                "mat_noise_scale"
            ]
        );
    }

    #[test]
    fn material_chain_program_declares_each_uniform_once_and_in_its_text() {
        for glass in [
            "",
            "transmit { }",
            "transmit { tint; saturation 1; }\nfilm { noise 0.1; }",
        ] {
            let shape = shape(glass);
            for variant in MaterialVariant::ALL {
                let names = declared(&shape, variant);
                let unique: HashSet<_> = names.iter().collect();
                assert_eq!(unique.len(), names.len(), "{glass}");
                let source = material_source(&shape, variant);
                for name in &names {
                    assert!(
                        source.contains(&format!(" {name};")),
                        "{glass} ({}): {name} is uploaded but not declared",
                        variant.name()
                    );
                }
                assert_eq!(
                    names.iter().any(|name| name.starts_with("mat_view")),
                    variant == MaterialVariant::View,
                    "{glass}"
                );
            }
        }
    }

    /// A compiler that counts, and fails the pairs it is told to.
    #[derive(Default)]
    struct Counting {
        compiled: Vec<(MaterialShape, MaterialVariant)>,
        fail: Option<MaterialVariant>,
        retired: RetireQueue,
    }

    impl MaterialCompiler for Counting {
        fn compile(
            &mut self,
            shape: &MaterialShape,
            variant: MaterialVariant,
        ) -> Result<ShaderProgram, GlesError> {
            if self.fail == Some(variant) {
                return Err(GlesError::ShaderCompileError);
            }
            self.compiled.push((shape.clone(), variant));
            let id = self.compiled.len() as u32 * 2;
            Ok(ShaderProgram::fake(id, id + 1, self.retired.clone()))
        }
    }

    fn pairs(shapes: &[&Rc<MaterialShape>]) -> HashSet<ProgramKey> {
        shapes
            .iter()
            .flat_map(|shape| MaterialVariant::ALL.map(|variant| ((*shape).clone(), variant)))
            .collect()
    }

    #[test]
    fn material_chain_program_cache_shares_equal_shapes_and_keeps_variants_apart() {
        let mut compiler = Counting::default();
        let mut programs = MaterialPrograms::default();
        let a = Rc::new(shape("transmit { saturation 1; tint; }"));
        // The same shape resolved from another definition.
        let a_again = Rc::new(shape("transmit { saturation 0.2; tint; }"));
        let b = Rc::new(shape("transmit { tint; saturation 1; }"));

        programs
            .prepare(&mut compiler, &pairs(&[&a, &a_again]))
            .unwrap();
        assert_eq!(compiler.compiled.len(), 2, "one rest and one view program");
        assert_eq!(
            programs.get(&a, MaterialVariant::Rest),
            programs.get(&a_again, MaterialVariant::Rest)
        );
        assert_eq!(
            programs.get(&a, MaterialVariant::View),
            programs.get(&a_again, MaterialVariant::View)
        );
        assert_ne!(
            programs.get(&a, MaterialVariant::Rest),
            programs.get(&a, MaterialVariant::View)
        );
        assert!(programs.has(&a) && !programs.has(&b));
        assert_eq!(programs.get(&b, MaterialVariant::Rest), None);

        // Preparing the same set again compiles nothing.
        programs.prepare(&mut compiler, &pairs(&[&a])).unwrap();
        assert_eq!(compiler.compiled.len(), 2);

        // A second context has its own programs.
        let mut other_context = MaterialPrograms::default();
        other_context.prepare(&mut compiler, &pairs(&[&a])).unwrap();
        assert_eq!(compiler.compiled.len(), 4);
        assert_ne!(
            programs.get(&a, MaterialVariant::Rest),
            other_context.get(&a, MaterialVariant::Rest)
        );
    }

    #[test]
    fn material_chain_program_cache_keeps_the_old_set_when_a_variant_fails() {
        let mut compiler = Counting::default();
        let mut programs = MaterialPrograms::default();
        let a = Rc::new(shape("transmit { saturation 1; tint; }"));
        let b = Rc::new(shape("transmit { tint; saturation 1; }"));
        programs.prepare(&mut compiler, &pairs(&[&a])).unwrap();
        let rest = programs.get(&a, MaterialVariant::Rest);

        compiler.fail = Some(MaterialVariant::View);
        let error = programs
            .prepare(&mut compiler, &pairs(&[&b]))
            .expect_err("the view program fails");
        assert_eq!(error.variant, MaterialVariant::View);
        assert_eq!(error.shape, b);
        assert_eq!(
            error.to_string(),
            "the view material program for transmit [tint, saturation], film [] failed to \
             compile: Failed to compile Shader"
        );
        // The active set and its programs are untouched, and nothing of the
        // rejected candidate is left behind.
        assert!(programs.has(&a) && !programs.has(&b));
        assert_eq!(programs.get(&a, MaterialVariant::Rest), rest);
        assert_eq!(programs.get(&b, MaterialVariant::Rest), None);
        assert_eq!(programs.len(), 2);
    }

    #[test]
    fn material_chain_program_cache_keeps_active_pairs_and_a_bounded_idle_set() {
        let mut compiler = Counting::default();
        let mut programs = MaterialPrograms::default();
        // Distinct shapes: one written transmit layer per slot pattern and length.
        let shapes: Vec<Rc<MaterialShape>> = (0..IDLE_PROGRAMS + 4)
            .map(|i| {
                Rc::new(MaterialShape {
                    transmit: vec![ShapeStage::Saturation; i % 7 + 1],
                    film: vec![ShapeStage::Noise { slot: 0 }; i / 7],
                })
            })
            .collect();
        assert_eq!(shapes.iter().collect::<HashSet<_>>().len(), shapes.len());

        // Each shape is needed alone, in turn; only the rest variant, so one
        // program per shape.
        let only =
            |shape: &Rc<MaterialShape>| HashSet::from([(shape.clone(), MaterialVariant::Rest)]);
        for shape in &shapes {
            programs.prepare(&mut compiler, &only(shape)).unwrap();
        }
        // The active pair and the 32 most recently needed others stay.
        assert_eq!(programs.len(), IDLE_PROGRAMS + 1);
        let last = shapes.last().unwrap();
        assert!(programs.get(last, MaterialVariant::Rest).is_some());
        for evicted in &shapes[..3] {
            assert_eq!(programs.get(evicted, MaterialVariant::Rest), None);
        }
        assert!(programs.get(&shapes[3], MaterialVariant::Rest).is_some());

        // A cached shape comes back without a compile, even with the idle
        // set full.
        let before = compiler.compiled.len();
        programs.prepare(&mut compiler, &only(&shapes[10])).unwrap();
        assert_eq!(compiler.compiled.len(), before);
        // An evicted one compiles again.
        programs.prepare(&mut compiler, &only(&shapes[0])).unwrap();
        assert_eq!(compiler.compiled.len(), before + 1);
        // The active set is never evicted, however large.
        let all: HashSet<ProgramKey> = shapes
            .iter()
            .map(|shape| (shape.clone(), MaterialVariant::Rest))
            .collect();
        programs.prepare(&mut compiler, &all).unwrap();
        assert!(shapes
            .iter()
            .all(|shape| programs.get(shape, MaterialVariant::Rest).is_some()));
    }

    #[test]
    fn material_chain_program_an_element_keeps_its_program_past_eviction() {
        let mut compiler = Counting::default();
        let mut programs = MaterialPrograms::default();
        let a = Rc::new(shape("transmit { saturation 1; tint; }"));
        programs
            .prepare(
                &mut compiler,
                &HashSet::from([(a.clone(), MaterialVariant::Rest)]),
            )
            .unwrap();
        let held = programs.get(&a, MaterialVariant::Rest).unwrap();

        // Push it out of the cache.
        for i in 0..=IDLE_PROGRAMS {
            let other = Rc::new(MaterialShape {
                transmit: vec![ShapeStage::Tint; i + 2],
                film: Vec::new(),
            });
            programs
                .prepare(
                    &mut compiler,
                    &HashSet::from([(other, MaterialVariant::Rest)]),
                )
                .unwrap();
        }
        assert_eq!(programs.get(&a, MaterialVariant::Rest), None);
        // The evicted programs were retired; the held one was not.
        let (normal, debug) = held.handles();
        assert!(!compiler.retired.pending().contains(&normal));
        // Its last release queues both handles once, with no GL context
        // involved.
        let before = compiler.retired.pending().len();
        drop(held);
        let pending = compiler.retired.pending();
        assert_eq!(pending.len(), before + 2);
        assert_eq!(
            pending.iter().filter(|id| **id == normal).count()
                + pending.iter().filter(|id| **id == debug).count(),
            2
        );
    }
}
