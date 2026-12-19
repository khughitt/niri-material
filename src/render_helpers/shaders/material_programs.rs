//! The material programs: one per colour-chain shape and variant, generated
//! from the shape and kept per GL context
//! (docs/materials/render-pipeline.md#colour-chains-and-programs).
//!
//! A shape is the ordered stage kinds and noise slots of a material's
//! `transmit` and `film` chains, without their values. Program text is a pure
//! function of the shape and the variant: the shared files, the GLSL of the
//! colour stages the shape uses, the fixed stages, two generated chain
//! functions and the skeleton `main`. Programs are prepared before the
//! configuration that needs them applies, never inside a draw: at start-up
//! waiting for the driver, on a reload in the background where the driver
//! has compiler threads.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::rc::Rc;

use niri_config::material::chains::StageKind;
use niri_config::material::ResolvedMaterial;
use niri_config::{Chains, ColourStage, Config, NOISE_LAYERS};
use smithay::backend::renderer::gles::{GlesError, GlesRenderer, UniformName, UniformType};

use super::Shaders;
use crate::render_helpers::material::optics::{self, FIXED_STAGES, OPTICS};
use crate::render_helpers::shader_element::{IssuedProgram, RetireQueue, ShaderProgram};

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
/// material is inactive, its `source` layers included.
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
        lone.push_str(" && mat_noise_source <= 0.0");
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

/// The programs a tile of one shape draws with: the rest program, and the view variant
/// where a material of the configuration can swing.
#[derive(Debug, Clone, PartialEq)]
pub struct ProgramPair {
    pub rest: ShaderProgram,
    pub view: Option<ShaderProgram>,
}

/// One program's identity in a context's cache.
pub type ProgramKey = (Rc<MaterialShape>, MaterialVariant);

/// How many programs a context keeps beyond the ones its current
/// configuration needs: the least recently needed go first.
pub const IDLE_PROGRAMS: usize = 32;

/// What compiles a material program, in three steps so that a driver with
/// compiler threads does the work off the caller's thread. The renderer is
/// the one in service; a test substitutes a counting, stalling or failing one.
pub(crate) trait MaterialCompiler {
    /// A program on its way: issued, with no status read. Dropping it gives
    /// the program up.
    type Issued;

    /// Makes the compile and link calls and reads no status.
    fn issue(
        &mut self,
        shape: &MaterialShape,
        variant: MaterialVariant,
    ) -> Result<Self::Issued, GlesError>;

    /// Whether the driver is done with `issued`, so that `finish` will not
    /// wait for it. Always true where the driver cannot say.
    fn is_complete(&mut self, issued: &Self::Issued) -> bool;

    /// Reads the link status and the uniform locations, or the driver's error.
    fn finish(&mut self, issued: Self::Issued) -> Result<ShaderProgram, GlesError>;
}

/// Switches and counters a test sets on the renderers of its thread.
#[cfg(test)]
pub(crate) mod hooks {
    use std::cell::Cell;

    thread_local! {
        static ISSUED: Cell<usize> = const { Cell::new(0) };
        static FINISHED: Cell<usize> = const { Cell::new(0) };
        static BROKEN: Cell<bool> = const { Cell::new(false) };
        static BROKEN_DEBUG: Cell<bool> = const { Cell::new(false) };
        static BROKEN_VIEW: Cell<bool> = const { Cell::new(false) };
        static STALLS: Cell<usize> = const { Cell::new(0) };
        static VIEW_ONLY_TO_SWING: Cell<bool> = const { Cell::new(false) };
    }

    /// Makes every material program issued from now on fail in the GL
    /// compiler, or stops doing so.
    pub(crate) fn break_compiles(broken: bool) {
        BROKEN.set(broken);
    }

    /// Makes the debug link of every material program issued from now on
    /// fail, its normal link staying sound, or stops doing so.
    pub(crate) fn break_debug_links(broken: bool) {
        BROKEN_DEBUG.set(broken);
    }

    /// Makes the view variant of every material program issued from now on
    /// fail, the rest program staying sound, or stops doing so.
    pub(crate) fn break_view_programs(broken: bool) {
        BROKEN_VIEW.set(broken);
    }

    /// Makes the next `polls` completion checks say the driver is still at
    /// work.
    pub(crate) fn stall_completion(polls: usize) {
        STALLS.set(polls);
    }

    /// A pose hook can arrive at any moment of a test, so tests prepare the
    /// view variant of every material. With `only` they prepare it as the
    /// service does: where a material of the configuration can swing.
    pub(crate) fn view_only_to_swing(only: bool) {
        VIEW_ONLY_TO_SWING.set(only);
    }

    /// The number of material programs issued on this thread so far.
    pub(crate) fn issued_count() -> usize {
        ISSUED.get()
    }

    /// The number of material programs finished on this thread so far.
    pub(crate) fn finished_count() -> usize {
        FINISHED.get()
    }

    pub(super) fn issuing(source: String) -> String {
        ISSUED.set(ISSUED.get() + 1);
        if BROKEN.get() {
            format!("{source}\n#error broken for a test\n")
        } else if BROKEN_DEBUG.get() {
            format!("{source}\n#ifdef DEBUG_FLAGS\n#error broken for a test\n#endif\n")
        } else if BROKEN_VIEW.get() {
            format!("{source}\n#ifdef MATERIAL_VIEW\n#error broken for a test\n#endif\n")
        } else {
            source
        }
    }

    pub(super) fn finishing() {
        FINISHED.set(FINISHED.get() + 1);
    }

    pub(super) fn stalled() -> bool {
        let stalls = STALLS.get();
        STALLS.set(stalls.saturating_sub(1));
        stalls > 0
    }

    pub(super) fn view_always() -> bool {
        !VIEW_ONLY_TO_SWING.get()
    }
}

impl MaterialCompiler for GlesRenderer {
    type Issued = IssuedProgram;

    fn issue(
        &mut self,
        shape: &MaterialShape,
        variant: MaterialVariant,
    ) -> Result<IssuedProgram, GlesError> {
        let _span = tracy_client::span!("material_programs::issue");
        let source = material_source(shape, variant);
        #[cfg(test)]
        let source = hooks::issuing(source);
        ShaderProgram::issue(
            self,
            &source,
            &material_uniform_names(shape, variant),
            &MATERIAL_TEXTURES,
            format!("the {} material program for {shape}", variant.name()),
        )
    }

    fn is_complete(&mut self, issued: &IssuedProgram) -> bool {
        #[cfg(test)]
        if hooks::stalled() {
            return false;
        }
        issued.is_complete(self)
    }

    fn finish(&mut self, issued: IssuedProgram) -> Result<ShaderProgram, GlesError> {
        let _span = tracy_client::span!("material_programs::finish");
        #[cfg(test)]
        hooks::finishing();
        issued.finish(self)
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

impl PrepareError {
    fn of(key: &ProgramKey, error: GlesError) -> Self {
        Self {
            shape: key.0.clone(),
            variant: key.1,
            error,
        }
    }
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

impl PrepareError {
    /// The error with the materials of `config`, the candidate it was
    /// preparing, that draw with the failed program: every material of its
    /// shape, since one shape's programs are shared.
    pub fn report(&self, config: &Config) -> String {
        let names: Vec<String> = config
            .materials
            .iter()
            .filter(|material| {
                MaterialShape::from_chains(&material.resolve().glass.chains) == *self.shape
            })
            .map(|material| format!("{:?}", material.name))
            .collect();
        format!("{self}; materials {}", names.join(", "))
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
    /// active set, waiting for the driver: every missing program is issued,
    /// then each is finished. On a failure nothing changes: the active set
    /// and its programs stay, and the programs of this call are given up.
    #[cfg(test)]
    pub(crate) fn prepare<C: MaterialCompiler>(
        &mut self,
        compiler: &mut C,
        needed: &HashSet<ProgramKey>,
    ) -> Result<(), PrepareError> {
        let mut preparation = Preparation::start(self, compiler, needed.clone(), None)?;
        preparation.finish_all(compiler)?;
        preparation.publish(self);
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

    /// The programs of `shape`, when its rest program is prepared. The view
    /// variant comes with it where the configuration needs it: one kept from
    /// an earlier configuration as an idle entry is not handed out, so what a
    /// swing draws never depends on what happens to be cached.
    pub fn pair(&self, shape: &Rc<MaterialShape>) -> Option<ProgramPair> {
        let view = (shape.clone(), MaterialVariant::View);
        Some(ProgramPair {
            rest: self.get(shape, MaterialVariant::Rest)?,
            view: self
                .active
                .contains(&view)
                .then(|| self.get(shape, MaterialVariant::View))
                .flatten(),
        })
    }

    /// Whether the rest program of `shape` is prepared.
    pub fn has(&self, shape: &Rc<MaterialShape>) -> bool {
        self.pair(shape).is_some()
    }

    /// The pairs the current configuration needs.
    #[cfg(test)]
    pub(crate) fn active(&self) -> &HashSet<ProgramKey> {
        &self.active
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }
}

/// The programs a candidate configuration needs and a context lacks, from
/// issue to finish. The context's cache is untouched until `publish`, and
/// dropping the preparation gives its programs up: nothing of a rejected or
/// superseded candidate stays behind.
#[derive(Debug)]
pub(crate) struct Preparation<I> {
    needed: HashSet<ProgramKey>,
    issued: VecDeque<(ProgramKey, I)>,
    finished: Vec<(ProgramKey, ShaderProgram)>,
}

impl<I> Preparation<I> {
    /// Issues the pairs of `needed` that `programs` lacks, rest programs
    /// first. `previous` is a preparation on the same context given up for
    /// this one: its in-flight and finished programs are taken over where
    /// `needed` wants them too, and the others are dropped.
    pub(crate) fn start<C: MaterialCompiler<Issued = I>>(
        programs: &MaterialPrograms,
        compiler: &mut C,
        needed: HashSet<ProgramKey>,
        previous: Option<Self>,
    ) -> Result<Self, PrepareError> {
        let mut missing: HashSet<ProgramKey> = programs.missing(&needed).into_iter().collect();
        let mut issued = VecDeque::new();
        let mut finished = Vec::new();
        if let Some(previous) = previous {
            issued.extend(
                previous
                    .issued
                    .into_iter()
                    .filter(|(key, _)| missing.remove(key)),
            );
            finished.extend(
                previous
                    .finished
                    .into_iter()
                    .filter(|(key, _)| missing.remove(key)),
            );
        }
        let mut missing: Vec<ProgramKey> = missing.into_iter().collect();
        missing.sort_by_cached_key(|(shape, variant)| {
            (*variant == MaterialVariant::View, shape.to_string())
        });
        for key in missing {
            let program = compiler
                .issue(&key.0, key.1)
                .map_err(|error| PrepareError::of(&key, error))?;
            issued.push_back((key, program));
        }
        Ok(Self {
            needed,
            issued,
            finished,
        })
    }

    /// Whether the driver is done with every issued program, so that no
    /// `finish_one` waits for it.
    pub(crate) fn is_complete<C: MaterialCompiler<Issued = I>>(&self, compiler: &mut C) -> bool {
        self.issued
            .iter()
            .all(|(_, issued)| compiler.is_complete(issued))
    }

    /// Finishes the next issued program, and says whether more are left.
    pub(crate) fn finish_one<C: MaterialCompiler<Issued = I>>(
        &mut self,
        compiler: &mut C,
    ) -> Result<bool, PrepareError> {
        if let Some((key, issued)) = self.issued.pop_front() {
            let program = compiler
                .finish(issued)
                .map_err(|error| PrepareError::of(&key, error))?;
            self.finished.push((key, program));
        }
        Ok(!self.issued.is_empty())
    }

    /// Finishes every issued program, waiting for the driver where it is
    /// still at work.
    pub(crate) fn finish_all<C: MaterialCompiler<Issued = I>>(
        &mut self,
        compiler: &mut C,
    ) -> Result<(), PrepareError> {
        while self.finish_one(compiler)? {}
        Ok(())
    }

    /// Makes the needed set `programs`' active one, with the finished
    /// programs. Every program must be finished.
    pub(crate) fn publish(self, programs: &mut MaterialPrograms) {
        assert!(self.issued.is_empty(), "every issued program is finished");
        programs.publish(&self.needed, self.finished);
    }
}

/// Whether a tile can be drawn under a pose in a configuration of
/// `materials`: a response of one of them swings a tile on focus gain. The
/// swing is snapshotted on the tile and outlives a swap to another material (a
/// focus rule's), so every material's shape can come to draw it.
fn can_swing(materials: &[ResolvedMaterial]) -> bool {
    #[cfg(test)]
    if hooks::view_always() {
        return true;
    }
    materials.iter().any(|material| {
        material
            .responses
            .iter()
            .any(|(_, response)| response.view_tilt != 0.)
    })
}

/// The pairs `config` needs: the rest program of every material's shape, and
/// every shape's view variant where one material can swing.
pub fn needed_pairs(config: &Config) -> HashSet<ProgramKey> {
    let materials: Vec<ResolvedMaterial> = config.materials.iter().map(|m| m.resolve()).collect();
    let view = can_swing(&materials);
    let mut needed = HashSet::new();
    for material in &materials {
        let shape = Rc::new(MaterialShape::from_chains(&material.glass.chains));
        needed.insert((shape.clone(), MaterialVariant::Rest));
        if view {
            needed.insert((shape, MaterialVariant::View));
        }
    }
    needed
}

/// The material programs of `renderer`'s GL context.
pub fn programs(renderer: &mut GlesRenderer) -> Rc<RefCell<MaterialPrograms>> {
    Shaders::get(renderer).material_programs.clone()
}

/// A candidate configuration's programs in preparation on one GL context.
#[derive(Debug)]
pub struct PendingPrograms {
    /// The cache of the context the programs were issued on.
    programs: Rc<RefCell<MaterialPrograms>>,
    preparation: Preparation<IssuedProgram>,
}

/// How far `PendingPrograms::advance` got.
#[derive(Debug)]
pub enum Progress {
    /// The driver is still compiling; nothing was waited for.
    Compiling(PendingPrograms),
    /// One program was finished and more are left.
    Finishing(PendingPrograms),
    /// Every program is prepared and the candidate's set is the active one.
    Ready,
}

impl PendingPrograms {
    /// Issues the programs `config` needs and `renderer`'s context lacks.
    /// `previous` is the preparation of a candidate this one replaces: what it
    /// has in flight on the same context is taken over where `config` needs
    /// it too, and the rest is given up.
    pub fn begin(
        renderer: &mut GlesRenderer,
        config: &Config,
        previous: Option<PendingPrograms>,
    ) -> Result<Self, PrepareError> {
        let _span = tracy_client::span!("material_programs::begin");
        let programs = programs(renderer);
        let previous = previous
            .filter(|previous| Rc::ptr_eq(&previous.programs, &programs))
            .map(|previous| previous.preparation);
        let preparation =
            Preparation::start(&programs.borrow(), renderer, needed_pairs(config), previous);
        RetireQueue::drain(renderer);
        Ok(Self {
            programs,
            preparation: preparation?,
        })
    }

    /// Whether no program is left that the driver is still compiling.
    pub fn is_complete(&self, renderer: &mut GlesRenderer) -> bool {
        self.preparation.is_complete(renderer)
    }

    /// One step of a preparation spread over event-loop passes: nothing while
    /// the driver compiles, then one finished program per call, then the
    /// candidate's set published. `overdue` finishes everything in this call,
    /// waiting for the driver. A `renderer` on another context than the one
    /// the programs were issued on (a replaced one) starts over there. On a
    /// failure the candidate's programs are given up and the context's
    /// active set stays.
    pub fn advance(
        self,
        renderer: &mut GlesRenderer,
        config: &Config,
        overdue: bool,
    ) -> Result<Progress, PrepareError> {
        let progress = self.advance_on(renderer, config, overdue);
        RetireQueue::drain(renderer);
        progress
    }

    fn advance_on(
        mut self,
        renderer: &mut GlesRenderer,
        config: &Config,
        overdue: bool,
    ) -> Result<Progress, PrepareError> {
        if !Rc::ptr_eq(&self.programs, &programs(renderer)) {
            self = Self::begin(renderer, config, None)?;
        }
        if !overdue {
            if !self.preparation.is_complete(renderer) {
                return Ok(Progress::Compiling(self));
            }
            if self.preparation.finish_one(renderer)? {
                return Ok(Progress::Finishing(self));
            }
        }
        self.finish_on(renderer).map(|()| Progress::Ready)
    }

    fn finish_on(self, renderer: &mut GlesRenderer) -> Result<(), PrepareError> {
        let Self {
            programs,
            mut preparation,
        } = self;
        preparation.finish_all(renderer)?;
        preparation.publish(&mut programs.borrow_mut());
        Ok(())
    }

    /// Finishes every program, waiting for the driver, and publishes the
    /// candidate's set.
    pub fn finish(self, renderer: &mut GlesRenderer) -> Result<(), PrepareError> {
        let finished = self.finish_on(renderer);
        RetireQueue::drain(renderer);
        finished
    }
}

/// Prepares the programs `config` needs on `renderer`'s context before
/// anything draws with them, waiting for the driver: every missing program is
/// issued, then each is finished. Retires the programs the context no longer
/// references.
pub fn prepare(renderer: &mut GlesRenderer, config: &Config) -> Result<(), PrepareError> {
    let _span = tracy_client::span!("material_programs::prepare");
    PendingPrograms::begin(renderer, config, None)?.finish(renderer)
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
                // The lone path only while no source layer of the material is active.
                "if (mat_noise_scale.x <= 1.0 && mat_noise_source <= 0.0) {",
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
                 && mat_noise.w <= 0.0 && mat_noise_source <= 0.0) {",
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
            "mat_noise_source",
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
                    "uniform float mat_noise_source;",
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
                "mat_noise_scale",
                "mat_noise_source"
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

    /// A program the substituted compiler issued. Like a real one, dropping
    /// it unfinished gives its two links up.
    struct Issued {
        key: (MaterialShape, MaterialVariant),
        id: u32,
        retire: Option<RetireQueue>,
    }

    impl Drop for Issued {
        fn drop(&mut self) {
            if let Some(retire) = self.retire.take() {
                // A fake program lives just long enough to queue both ids.
                drop(ShaderProgram::fake(self.id, self.id + 1, retire));
            }
        }
    }

    /// A compiler that counts its three operations, says the driver is still
    /// at work for as many polls as it is told, and fails the finishes it is
    /// told to.
    #[derive(Default)]
    struct Counting {
        issued: Vec<(MaterialShape, MaterialVariant)>,
        finished: Vec<(MaterialShape, MaterialVariant)>,
        polls: usize,
        stalls: usize,
        fail: Option<MaterialVariant>,
        retired: RetireQueue,
    }

    impl MaterialCompiler for Counting {
        type Issued = Issued;

        fn issue(
            &mut self,
            shape: &MaterialShape,
            variant: MaterialVariant,
        ) -> Result<Issued, GlesError> {
            self.issued.push((shape.clone(), variant));
            Ok(Issued {
                key: (shape.clone(), variant),
                id: self.issued.len() as u32 * 2,
                retire: Some(self.retired.clone()),
            })
        }

        fn is_complete(&mut self, _issued: &Issued) -> bool {
            self.polls += 1;
            let stalled = self.stalls > 0;
            self.stalls = self.stalls.saturating_sub(1);
            !stalled
        }

        fn finish(&mut self, mut issued: Issued) -> Result<ShaderProgram, GlesError> {
            if self.fail == Some(issued.key.1) {
                return Err(GlesError::ShaderCompileError);
            }
            self.finished.push(issued.key.clone());
            let retire = issued.retire.take().unwrap();
            Ok(ShaderProgram::fake(issued.id, issued.id + 1, retire))
        }
    }

    fn pairs(shapes: &[&Rc<MaterialShape>]) -> HashSet<ProgramKey> {
        shapes
            .iter()
            .flat_map(|shape| MaterialVariant::ALL.map(|variant| ((*shape).clone(), variant)))
            .collect()
    }

    fn rest_of(shapes: &[&Rc<MaterialShape>]) -> HashSet<ProgramKey> {
        shapes
            .iter()
            .map(|shape| ((*shape).clone(), MaterialVariant::Rest))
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
        assert_eq!(compiler.issued.len(), 2, "one rest and one view program");
        assert_eq!(compiler.finished.len(), 2);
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
        assert_eq!((compiler.issued.len(), compiler.finished.len()), (2, 2));

        // A second context has its own programs.
        let mut other_context = MaterialPrograms::default();
        other_context.prepare(&mut compiler, &pairs(&[&a])).unwrap();
        assert_eq!(compiler.issued.len(), 4);
        assert_ne!(
            programs.get(&a, MaterialVariant::Rest),
            other_context.get(&a, MaterialVariant::Rest)
        );
    }

    #[test]
    fn material_chain_program_a_shape_without_its_view_variant_still_has_a_pair() {
        let mut compiler = Counting::default();
        let mut programs = MaterialPrograms::default();
        let a = Rc::new(shape("transmit { saturation 1; tint; }"));
        programs.prepare(&mut compiler, &rest_of(&[&a])).unwrap();
        assert_eq!(compiler.issued, [((*a).clone(), MaterialVariant::Rest)]);
        let pair = programs.pair(&a).expect("the rest program is a pair");
        assert_eq!(Some(pair.rest), programs.get(&a, MaterialVariant::Rest));
        assert_eq!(pair.view, None);
        assert!(programs.has(&a));
    }

    #[test]
    fn material_chain_program_cache_keeps_the_old_set_when_a_variant_fails() {
        let mut compiler = Counting::default();
        let mut programs = MaterialPrograms::default();
        let a = Rc::new(shape("transmit { saturation 1; tint; }"));
        let b = Rc::new(shape("transmit { tint; saturation 1; }"));
        programs.prepare(&mut compiler, &pairs(&[&a])).unwrap();
        let rest = programs.get(&a, MaterialVariant::Rest);
        assert!(compiler.retired.pending().is_empty());

        // The view finish fails after the rest program finished.
        compiler.fail = Some(MaterialVariant::View);
        let error = programs
            .prepare(&mut compiler, &pairs(&[&b]))
            .expect_err("the view program fails");
        assert_eq!(
            compiler.finished.last(),
            Some(&((*b).clone(), MaterialVariant::Rest))
        );
        assert_eq!(error.variant, MaterialVariant::View);
        assert_eq!(error.shape, b);
        assert_eq!(
            error.to_string(),
            "the view material program for transmit [tint, saturation], film [] failed to \
             compile: Failed to compile Shader"
        );
        // The active set and its programs are untouched, and nothing of the
        // rejected candidate is left behind: its finished rest program and
        // its failed view program gave up both their links.
        assert!(programs.has(&a) && !programs.has(&b));
        assert_eq!(programs.active(), &pairs(&[&a]));
        assert_eq!(programs.get(&a, MaterialVariant::Rest), rest);
        assert_eq!(programs.get(&b, MaterialVariant::Rest), None);
        assert_eq!(programs.len(), 2);
        let mut reclaimed = compiler.retired.pending();
        reclaimed.sort_unstable();
        assert_eq!(reclaimed, [6, 7, 8, 9]);
    }

    #[test]
    fn material_chain_program_preparation_leaves_the_cache_alone_until_it_publishes() {
        let mut compiler = Counting::default();
        let mut programs = MaterialPrograms::default();
        let a = Rc::new(shape("transmit { saturation 1; tint; }"));
        let b = Rc::new(shape("transmit { tint; saturation 1; }"));
        programs.prepare(&mut compiler, &pairs(&[&a])).unwrap();
        let (issued, finished) = (compiler.issued.len(), compiler.finished.len());

        // The driver needs three polls for the candidate's two programs.
        let mut preparation =
            Preparation::start(&programs, &mut compiler, pairs(&[&b]), None).unwrap();
        assert_eq!(
            compiler.issued[issued..],
            [
                ((*b).clone(), MaterialVariant::Rest),
                ((*b).clone(), MaterialVariant::View)
            ],
            "rest first"
        );
        compiler.stalls = 3;
        let untouched = |programs: &MaterialPrograms| {
            programs.active() == &pairs(&[&a]) && !programs.has(&b) && programs.len() == 2
        };
        for poll in 0..3 {
            assert!(!preparation.is_complete(&mut compiler), "poll {poll}");
            assert!(untouched(&programs));
        }
        assert_eq!(compiler.finished.len(), finished, "nothing was waited for");
        assert!(preparation.is_complete(&mut compiler));

        // One program per step; the cache changes with the last step only.
        assert!(preparation.finish_one(&mut compiler).unwrap(), "one left");
        assert!(untouched(&programs));
        assert!(!preparation.finish_one(&mut compiler).unwrap(), "none left");
        assert!(untouched(&programs));
        assert_eq!(compiler.finished.len(), finished + 2);
        preparation.publish(&mut programs);
        assert_eq!(programs.active(), &pairs(&[&b]));
        assert!(programs.pair(&b).is_some_and(|pair| pair.view.is_some()));
        // The replaced set stays as idle programs.
        assert!(programs.has(&a));
        assert!(compiler.retired.pending().is_empty());
    }

    #[test]
    fn material_chain_program_preparation_of_a_held_set_issues_and_polls_nothing() {
        let mut compiler = Counting::default();
        let mut programs = MaterialPrograms::default();
        programs.set_idle(2);
        let shapes: Vec<Rc<MaterialShape>> = (1..=4)
            .map(|n| {
                Rc::new(MaterialShape {
                    transmit: vec![ShapeStage::Saturation; n],
                    film: Vec::new(),
                })
            })
            .collect();
        for shape in &shapes {
            programs.prepare(&mut compiler, &pairs(&[shape])).unwrap();
        }
        assert_eq!(programs.len(), 4, "the active pair and a full idle set");
        let issued = compiler.issued.len();

        // The active shape again, as a value-only reload asks for it, and an
        // idle one: neither needs the compiler.
        for shape in [&shapes[3], &shapes[2]] {
            let mut preparation =
                Preparation::start(&programs, &mut compiler, pairs(&[shape]), None).unwrap();
            assert!(preparation.is_complete(&mut compiler));
            assert!(!preparation.finish_one(&mut compiler).unwrap());
            preparation.publish(&mut programs);
            assert_eq!(programs.active(), &pairs(&[shape]));
        }
        assert_eq!(compiler.issued.len(), issued);
        assert_eq!(compiler.polls, 0);
        assert_eq!(compiler.finished.len(), issued);
    }

    #[test]
    fn material_chain_program_a_newer_preparation_takes_over_what_it_also_needs() {
        let mut compiler = Counting::default();
        let mut programs = MaterialPrograms::default();
        let a = Rc::new(shape("transmit { saturation 1; tint; }"));
        let b = Rc::new(shape("transmit { tint; saturation 1; }"));
        let c = Rc::new(shape("transmit { tint; }"));
        let d = Rc::new(shape("transmit { saturation 1; }"));
        programs.prepare(&mut compiler, &rest_of(&[&a])).unwrap();

        // The first candidate has b finished and c in flight when the second
        // arrives, which wants c and d.
        let mut first =
            Preparation::start(&programs, &mut compiler, rest_of(&[&b, &c]), None).unwrap();
        assert!(first.finish_one(&mut compiler).unwrap());
        assert_eq!(
            compiler.finished.last(),
            Some(&((*b).clone(), MaterialVariant::Rest))
        );
        let issued = compiler.issued.len();
        let mut second =
            Preparation::start(&programs, &mut compiler, rest_of(&[&c, &d]), Some(first)).unwrap();
        assert_eq!(
            compiler.issued[issued..],
            [((*d).clone(), MaterialVariant::Rest)],
            "c was in flight already"
        );
        assert_eq!(
            compiler.retired.pending().len(),
            2,
            "b, which only the superseded candidate wanted, gave up its two links"
        );
        second.finish_all(&mut compiler).unwrap();
        second.publish(&mut programs);
        assert_eq!(programs.active(), &rest_of(&[&c, &d]));
        assert!(!programs.has(&b), "the superseded shape never arrived");

        // A finished program the newer candidate wants is taken over too.
        let e = Rc::new(shape("transmit { }"));
        let mut third = Preparation::start(&programs, &mut compiler, rest_of(&[&e]), None).unwrap();
        third.finish_all(&mut compiler).unwrap();
        let (issued, finished) = (compiler.issued.len(), compiler.finished.len());
        let mut fourth =
            Preparation::start(&programs, &mut compiler, rest_of(&[&e, &a]), Some(third)).unwrap();
        fourth.finish_all(&mut compiler).unwrap();
        assert_eq!(
            (compiler.issued.len(), compiler.finished.len()),
            (issued, finished)
        );
        fourth.publish(&mut programs);
        assert!(programs.has(&e) && programs.has(&a));
    }

    #[test]
    fn material_chain_program_a_cancelled_preparation_leaves_nothing_behind() {
        let mut compiler = Counting::default();
        let mut programs = MaterialPrograms::default();
        let a = Rc::new(shape("transmit { saturation 1; tint; }"));
        let b = Rc::new(shape("transmit { tint; saturation 1; }"));
        programs.prepare(&mut compiler, &pairs(&[&a])).unwrap();

        let mut cancelled =
            Preparation::start(&programs, &mut compiler, pairs(&[&b]), None).unwrap();
        assert!(cancelled.finish_one(&mut compiler).unwrap());
        drop(cancelled);
        // The finished rest program and the in-flight view program are gone,
        // each with both links, and the cache never saw them.
        let mut reclaimed = compiler.retired.pending();
        reclaimed.sort_unstable();
        assert_eq!(reclaimed, [6, 7, 8, 9]);
        assert_eq!(programs.active(), &pairs(&[&a]));
        assert!(!programs.has(&b));
        assert_eq!(programs.len(), 2);
    }

    /// A swing is snapshotted on its tile and outlives a swap to another
    /// material (a focus rule's), so where one material can swing every
    /// shape needs its view variant; where none can, none does.
    #[test]
    fn material_chain_program_a_configuration_that_can_swing_needs_every_view_variant() {
        struct AsInService;
        impl Drop for AsInService {
            fn drop(&mut self) {
                hooks::view_only_to_swing(false);
            }
        }
        let needed = |responses: &str| {
            let config = Config::parse_mem(&format!(
                "material \"m\" {{\nglass {{ transmit {{ tint; }}; }}\n{responses}\n}}\n\
                 material \"other\" {{\nglass {{ transmit {{ saturation 1; tint; }}; }}\n\
                 response \"default\" {{ view-tilt 0; }}\n}}\n"
            ))
            .unwrap();
            let shapes: Vec<Rc<MaterialShape>> = config
                .materials
                .iter()
                .map(|m| Rc::new(MaterialShape::from_chains(&m.resolve().glass.chains)))
                .collect();
            let pairs = needed_pairs(&config);
            shapes.map_variants(&pairs)
        };
        let still = "response \"default\" { view-tilt 0; }";
        let swings = "response \"default\" { view-tilt 0; }\nresponse \"lively\" { view-tilt 6; }";

        // A test's pose hook can arrive at any moment, so tests prepare both.
        assert_eq!(needed(still), [["rest", "view"], ["rest", "view"]]);

        hooks::view_only_to_swing(true);
        let _as_in_service = AsInService;
        assert_eq!(needed(""), [vec!["rest"], vec!["rest"]]);
        assert_eq!(needed(still), [vec!["rest"], vec!["rest"]]);
        // One response that swings is enough, whichever a window takes, and
        // the material that cannot swing can inherit the swing.
        assert_eq!(needed(swings), [["rest", "view"], ["rest", "view"]]);
    }

    /// The variants `pairs` holds for each shape, in the shapes' order.
    trait MapVariants {
        fn map_variants(&self, pairs: &HashSet<ProgramKey>) -> Vec<Vec<&'static str>>;
    }

    impl MapVariants for Vec<Rc<MaterialShape>> {
        fn map_variants(&self, pairs: &HashSet<ProgramKey>) -> Vec<Vec<&'static str>> {
            self.iter()
                .map(|shape| {
                    let mut variants: Vec<&str> = pairs
                        .iter()
                        .filter(|(s, _)| s == shape)
                        .map(|(_, variant)| variant.name())
                        .collect();
                    variants.sort_unstable();
                    variants
                })
                .collect()
        }
    }

    /// A failed program is reported with every material of the candidate that
    /// draws with it, and no other.
    #[test]
    fn material_chain_program_a_failed_program_names_the_materials_that_draw_with_it() {
        let config = Config::parse_mem(
            "material \"first\" {\nglass { transmit { saturation 1; tint; }; }\n}\n\
             material \"other\" {\nglass { transmit { tint; }; }\n}\n\
             material \"second\" {\nglass { ior 1.4; transmit { saturation 0.5; tint; }; }\n}\n",
        )
        .unwrap();
        let shared = Rc::new(shape("transmit { saturation 1; tint; }"));
        let error = PrepareError::of(
            &(shared, MaterialVariant::View),
            GlesError::ShaderCompileError,
        );
        let report = error.report(&config);
        assert!(report.starts_with(&error.to_string()), "{report}");
        assert!(
            report.ends_with("; materials \"first\", \"second\""),
            "{report}"
        );
    }

    /// A pose draws with the view program only while the configuration needs
    /// it: one kept from an earlier configuration as an idle entry is not
    /// handed out, so what a swing draws does not depend on what was cached.
    #[test]
    fn material_chain_program_an_idle_view_program_is_not_handed_out() {
        let mut compiler = Counting::default();
        let mut programs = MaterialPrograms::default();
        let a = Rc::new(shape("transmit { saturation 1; tint; }"));
        programs.prepare(&mut compiler, &pairs(&[&a])).unwrap();
        assert!(programs.pair(&a).unwrap().view.is_some());

        programs.prepare(&mut compiler, &rest_of(&[&a])).unwrap();
        assert!(
            programs.get(&a, MaterialVariant::View).is_some(),
            "the view program stays as an idle entry"
        );
        assert_eq!(programs.pair(&a).unwrap().view, None);

        programs.prepare(&mut compiler, &pairs(&[&a])).unwrap();
        assert!(programs.pair(&a).unwrap().view.is_some());
        assert_eq!(compiler.issued.len(), 2, "taken back without a compile");
    }

    fn renderer() -> GlesRenderer {
        use smithay::backend::egl::native::EGLSurfacelessDisplay;
        use smithay::backend::egl::{EGLContext, EGLDisplay};

        let display = unsafe { EGLDisplay::new(EGLSurfacelessDisplay) }.unwrap();
        let context = EGLContext::new(&display).unwrap();
        let mut renderer = unsafe { GlesRenderer::new(context) }.unwrap();
        crate::render_helpers::shaders::init(&mut renderer);
        renderer
    }

    /// Only a context that turned compiler threads on is asked whether a link
    /// is complete. Elsewhere the driver's own default decides when a link
    /// runs, and a reload there has to stay inside one call.
    #[test]
    fn material_chain_program_completion_is_asked_only_where_threads_were_turned_on() {
        use crate::render_helpers::shader_element::{
            asks_for_completion, enable_background_compiles,
        };

        let mut plain = renderer();
        assert!(!asks_for_completion(&mut plain));
        let mut threaded = renderer();
        let on = enable_background_compiles(&mut threaded);
        assert_eq!(asks_for_completion(&mut threaded), on);
        assert!(!asks_for_completion(&mut plain));
    }

    /// A render context replaced while a reload is held takes the reload
    /// over: its programs are issued again there, and the ones issued on the
    /// old context are let go on that context.
    #[test]
    fn material_chain_program_a_held_preparation_moves_to_a_replacement_context() {
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                hooks::view_only_to_swing(false);
                hooks::stall_completion(0);
            }
        }
        let config =
            Config::parse_mem("material \"m\" {\nglass { transmit { tint; }; }\n}\n").unwrap();
        let shape = Rc::new(MaterialShape::from_chains(
            &config.materials[0].resolve().glass.chains,
        ));
        let mut old = renderer();
        let mut replacement = renderer();
        let _reset = Reset;
        // One program: the material cannot swing.
        hooks::view_only_to_swing(true);

        let pending = PendingPrograms::begin(&mut old, &config, None).unwrap();
        assert_eq!(hooks::issued_count(), 1);
        hooks::stall_completion(1);
        let Progress::Compiling(pending) = pending.advance(&mut old, &config, false).unwrap()
        else {
            panic!("the driver is still compiling");
        };

        let progress = pending.advance(&mut replacement, &config, false).unwrap();
        assert!(matches!(progress, Progress::Ready), "{progress:?}");
        assert_eq!(hooks::issued_count(), 2, "issued again on the replacement");
        assert_eq!(hooks::finished_count(), 1);
        assert!(programs(&mut replacement).borrow().has(&shape));
        assert!(!programs(&mut old).borrow().has(&shape));
        assert_eq!(
            RetireQueue::of(&old).pending().len(),
            2,
            "the old context's two links wait for it"
        );
        assert!(RetireQueue::of(&replacement).pending().is_empty());
    }

    /// The compile timing of the implementation, for the performance record
    /// (docs/materials/performance.md): with `MATERIAL_COMPILE_TIMING` naming
    /// a CSV file, issues the rest and the view program of a few shapes the
    /// way a reload does, on a context with the driver's compiler threads on,
    /// and appends per program the issuing call, the time until the driver
    /// reported it complete and the finish. `MATERIAL_COMPILE_LABEL` names
    /// the run's condition (driver cache cold or warm, set by the caller's
    /// environment). Without the variable it measures nothing.
    #[test]
    fn material_chain_program_compile_timing() {
        use std::io::Write as _;
        use std::time::{Duration, Instant};

        use crate::render_helpers::shader_element::enable_background_compiles;

        let Some(path) = std::env::var_os("MATERIAL_COMPILE_TIMING") else {
            return;
        };
        let label = std::env::var("MATERIAL_COMPILE_LABEL").unwrap_or_else(|_| "unlabelled".into());
        let mut renderer = renderer();
        enable_background_compiles(&mut renderer);
        let ms = |d: Duration| d.as_secs_f64() * 1000.;
        let shapes = [
            ("default", ""),
            ("tint-first", "transmit { tint; saturation 1; noise 0; }"),
            ("tint-alone", "transmit { tint; }"),
            (
                "four-layers",
                "transmit { saturation 1; noise 0.1; noise 0.1; tint; noise 0.1; }\n\
                 film { noise 0.1; }",
            ),
        ];
        let mut rows = String::new();
        for (name, glass) in shapes {
            let shape = shape(glass);
            let start = Instant::now();
            let mut issued = Vec::new();
            for variant in MaterialVariant::ALL {
                let before = Instant::now();
                let program = renderer.issue(&shape, variant).unwrap();
                issued.push((variant, program, ms(before.elapsed()), None::<f64>));
            }
            let mut polls = 0;
            while issued.iter().any(|(.., complete)| complete.is_none()) {
                for (_, program, _, complete) in &mut issued {
                    if complete.is_none() && MaterialCompiler::is_complete(&mut renderer, program) {
                        *complete = Some(ms(start.elapsed()));
                    }
                }
                polls += 1;
                std::thread::sleep(Duration::from_millis(1));
            }
            for (variant, program, issue_ms, complete) in issued {
                let before = Instant::now();
                MaterialCompiler::finish(&mut renderer, program).unwrap();
                rows.push_str(&format!(
                    "{label},{name},{},{issue_ms:.1},{:.1},{:.1},{polls}\n",
                    variant.name(),
                    complete.unwrap(),
                    ms(before.elapsed()),
                ));
            }
        }
        let new = !std::path::Path::new(&path).exists();
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .unwrap();
        if new {
            writeln!(
                file,
                "condition,shape,variant,issue_ms,complete_after_ms,finish_ms,polls"
            )
            .unwrap();
        }
        file.write_all(rows.as_bytes()).unwrap();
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
        for shape in &shapes {
            programs.prepare(&mut compiler, &rest_of(&[shape])).unwrap();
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
        let before = compiler.issued.len();
        programs
            .prepare(&mut compiler, &rest_of(&[&shapes[10]]))
            .unwrap();
        assert_eq!(compiler.issued.len(), before);
        // An evicted one compiles again.
        programs
            .prepare(&mut compiler, &rest_of(&[&shapes[0]]))
            .unwrap();
        assert_eq!(compiler.issued.len(), before + 1);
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
        programs.prepare(&mut compiler, &rest_of(&[&a])).unwrap();
        let held = programs.get(&a, MaterialVariant::Rest).unwrap();

        // Push it out of the cache.
        for i in 0..=IDLE_PROGRAMS {
            let other = Rc::new(MaterialShape {
                transmit: vec![ShapeStage::Tint; i + 2],
                film: Vec::new(),
            });
            programs
                .prepare(&mut compiler, &rest_of(&[&other]))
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
