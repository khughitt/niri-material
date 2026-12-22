//! Render glass materials, their optical stages and animated responses.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
#[cfg(not(test))]
use std::sync::atomic::{AtomicUsize, Ordering};

use niri_config::{CornerRadius, ResolvedGlass, ResolvedMaterial};
use smithay::backend::renderer::element::{Element, Id, Kind, RenderElement, UnderlyingStorage};
use smithay::backend::renderer::gles::{
    GlesError, GlesFrame, GlesRenderer, GlesTexture, Uniform, UniformValue,
};
use smithay::backend::renderer::utils::CommitCounter;
use smithay::gpu_span_location;
use smithay::utils::user_data::UserDataMap;
use smithay::utils::{Buffer, Logical, Physical, Point, Rectangle, Scale, Size, Transform};

use self::frame::frame_camera;
use self::view::Camera;
use super::effect_buffer::EffectBuffer;
use super::offscreen::OffscreenBuffer;
use super::renderer::AsGlesFrame;
use super::shader_element::{ShaderProgram, ShaderRenderElement};
#[cfg(test)]
use super::shaders::material_programs::MaterialVariant;
use super::shaders::material_programs::{self, MaterialShape, ProgramPair};
use crate::backend::tty::{TtyFrame, TtyRenderer, TtyRendererError};
use crate::render_helpers::RenderTarget;

mod frame;

pub(crate) use self::frame::bevel_depth;
pub use self::frame::{
    background_mapping, drawn_area, glass_signal_inputs, jelly_state, material_frame, slab_reach,
    BackgroundMapping, ElementView, GlassSignalFingerprint, GlassSignalInputs, InputFingerprint,
    JellyFingerprint, JellyState, JellyUniforms, MaterialFrame, SignalUniforms,
};
pub use self::view::{seed_basis, view_quad};

#[cfg(test)]
pub mod bevel;
pub mod optics;
pub mod ring;
pub mod tint;
pub mod view;

fn scatter(roughness: f64, ior: f64) -> f32 {
    (roughness * (ior * 2. - 2.).clamp(0., 1.)) as f32
}

#[cfg(not(test))]
static JELLY_SEED: AtomicUsize = AtomicUsize::new(0);

#[cfg(test)]
thread_local! {
    /// Per-thread seed counter in tests so concurrent `cargo test` threads cannot
    /// race with `hooks::reset_jelly_seed` or perturb each other's seed sequence.
    static JELLY_SEED: Cell<usize> = const { Cell::new(0) };
}

fn next_jelly_seed() -> usize {
    #[cfg(not(test))]
    {
        JELLY_SEED.fetch_add(1, Ordering::Relaxed)
    }
    #[cfg(test)]
    {
        JELLY_SEED.with(|seed| {
            let next = seed.get();
            seed.set(next.wrapping_add(1));
            next
        })
    }
}

#[cfg(test)]
thread_local! {
    /// The variant and program each material draw on this thread bound, in draw order.
    static BOUND_PROGRAMS: RefCell<Vec<(MaterialVariant, ShaderProgram)>> =
        const { RefCell::new(Vec::new()) };
}

/// The programs material draws on this thread bound since the last call, in draw order: a
/// render shows which of the two (rest or view program) it drew with.
#[cfg(test)]
pub(crate) fn take_bound_programs() -> Vec<(MaterialVariant, ShaderProgram)> {
    BOUND_PROGRAMS.take()
}

/// The chains of a glass written as `body`, through the config parser.
#[cfg(test)]
pub(crate) fn test_chains(body: &str) -> niri_config::Chains {
    let text = format!("material \"m\" {{ glass {{\n{body}\n}}; }}\n");
    let config = niri_config::Config::parse_mem(&text).unwrap();
    config.materials[0].resolve().glass.chains
}

/// The view uniforms (docs/materials/render-pipeline.md#under-a-swing-the-rigid-tilt), which
/// only the view variant declares: it is bound only while a swing runs, so `mat_view_on` is 1.
fn view_uniforms(
    view: &ElementView,
    camera: &Camera,
    quad: [f32; 4],
    seed: [f32; 4],
) -> [Uniform<'static>; 5] {
    [
        Uniform::new("mat_view_on", UniformValue::_1i(1)),
        Uniform::new(
            "mat_view",
            [
                camera.cos_m1 as f32,
                camera.sin as f32,
                camera.lambda as f32,
                view.wall_spill,
            ],
        ),
        Uniform::new("mat_view_dir", [camera.dir.x as f32, camera.dir.y as f32]),
        Uniform::new("mat_view_quad", quad),
        Uniform::new("mat_view_seed", seed),
    ]
}

fn map_normalized_src(
    src: Rectangle<f64, Buffer>,
    texture_src: Rectangle<f64, Buffer>,
) -> Rectangle<f64, Buffer> {
    Rectangle::new(
        (
            texture_src.loc.x + src.loc.x * texture_src.size.w,
            texture_src.loc.y + src.loc.y * texture_src.size.h,
        )
            .into(),
        (
            src.size.w * texture_src.size.w,
            src.size.h * texture_src.size.h,
        )
            .into(),
    )
}

struct PlainWindowSubdraw {
    src: Rectangle<f64, Buffer>,
    dst: Rectangle<i32, Physical>,
    damage: Vec<Rectangle<i32, Physical>>,
    opaque_regions: Vec<Rectangle<i32, Physical>>,
}

fn plain_window_subdraw(
    src: Rectangle<f64, Buffer>,
    dst: Rectangle<i32, Physical>,
    geo_rect: [f32; 4],
    win_src: Rectangle<f64, Buffer>,
    damage: &[Rectangle<i32, Physical>],
    opaque_regions: &[Rectangle<i32, Physical>],
) -> Option<PlainWindowSubdraw> {
    let geo_rect = Rectangle::new(
        Point::from((f64::from(geo_rect[0]), f64::from(geo_rect[1]))),
        Size::from((f64::from(geo_rect[2]), f64::from(geo_rect[3]))),
    );
    let intersection = src.intersection(geo_rect)?;
    if intersection.is_empty() {
        return None;
    }

    let normalized = Rectangle::new(
        Point::from((
            (intersection.loc.x - geo_rect.loc.x) / geo_rect.size.w,
            (intersection.loc.y - geo_rect.loc.y) / geo_rect.size.h,
        )),
        Size::from((
            intersection.size.w / geo_rect.size.w,
            intersection.size.h / geo_rect.size.h,
        )),
    );

    let end = intersection.loc + intersection.size.to_point();
    let map_point = |point: Point<f64, Buffer>| {
        Point::new(
            dst.loc.x
                + (((point.x - src.loc.x) / src.size.w) * f64::from(dst.size.w)).round() as i32,
            dst.loc.y
                + (((point.y - src.loc.y) / src.size.h) * f64::from(dst.size.h)).round() as i32,
        )
    };
    let sub_dst = Rectangle::from_extremities(map_point(intersection.loc), map_point(end));
    if sub_dst.is_empty() {
        return None;
    }

    let mut sub_dst_relative = sub_dst;
    sub_dst_relative.loc -= dst.loc;
    let filter = |regions: &[Rectangle<i32, Physical>]| {
        regions
            .iter()
            .filter_map(|region| {
                region.intersection(sub_dst_relative).map(|mut region| {
                    region.loc -= sub_dst_relative.loc;
                    region
                })
            })
            .collect()
    };

    Some(PlainWindowSubdraw {
        src: map_normalized_src(normalized, win_src),
        dst: sub_dst,
        damage: filter(damage),
        opaque_regions: filter(opaque_regions),
    })
}

#[derive(Debug, Clone, PartialEq)]
pub struct MaterialRenderConfig {
    pub material: ResolvedMaterial,
}

#[derive(Debug)]
pub struct MaterialState {
    pub offscreen: OffscreenBuffer,
    id: Id,
    commit: Cell<CommitCounter>,
    config: MaterialRenderConfig,
    /// The glass an element draws with, shared with it instead of copied per frame.
    glass: Rc<ResolvedGlass>,
    /// The colour-chain shape the material's programs are compiled for.
    shape: Rc<MaterialShape>,
    jelly_seed: [f32; 3],
    last_inputs: RefCell<[Option<InputFingerprint>; RenderTarget::COUNT]>,
}

impl MaterialState {
    pub fn new(config: MaterialRenderConfig) -> Self {
        let s = (next_jelly_seed() % 4096) as f64;
        let jelly_seed = [
            ((s * 0.754_877_66).fract() * 17.) as f32,
            ((s * 0.569_840_29).fract() * 17.) as f32,
            ((s * 0.438_289_97).fract() * 17.) as f32,
        ];
        Self {
            offscreen: OffscreenBuffer::default(),
            id: Id::new(),
            commit: Cell::new(CommitCounter::default()),
            glass: Rc::new(config.material.glass.clone()),
            shape: Rc::new(MaterialShape::from_chains(&config.material.glass.chains)),
            config,
            jelly_seed,
            last_inputs: RefCell::new(std::array::from_fn(|_| None)),
        }
    }

    pub fn id(&self) -> &Id {
        &self.id
    }

    /// The element commit `advance_commit` last returned; tests read it to
    /// see that a changed input was noticed.
    #[cfg(test)]
    pub(crate) fn commit(&self) -> CommitCounter {
        self.commit.get()
    }

    pub fn material(&self) -> &ResolvedMaterial {
        &self.config.material
    }

    pub fn jelly_seed(&self) -> [f32; 3] {
        self.jelly_seed
    }

    /// The colour-chain shape of the material: what its programs are compiled for, and
    /// which optic uniforms they declare.
    pub fn shape(&self) -> &Rc<MaterialShape> {
        &self.shape
    }

    /// The programs prepared for `shape` on `renderer`'s context: a tile draws the rest
    /// program and, while a swing runs, the view variant, which is there where a material
    /// of the configuration can swing. Programs are prepared before their configuration applies,
    /// never here.
    pub fn programs(renderer: &mut GlesRenderer, shape: &Rc<MaterialShape>) -> Option<ProgramPair> {
        material_programs::programs(renderer).borrow().pair(shape)
    }

    /// Whether the rest program for `shape` is prepared on `renderer`'s context.
    pub fn has_program(renderer: &mut GlesRenderer, shape: &Rc<MaterialShape>) -> bool {
        Self::programs(renderer, shape).is_some()
    }

    /// Advances the element commit counter if and only if a pixel input
    /// changed, and returns the counter the next element should carry.
    pub fn advance_commit(&self, target: RenderTarget, inputs: InputFingerprint) -> CommitCounter {
        let last_inputs = &mut self.last_inputs.borrow_mut()[target as usize];
        if last_inputs.as_ref() != Some(&inputs) {
            *last_inputs = Some(inputs);
            self.bump();
        }
        self.commit.get()
    }

    fn bump(&self) {
        let mut commit = self.commit.get();
        commit.increment();
        self.commit.set(commit);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn element(
        &self,
        frame: MaterialFrame,
        mapping: BackgroundMapping,
        jelly: JellyUniforms,
        signal: SignalUniforms,
        glass_signal: GlassSignalInputs,
        optics: Vec<Uniform<'static>>,
        view: Option<ElementView>,
        program: ShaderProgram,
        scale: f64,
        alpha: f32,
        target: RenderTarget,
        inputs: InputFingerprint,
        win_rect: [f32; 4],
        win_src: Rectangle<f64, Buffer>,
        win_texture: GlesTexture,
        bg: Rc<RefCell<EffectBuffer>>,
        backdrop: Rc<RefCell<EffectBuffer>>,
        backdrop_color: [f32; 4],
    ) -> MaterialRenderElement {
        let corner_radius = inputs.corner_radius;
        MaterialRenderElement {
            id: self.id.clone(),
            commit: self.advance_commit(target, inputs),
            drawn: drawn_area(
                &frame,
                view.as_ref(),
                self.config.material.glass.thickness,
                scale,
            ),
            frame,
            corner_radius,
            jelly,
            signal,
            glass_signal,
            optics,
            view,
            program,
            jelly_seed: self.jelly_seed,
            scale,
            alpha,
            glass: self.glass.clone(),
            win_rect,
            win_src,
            mapping,
            win_texture,
            bg,
            backdrop,
            backdrop_color,
        }
    }
}

/// Applies a newly resolved material to a tile's material slot.
///
/// Returns whether the slot's identity changed — that is, whether the
/// `MaterialState` was created, replaced or dropped, as opposed to updated in
/// place. A parameter-only edit keeps the offscreen buffer and element `Id`
/// and registers as damage; only a change of definition name rebuilds.
pub fn apply_resolved(
    slot: &mut Option<MaterialState>,
    resolved: Option<&MaterialRenderConfig>,
) -> bool {
    match (slot.as_mut(), resolved) {
        (None, None) => false,
        (Some(_), None) => {
            *slot = None;
            true
        }
        (Some(state), Some(resolved)) if state.config.material.name == resolved.material.name => {
            if &state.config != resolved {
                state.config = resolved.clone();
                state.glass = Rc::new(resolved.material.glass.clone());
                state.shape = Rc::new(MaterialShape::from_chains(&resolved.material.glass.chains));
                state.bump();
            }
            false
        }
        (_, Some(resolved)) => {
            *slot = Some(MaterialState::new(resolved.clone()));
            true
        }
    }
}

#[derive(Debug)]
pub struct MaterialRenderElement {
    id: Id,
    commit: CommitCounter,
    /// The element's coordinate frame (area, UV rects, chamfer).
    frame: MaterialFrame,
    /// The window's rendered corner radius, in `CornerRadius` order.
    corner_radius: CornerRadius,
    jelly: JellyUniforms,
    signal: SignalUniforms,
    glass_signal: GlassSignalInputs,
    /// Optic uniforms for this frame, appended after the core uniforms.
    optics: Vec<Uniform<'static>>,
    /// The rigid tilt's inputs this frame; `None` at rest.
    view: Option<ElementView>,
    /// The program for the material's shape and this frame's variant. The element keeps
    /// it alive: it still draws with it after a reload evicts it from the context's cache.
    program: ShaderProgram,
    /// The area drawn: `frame.area` at rest, the cropped footprint during a swing.
    drawn: Rectangle<f64, Logical>,
    jelly_seed: [f32; 3],
    scale: f64,
    alpha: f32,
    /// Resolved parameters this element renders with.
    glass: Rc<ResolvedGlass>,
    /// Window sub-rect of the offscreen texture, normalized UV
    /// (`mat_win_rect`) — the buffer may be larger than the window.
    win_rect: [f32; 4],
    /// The same sub-rect in buffer pixels, for the plain-draw fallback.
    win_src: Rectangle<f64, Buffer>,
    mapping: BackgroundMapping,
    win_texture: GlesTexture,
    bg: Rc<RefCell<EffectBuffer>>,
    backdrop: Rc<RefCell<EffectBuffer>>,
    backdrop_color: [f32; 4],
}

impl Element for MaterialRenderElement {
    fn id(&self) -> &Id {
        &self.id
    }

    fn current_commit(&self) -> CommitCounter {
        self.commit
    }

    fn src(&self) -> Rectangle<f64, Buffer> {
        Rectangle::from_size(Size::from((1., 1.)))
    }

    fn geometry(&self, scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.drawn.to_physical_precise_round(scale)
    }

    fn alpha(&self) -> f32 {
        self.alpha
    }

    fn kind(&self) -> Kind {
        Kind::Unspecified
    }
}

impl RenderElement<GlesRenderer> for MaterialRenderElement {
    fn draw(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
        cache: Option<&UserDataMap>,
    ) -> Result<(), GlesError> {
        let bg_texture = self.bg.borrow_mut().render_prefiltered(
            frame,
            self.glass.backdrop_blur,
            self.glass.roughness,
            self.glass.ior,
        );
        let backdrop_texture = self.backdrop.borrow_mut().render_prefiltered(
            frame,
            self.glass.backdrop_blur,
            self.glass.roughness,
            self.glass.ior,
        );
        let (Some(bg_texture), Some(backdrop_texture)) = (bg_texture, backdrop_texture) else {
            let Some(subdraw) = plain_window_subdraw(
                src,
                dst,
                if self.view.is_none() {
                    self.frame.geo_rect
                } else {
                    // The window rect in the drawn quad's UV: the fallback draws it flat.
                    let a = self.frame.area;
                    let g = self.frame.geo_rect;
                    let x = a.loc.x + f64::from(g[0]) * a.size.w;
                    let y = a.loc.y + f64::from(g[1]) * a.size.h;
                    let d = self.drawn;
                    [
                        ((x - d.loc.x) / d.size.w) as f32,
                        ((y - d.loc.y) / d.size.h) as f32,
                        (f64::from(g[2]) * a.size.w / d.size.w) as f32,
                        (f64::from(g[3]) * a.size.h / d.size.h) as f32,
                    ]
                },
                self.win_src,
                damage,
                opaque_regions,
            ) else {
                return Ok(());
            };
            return frame.render_texture_from_to(
                &self.win_texture,
                subdraw.src,
                subdraw.dst,
                &subdraw.damage,
                &subdraw.opaque_regions,
                Transform::Normal,
                self.alpha,
                None,
                &[],
            );
        };

        let g = &self.glass;
        let f = &self.frame;
        let r = self.signal.impulse_resp;
        let mut uniforms: Vec<Uniform<'static>> = vec![
            Uniform::new("mat_win_rect", self.win_rect),
            Uniform::new("mat_geo_rect", f.geo_rect),
            Uniform::new("mat_slab_rect", f.slab_rect),
            Uniform::new("mat_area_size", f.area_size),
            Uniform::new("mat_chamfer", f.chamfer),
            Uniform::new("mat_corner_radius", <[f32; 4]>::from(self.corner_radius)),
            Uniform::new("mat_jelly_move", self.jelly.move_),
            Uniform::new("mat_jelly_resize", self.jelly.resize),
            Uniform::new("mat_jelly_activity", self.jelly.activity),
            Uniform::new("mat_jelly_time", self.jelly.time),
            Uniform::new("mat_jelly_seed", self.jelly_seed),
            Uniform::new("mat_bg_rect", self.mapping.bg_rect),
            Uniform::new("mat_backdrop_rect", self.mapping.backdrop_rect),
            Uniform::new("mat_ws_rect", self.mapping.ws_rect),
            Uniform::new("mat_ws_color", self.mapping.ws_color),
            Uniform::new("mat_backdrop_color", self.backdrop_color),
            Uniform::new("mat_bg_prefilter_mix", bg_texture.mix),
            Uniform::new("mat_backdrop_prefilter_mix", backdrop_texture.mix),
            Uniform::new("mat_ior", g.ior as f32),
            Uniform::new("mat_thickness", g.thickness as f32),
            Uniform::new("mat_attenuation_color", self.glass_signal.attenuation_color),
            Uniform::new("mat_attenuation_distance", g.attenuation_distance as f32),
            Uniform::new(
                "mat_chromatic_aberration",
                self.glass_signal.chromatic_aberration as f32,
            ),
            Uniform::new("mat_distortion", self.glass_signal.distortion as f32),
            Uniform::new("mat_samples", f32::from(self.glass_signal.samples)),
            Uniform::new("mat_jelly_ripple", g.jelly_ripple as f32),
            Uniform::new("mat_sig_accent", self.signal.accent),
            Uniform::new("mat_sig_level", self.signal.level),
            Uniform::new("mat_sig_breath", self.signal.breath),
            Uniform::new("mat_sig_attention", self.signal.attention),
            Uniform::new("mat_sig_attention_light", self.signal.attention_light),
            Uniform::new("mat_sig_impulse_env", self.signal.impulse_env),
            Uniform::new("mat_sig_impulse_prog", self.signal.impulse_prog),
            Uniform::new("mat_sig_impulse_rgb0", self.signal.impulse_rgb[0]),
            Uniform::new("mat_sig_impulse_rgb1", self.signal.impulse_rgb[1]),
            Uniform::new("mat_sig_impulse_rgb2", self.signal.impulse_rgb[2]),
            Uniform::new("mat_sig_impulse_rgb3", self.signal.impulse_rgb[3]),
            Uniform::new(
                "mat_sig_impulse_resp",
                UniformValue::_4i(r[0], r[1], r[2], r[3]),
            ),
            Uniform::new(
                "mat_sig_response",
                UniformValue::_3i(
                    self.signal.response[0],
                    self.signal.response[1],
                    self.signal.response[2],
                ),
            ),
            Uniform::new("mat_sig_ring", self.signal.ring),
            Uniform::new("mat_sig_focus", self.signal.focus),
            Uniform::new("mat_sig_ring_color", self.signal.ring_color),
            Uniform::new("mat_sig_ring_accent", self.signal.ring_accent),
            Uniform::new("mat_light_ior", g.light_ior as f32),
            Uniform::new("mat_key_light_color", self.glass_signal.key_light),
            Uniform::new(
                "mat_key_light_dir",
                frame::key_light_direction(g.key_light_azimuth),
            ),
            Uniform::new("mat_bevel_profile", g.bevel_profile as f32),
        ];
        uniforms.extend(optics::fixed_uniform_values(g));
        uniforms.extend(self.optics.iter().cloned());
        // Only the view variant declares the view uniforms.
        if let Some(view) = &self.view {
            let camera = frame_camera(&self.frame, &view.pose);
            let quad = view_quad(self.frame.area, self.drawn, self.scale);
            let seed = seed_basis(frame.projection(), self.scale);
            uniforms.extend(view_uniforms(view, &camera, quad, seed));
        }
        #[cfg(test)]
        BOUND_PROGRAMS.with_borrow_mut(|bound| {
            let variant = match self.view {
                Some(_) => MaterialVariant::View,
                None => MaterialVariant::Rest,
            };
            bound.push((variant, self.program.clone()));
        });
        let uniforms: Rc<[Uniform<'static>]> = uniforms.into();
        let textures = HashMap::from([
            (String::from("niri_tex_win"), self.win_texture.clone()),
            (String::from("niri_tex_bg"), bg_texture.low),
            (String::from("niri_tex_bg_high"), bg_texture.high),
            (String::from("niri_tex_backdrop"), backdrop_texture.low),
            (
                String::from("niri_tex_backdrop_high"),
                backdrop_texture.high,
            ),
        ]);
        let inner = ShaderRenderElement::bound(
            self.program.clone(),
            self.drawn.size,
            None,
            self.scale as f32,
            self.alpha,
            uniforms,
            textures,
            Kind::Unspecified,
        );
        frame.with_gpu_span(gpu_span_location!("MaterialRenderElement::draw"), |frame| {
            RenderElement::<GlesRenderer>::draw(
                &inner,
                frame,
                src,
                dst,
                damage,
                opaque_regions,
                cache,
            )
        })
    }

    fn underlying_storage(&self, _renderer: &mut GlesRenderer) -> Option<UnderlyingStorage<'_>> {
        None
    }
}

impl<'render> RenderElement<TtyRenderer<'render>> for MaterialRenderElement {
    fn draw(
        &self,
        frame: &mut TtyFrame<'_, '_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
        cache: Option<&UserDataMap>,
    ) -> Result<(), TtyRendererError<'render>> {
        let frame = frame.as_gles_frame();
        RenderElement::<GlesRenderer>::draw(self, frame, src, dst, damage, opaque_regions, cache)?;
        Ok(())
    }

    fn underlying_storage(
        &self,
        _renderer: &mut TtyRenderer<'render>,
    ) -> Option<UnderlyingStorage<'_>> {
        None
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use glam::DVec2;
    use niri_config::{ResolvedGlass, ResolvedMaterial};
    use smithay::utils::Point;

    use super::frame::{
        accent_frame, accepted_glass, commit_after, fingerprint, fingerprint2, swing_view,
    };
    use super::ring::BeamFrame;
    use super::view::ViewPose;
    use super::*;
    use crate::render_helpers::RenderTarget;

    #[test]
    fn scatter_matches_prefilter_selection() {
        assert_eq!(scatter(0.5, 1.5), 0.5);
        assert_eq!(scatter(0.5, 1.0), 0.0);
    }

    fn render_config(name: &str) -> MaterialRenderConfig {
        MaterialRenderConfig {
            material: ResolvedMaterial {
                name: String::from(name),
                glass: ResolvedGlass::default(),
                responses: vec![(String::from("default"), Default::default())],
            },
        }
    }

    #[test]
    fn unchanged_inputs_do_not_advance_the_commit() {
        let state = MaterialState::new(render_config("frost"));
        let background_id = Id::new();
        let backdrop_id = Id::new();

        let first = state.advance_commit(
            RenderTarget::Output,
            fingerprint(1, 1, &background_id, &backdrop_id),
        );
        let second = state.advance_commit(
            RenderTarget::Output,
            fingerprint(1, 1, &background_id, &backdrop_id),
        );
        let third = state.advance_commit(
            RenderTarget::Output,
            fingerprint(1, 1, &background_id, &backdrop_id),
        );

        // A glass window at rest must contribute no damage.
        assert_eq!(first, second);
        assert_eq!(second, third);
    }

    #[test]
    fn window_damage_advances_the_commit() {
        let state = MaterialState::new(render_config("frost"));
        let background_id = Id::new();
        let backdrop_id = Id::new();

        let first = state.advance_commit(
            RenderTarget::Output,
            fingerprint(1, 1, &background_id, &backdrop_id),
        );
        let second = state.advance_commit(
            RenderTarget::Output,
            fingerprint(2, 1, &background_id, &backdrop_id),
        );

        assert_ne!(first, second);
    }

    #[test]
    fn background_damage_advances_the_commit() {
        let state = MaterialState::new(render_config("frost"));
        let background_id = Id::new();
        let backdrop_id = Id::new();

        let first = state.advance_commit(
            RenderTarget::Output,
            fingerprint(1, 1, &background_id, &backdrop_id),
        );
        let second = state.advance_commit(
            RenderTarget::Output,
            fingerprint(1, 2, &background_id, &backdrop_id),
        );

        assert_ne!(first, second);
    }

    #[test]
    fn stable_targets_converge_on_one_commit() {
        let state = MaterialState::new(render_config("frost"));
        let output_bg = Id::new();
        let screencast_bg = Id::new();
        let backdrop_id = Id::new();

        state.advance_commit(
            RenderTarget::Output,
            fingerprint(1, 1, &output_bg, &backdrop_id),
        );
        state.advance_commit(
            RenderTarget::Screencast,
            fingerprint(1, 1, &screencast_bg, &backdrop_id),
        );
        let output = state.advance_commit(
            RenderTarget::Output,
            fingerprint(1, 1, &output_bg, &backdrop_id),
        );
        let screencast = state.advance_commit(
            RenderTarget::Screencast,
            fingerprint(1, 1, &screencast_bg, &backdrop_id),
        );

        assert_eq!(output, screencast);
    }

    #[test]
    fn replacing_a_targets_background_buffer_is_damage() {
        let state = MaterialState::new(render_config("frost"));
        let first_bg = Id::new();
        let replacement_bg = Id::new();
        let backdrop_id = Id::new();

        let before = state.advance_commit(
            RenderTarget::Output,
            fingerprint(1, 1, &first_bg, &backdrop_id),
        );
        let after = state.advance_commit(
            RenderTarget::Output,
            fingerprint(1, 1, &replacement_bg, &backdrop_id),
        );

        assert_ne!(before, after);
    }

    #[test]
    fn parameter_change_advances_the_commit_in_place() {
        let mut slot = Some(MaterialState::new(render_config("frost")));
        let id_before = slot.as_ref().unwrap().id().clone();
        let output_bg = Id::new();
        let screencast_bg = Id::new();
        let backdrop_id = Id::new();
        slot.as_ref().unwrap().advance_commit(
            RenderTarget::Output,
            fingerprint(1, 1, &output_bg, &backdrop_id),
        );
        slot.as_ref().unwrap().advance_commit(
            RenderTarget::Screencast,
            fingerprint(1, 1, &screencast_bg, &backdrop_id),
        );
        let commit_before = slot.as_ref().unwrap().advance_commit(
            RenderTarget::Output,
            fingerprint(1, 1, &output_bg, &backdrop_id),
        );

        let mut changed = render_config("frost");
        changed.material.glass.roughness = 0.08;
        let rebuilt = apply_resolved(&mut slot, Some(&changed));

        let state = slot.as_ref().unwrap();
        assert!(!rebuilt);
        assert_eq!(state.id(), &id_before);
        assert_eq!(state.material().glass.roughness, 0.08);

        let mut expected = commit_before;
        expected.increment();
        assert_eq!(
            state.advance_commit(
                RenderTarget::Output,
                fingerprint(1, 1, &output_bg, &backdrop_id)
            ),
            expected
        );
        assert_eq!(
            state.advance_commit(
                RenderTarget::Screencast,
                fingerprint(1, 1, &screencast_bg, &backdrop_id)
            ),
            expected
        );
    }

    #[test]
    fn optic_config_change_advances_the_commit_in_place() {
        let mut slot = Some(MaterialState::new(render_config("frost")));
        let id_before = slot.as_ref().unwrap().id().clone();
        let initial_commit = slot.as_ref().unwrap().commit.get();

        let mut changed = render_config("frost");
        changed.material.glass.chains = test_chains("transmit { saturation 1; noise 0.04; tint; }");
        assert!(!apply_resolved(&mut slot, Some(&changed)));
        assert_eq!(slot.as_ref().unwrap().id(), &id_before);
        let noise_commit = slot.as_ref().unwrap().commit.get();
        assert_ne!(noise_commit, initial_commit);

        changed.material.glass.chains =
            test_chains("transmit { saturation 0.8; noise 0.04; tint; }");
        assert!(!apply_resolved(&mut slot, Some(&changed)));
        assert_eq!(slot.as_ref().unwrap().id(), &id_before);
        assert_ne!(slot.as_ref().unwrap().commit.get(), noise_commit);
    }

    #[test]
    fn material_chain_program_a_stage_swap_is_damage_and_a_new_shape() {
        // Tint is linear and saturation 1 is neutral: the two orders upload
        // the same values. The swap must still redraw, with the other program.
        let mut base = render_config("frost");
        base.material.glass.chains = test_chains("transmit { saturation 1; tint; }");
        let mut slot = Some(MaterialState::new(base.clone()));
        let id_before = slot.as_ref().unwrap().id().clone();
        let commit_before = slot.as_ref().unwrap().commit.get();
        let shape_before = slot.as_ref().unwrap().shape().clone();

        let mut swapped = base.clone();
        swapped.material.glass.chains = test_chains("transmit { tint; saturation 1; }");
        let blur = niri_config::Blur::default();
        let values = |config: &MaterialRenderConfig| {
            let glass = &config.material.glass;
            optics::values(
                glass,
                &optics::OpticFrame {
                    logical_now: Duration::ZERO,
                    motion: niri_config::signal::SignalMotionPolicy::Full,
                    animations_off: false,
                    backdrop_blur: false,
                    blur: &blur,
                    seed: 0.,
                },
                &MaterialShape::from_chains(&glass.chains),
            )
        };
        assert_eq!(values(&base), values(&swapped));

        assert!(!apply_resolved(&mut slot, Some(&swapped)));
        let state = slot.as_ref().unwrap();
        assert_eq!(state.id(), &id_before);
        assert_ne!(state.commit.get(), commit_before);
        assert_ne!(state.shape(), &shape_before);
        assert_eq!(
            **state.shape(),
            MaterialShape::from_chains(&swapped.material.glass.chains)
        );

        // A value-only change keeps the shape, so the same programs.
        let shape = state.shape().clone();
        let mut revalued = swapped;
        revalued.material.glass.chains = test_chains("transmit { tint; saturation 0.4; }");
        assert!(!apply_resolved(&mut slot, Some(&revalued)));
        assert_eq!(**slot.as_ref().unwrap().shape(), *shape);
    }

    #[test]
    fn optic_values_are_damage() {
        let state = MaterialState::new(render_config("frost"));
        let background_id = Id::new();
        let backdrop_id = Id::new();

        let quiet = fingerprint(1, 1, &background_id, &backdrop_id);
        let mut grained = quiet.clone();
        grained.optics = vec![Uniform::new("mat_noise", 0.1f32)];

        let first = state.advance_commit(RenderTarget::Output, quiet.clone());
        let second = state.advance_commit(RenderTarget::Output, grained);
        let third = state.advance_commit(RenderTarget::Output, quiet);
        assert_ne!(first, second);
        assert_ne!(second, third);

        let clock = crate::animation::Clock::with_time(Duration::ZERO);
        clock.set_optic_active(false, Duration::from_millis(100));
        let glass = ResolvedGlass {
            aurora: niri_config::ResolvedAurora {
                amount: 0.5,
                drift_hz: 4.,
                ..Default::default()
            },
            ..Default::default()
        };
        let blur = niri_config::Blur::default();
        let sample = |real| {
            let time = clock.optic_time(real);
            optics::values(
                &glass,
                &optics::OpticFrame {
                    logical_now: time.logical_now,
                    motion: niri_config::signal::SignalMotionPolicy::Full,
                    animations_off: false,
                    backdrop_blur: false,
                    blur: &blur,
                    seed: 0.31,
                },
                &MaterialShape::from_chains(&glass.chains),
            )
        };
        let held_optics = sample(Duration::from_secs(1));
        assert_eq!(sample(Duration::from_secs(2_000)), held_optics);
        let mut held = fingerprint(1, 1, &background_id, &backdrop_id);
        held.optics = held_optics;
        let first = state.advance_commit(RenderTarget::Output, held.clone());
        assert_eq!(
            state.advance_commit(RenderTarget::Output, held.clone()),
            first
        );
        let mut client_changed = held.clone();
        client_changed.window = commit_after(2);
        assert_ne!(
            state.advance_commit(RenderTarget::Output, client_changed),
            first
        );
        let mut background_changed = held.clone();
        background_changed.background = commit_after(2);
        let background_commit = state.advance_commit(RenderTarget::Output, background_changed);
        assert_ne!(background_commit, first);
        let mut backdrop_changed = held.clone();
        backdrop_changed.backdrop = commit_after(2);
        let backdrop_commit = state.advance_commit(RenderTarget::Output, backdrop_changed);
        assert_ne!(backdrop_commit, background_commit);

        let mut replacement = render_config("frost");
        replacement.material.glass.roughness = 0.2;
        let mut slot = Some(state);
        assert!(!apply_resolved(&mut slot, Some(&replacement)));
        assert_eq!(sample(Duration::from_secs(3_000)), held.optics);
    }

    #[test]
    fn noise_scale_change_advances_the_commit_in_place() {
        let mut base = render_config("frost");
        base.material.glass.chains =
            test_chains("transmit { saturation 1; noise 0.04 type=\"fine\"; tint; }");
        let mut slot = Some(MaterialState::new(base.clone()));
        let id_before = slot.as_ref().unwrap().id().clone();
        let initial_commit = slot.as_ref().unwrap().commit.get();

        let mut changed = base;
        changed.material.glass.chains =
            test_chains("transmit { saturation 1; noise 0.04 type=\"fine\" scale=4; tint; }");
        assert!(!apply_resolved(&mut slot, Some(&changed)));
        assert_eq!(slot.as_ref().unwrap().id(), &id_before);
        assert_ne!(slot.as_ref().unwrap().commit.get(), initial_commit);
    }

    #[test]
    fn noise_type_change_advances_the_commit_in_place() {
        let mut base = render_config("frost");
        base.material.glass.chains = test_chains("transmit { saturation 1; noise 0.04; tint; }");
        let mut slot = Some(MaterialState::new(base.clone()));
        let id_before = slot.as_ref().unwrap().id().clone();
        let initial_commit = slot.as_ref().unwrap().commit.get();
        let shape = slot.as_ref().unwrap().shape().clone();

        let mut changed = base;
        changed.material.glass.chains =
            test_chains("transmit { saturation 1; noise 0.04 type=\"fine\"; tint; }");
        // The type is a value: the shape, and so the program, stays.
        assert_eq!(
            MaterialShape::from_chains(&changed.material.glass.chains),
            *shape
        );
        assert!(!apply_resolved(&mut slot, Some(&changed)));
        assert_eq!(slot.as_ref().unwrap().id(), &id_before);
        assert_ne!(slot.as_ref().unwrap().commit.get(), initial_commit);
    }

    #[test]
    fn identical_parameters_are_not_damage() {
        let mut slot = Some(MaterialState::new(render_config("frost")));
        let background_id = Id::new();
        let backdrop_id = Id::new();
        let commit_before = slot.as_ref().unwrap().advance_commit(
            RenderTarget::Output,
            fingerprint(1, 1, &background_id, &backdrop_id),
        );

        let rebuilt = apply_resolved(&mut slot, Some(&render_config("frost")));

        assert!(!rebuilt);
        assert_eq!(
            slot.as_ref().unwrap().advance_commit(
                RenderTarget::Output,
                fingerprint(1, 1, &background_id, &backdrop_id)
            ),
            commit_before
        );
    }

    #[test]
    fn name_change_rebuilds_the_state() {
        let mut slot = Some(MaterialState::new(render_config("frost")));
        let id_before = slot.as_ref().unwrap().id().clone();

        let rebuilt = apply_resolved(&mut slot, Some(&render_config("clear")));

        let state = slot.as_ref().unwrap();
        assert!(rebuilt);
        assert_ne!(state.id(), &id_before);
        assert_eq!(state.material().name, "clear");
    }

    #[test]
    fn losing_the_material_clears_the_state() {
        let mut slot = Some(MaterialState::new(render_config("frost")));

        let rebuilt = apply_resolved(&mut slot, None);

        assert!(rebuilt);
        assert!(slot.is_none());
    }

    #[test]
    fn no_material_keeps_empty_slot() {
        let mut slot = None;

        let rebuilt = apply_resolved(&mut slot, None);

        assert!(!rebuilt);
        assert!(slot.is_none());
    }

    #[test]
    fn gaining_a_material_builds_the_state() {
        let mut slot = None;

        let rebuilt = apply_resolved(&mut slot, Some(&render_config("frost")));

        assert!(rebuilt);
        assert_eq!(slot.as_ref().unwrap().material().name, "frost");
    }

    #[test]
    fn backdrop_commit_advances_the_commit() {
        let state = MaterialState::new(render_config("frost"));
        let background_id = Id::new();
        let backdrop_id = Id::new();

        let a = state.advance_commit(
            RenderTarget::Output,
            fingerprint2(1, 1, &background_id, 1, &backdrop_id),
        );
        let b = state.advance_commit(
            RenderTarget::Output,
            fingerprint2(1, 1, &background_id, 2, &backdrop_id),
        );

        assert_ne!(a, b);
    }

    #[test]
    fn workspace_color_change_advances_the_commit() {
        let state = MaterialState::new(render_config("frost"));
        let background_id = Id::new();
        let backdrop_id = Id::new();

        let mut f = fingerprint2(1, 1, &background_id, 1, &backdrop_id);
        let a = state.advance_commit(RenderTarget::Output, f.clone());
        f.mapping.ws_color = [1., 0., 0., 1.];
        let b = state.advance_commit(RenderTarget::Output, f);

        assert_ne!(a, b);
    }

    #[test]
    fn background_mapping_change_advances_the_commit() {
        let state = MaterialState::new(render_config("frost"));
        let background_id = Id::new();
        let backdrop_id = Id::new();

        let mut f = fingerprint2(1, 1, &background_id, 1, &backdrop_id);
        let a = state.advance_commit(RenderTarget::Output, f.clone());
        f.mapping.bg_rect[0] = 0.25;
        let b = state.advance_commit(RenderTarget::Output, f);

        assert_ne!(a, b);
    }

    #[test]
    fn corner_radius_change_advances_the_commit() {
        // The radius is a uniform: smithay's damage tracker cannot see it,
        // and `apply_resolved` bumps only on a `glass` diff, so a config
        // reload that edits `geometry-corner-radius` alone would otherwise
        // leave the element's pixels stale.
        let state = MaterialState::new(render_config("frost"));
        let background_id = Id::new();
        let backdrop_id = Id::new();

        let mut f = fingerprint2(1, 1, &background_id, 1, &backdrop_id);
        let a = state.advance_commit(RenderTarget::Output, f.clone());
        f.corner_radius = CornerRadius {
            top_left: 16.,
            top_right: 16.,
            bottom_right: 16.,
            bottom_left: 16.,
        };
        let b = state.advance_commit(RenderTarget::Output, f);

        assert_ne!(a, b);
    }

    #[test]
    fn normalized_src_maps_into_texture_subrectangle() {
        let src = Rectangle::new(Point::new(0.25, 0.25), Size::new(0.5, 0.4));
        let texture_src = Rectangle::new(Point::new(10., 20.), Size::new(200., 100.));

        assert_eq!(
            map_normalized_src(src, texture_src),
            Rectangle::new(Point::new(60., 45.), Size::new(100., 40.))
        );
    }

    #[test]
    fn cropped_plain_window_fallback_maps_source_destination_and_regions() {
        let src = Rectangle::new(Point::new(0.5, 0.125), Size::new(0.375, 0.75));
        let dst = Rectangle::new(Point::new(100, 200), Size::new(400, 600));
        let win_src = Rectangle::new(Point::new(10., 20.), Size::new(800., 600.));
        let damage = [Rectangle::new(Point::new(0, 0), Size::new(400, 200))];
        let opaque = [Rectangle::new(Point::new(0, 0), Size::new(400, 600))];

        let subdraw = plain_window_subdraw(
            src,
            dst,
            [0.125, 0.25, 0.75, 0.5],
            win_src,
            &damage,
            &opaque,
        )
        .unwrap();

        assert_eq!(
            subdraw.src,
            Rectangle::new(Point::new(410., 20.), Size::new(400., 600.))
        );
        assert_eq!(
            subdraw.dst,
            Rectangle::new(Point::new(100, 300), Size::new(400, 400))
        );
        assert_eq!(
            subdraw.damage,
            [Rectangle::new(Point::new(0, 0), Size::new(400, 100))]
        );
        assert_eq!(
            subdraw.opaque_regions,
            [Rectangle::new(Point::new(0, 0), Size::new(400, 400))]
        );
    }

    #[test]
    fn cropped_plain_window_fallback_skips_when_window_is_outside_crop() {
        let src = Rectangle::new(Point::new(0., 0.), Size::new(0.25, 1.));
        let dst = Rectangle::new(Point::new(0, 0), Size::new(250, 1000));
        let win_src = Rectangle::new(Point::new(0., 0.), Size::new(500., 500.));

        assert!(plain_window_subdraw(src, dst, [0.5, 0., 0.5, 1.], win_src, &[], &[],).is_none());
    }

    /// The pipeline schema must say which stages `glass_signal_inputs` moves
    /// frame to frame: each such stage is animated and lists the response
    /// fields that drive it. A flash impulse boosts fringing, distortion and
    /// the tap count; a ripple impulse raises jelly activity, which drives the
    /// ripple normal and scales the ring glow; accent presence re-tints,
    /// colours the key light where a response asks for it, and colours a
    /// sweep that carries no accent of its own.
    #[test]
    fn pipeline_signal_driven_stages_are_declared() {
        use niri_config::material::pipeline::STAGES;
        use niri_config::ResolvedResponse;

        use crate::render_helpers::signal::{ImpulseFrame, SignalFrame};

        let declared = |id: &str, fields: &[&str]| {
            let stage = STAGES.iter().find(|s| s.id == id).unwrap();
            assert!(
                stage.animated,
                "{id} moves with signals and must be animated"
            );
            for field in fields {
                assert!(
                    stage.responses.contains(field),
                    "{id} moves with the {field} response and must list it"
                );
            }
        };
        const IMPULSES: &[&str] = &["ping", "done", "error"];

        let rest = SignalFrame {
            accent: None,
            level: 0.,
            breath: 0.,
            swing: 0.,
            blink: 1.,
            impulses: Default::default(),
            presence: 0.,
            tint_chroma: None,
            focus: 0.,
            beam: BeamFrame::REST,
        };
        let impulse = |selector: niri_config::ImpulseResponse| {
            let mut frame = rest.clone();
            frame.impulses[0] = ImpulseFrame {
                selector: selector as u8,
                envelope: 0.8,
                progress: 0.1,
                accent: None,
            };
            frame
        };
        let glass = ResolvedGlass::default();
        let response = ResolvedResponse::default();
        let still = glass_signal_inputs(&rest, &glass, &response);

        let flash = glass_signal_inputs(
            &impulse(niri_config::ImpulseResponse::Flash),
            &glass,
            &response,
        );
        assert_ne!(flash.chromatic_aberration, still.chromatic_aberration);
        declared("fringing", IMPULSES);
        assert_ne!(flash.distortion, still.distortion);
        declared("distortion", IMPULSES);
        assert_ne!(flash.samples, still.samples);
        declared("directional-blur", IMPULSES);

        let ripple = glass_signal_inputs(
            &impulse(niri_config::ImpulseResponse::Ripple),
            &glass,
            &response,
        );
        assert_ne!(ripple.activity_add, still.activity_add);
        declared("ripple", IMPULSES);
        declared("ring", IMPULSES);

        let glass = accepted_glass();
        let tinted = ResolvedResponse {
            accent_tint: 0.5,
            ..Default::default()
        };
        let absent = glass_signal_inputs(&accent_frame(Some([1., 0.133, 0.]), 0.), &glass, &tinted);
        let present =
            glass_signal_inputs(&accent_frame(Some([1., 0.133, 0.]), 1.), &glass, &tinted);
        assert_ne!(present.attenuation_color, absent.attenuation_color);
        declared("tint", &["accent", "accent-tint"]);
        declared("reflection", &["accent", "accent-tint"]);

        let taken = ResolvedResponse {
            key_light_accent: 1.,
            ..Default::default()
        };
        let absent = glass_signal_inputs(&accent_frame(Some([1., 0.133, 0.]), 0.), &glass, &taken);
        let present = glass_signal_inputs(&accent_frame(Some([1., 0.133, 0.]), 1.), &glass, &taken);
        assert_ne!(present.key_light, absent.key_light);
        declared("glint", &["accent", "key-light-accent"]);
        declared("edge-highlight", &["accent", "key-light-accent"]);

        // A sweep with no accent of its own borrows the frame's accent scaled
        // by presence, so its colour follows the accent signal frame to frame.
        let mut dim = impulse(niri_config::ImpulseResponse::Sweep);
        dim.accent = Some([1., 0.133, 0.]);
        dim.presence = 0.25;
        let mut bright = dim.clone();
        bright.presence = 1.;
        let sweep_rgb = |frame: &SignalFrame| {
            let inputs = glass_signal_inputs(frame, &glass, &response);
            SignalUniforms::from_frame(frame, &inputs, &glass, &response).impulse_rgb[0]
        };
        assert_ne!(sweep_rgb(&dim), sweep_rgb(&bright));
        declared("sweeps", IMPULSES);
        declared("sweeps", &["accent"]);
    }

    #[test]
    fn the_view_uniforms_at_the_identity_pose_correct_nothing() {
        let id = swing_view(ViewPose::identity(DVec2::new(0.6, 0.8), 6.), None);
        let camera = Camera::new(&id.pose, DVec2::ZERO, DVec2::splat(100.));
        let on = view_uniforms(&id, &camera, [0., 0., 1., 1.], [1., 0., 0., 1.]);
        assert_eq!(on[0], Uniform::new("mat_view_on", UniformValue::_1i(1)));
        assert_eq!(
            on[1],
            Uniform::new("mat_view", [-0f32, 0., 0., 1.]),
            "every correction is zero"
        );
        assert_eq!(on[2], Uniform::new("mat_view_dir", [0.6f32, 0.8]));
        assert_eq!(on[3], Uniform::new("mat_view_quad", [0f32, 0., 1., 1.]));
        assert_eq!(on[4], Uniform::new("mat_view_seed", [1f32, 0., 0., 1.]));
    }

    #[test]
    fn jelly_seed_reset_is_isolated_per_thread() {
        use std::sync::{Arc, Barrier};

        view::hooks::reset_jelly_seed();
        let expected_first = MaterialState::new(render_config("frost")).jelly_seed();
        let expected_second = MaterialState::new(render_config("frost")).jelly_seed();
        assert_ne!(expected_first, expected_second);

        let before_other = Arc::new(Barrier::new(2));
        let after_other = Arc::new(Barrier::new(2));
        let b1 = before_other.clone();
        let b2 = after_other.clone();
        let worker = std::thread::spawn(move || {
            b1.wait();
            for _ in 0..5 {
                let _ = MaterialState::new(render_config("frost"));
            }
            view::hooks::reset_jelly_seed();
            let _ = MaterialState::new(render_config("frost"));
            b2.wait();
        });

        view::hooks::reset_jelly_seed();
        before_other.wait();
        after_other.wait();
        let first = MaterialState::new(render_config("frost")).jelly_seed();
        let second = MaterialState::new(render_config("frost")).jelly_seed();
        worker.join().unwrap();

        assert_eq!(
            first, expected_first,
            "another thread perturbed this thread's reset seed"
        );
        assert_eq!(
            second, expected_second,
            "another thread perturbed this thread's seed sequence"
        );
    }
}
