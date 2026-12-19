use core::f64;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use glam::DVec2;
use niri_config::utils::MergeWith as _;
use niri_config::{
    Color, CornerRadius, GradientInterpolation, MaterialRef, ResolvedGlass, ResolvedResponse,
};
use niri_ipc::WindowLayout;
use smithay::backend::renderer::element::{Element, Kind};
use smithay::backend::renderer::gles::{GlesRenderer, GlesTexProgram};
use smithay::backend::renderer::Texture as _;
use smithay::utils::{Logical, Point, Rectangle, Scale, Size};

use super::drag_follower::{DragFollower, FollowSpring};
use super::focus_ring::{FocusRing, FocusRingRenderElement};
use super::opening_window::{OpenAnimation, OpeningWindowRenderElement};
use super::shadow::Shadow;
use super::{
    HitType, LayoutElement, LayoutElementRenderElement, LayoutElementRenderSnapshot, Options,
    SizeFrac, RESIZE_ANIMATION_THRESHOLD,
};
use crate::animation::{Animation, Clock};
use crate::layout::SizingMode;
use crate::niri_render_elements;
use crate::render_helpers::background_effect::BackgroundEffectElement;
use crate::render_helpers::border::BorderRenderElement;
use crate::render_helpers::clipped_surface::{ClippedSurfaceRenderElement, RoundedCornerDamage};
use crate::render_helpers::damage::ExtraDamage;
use crate::render_helpers::effect_buffer::EffectBuffer;
use crate::render_helpers::material::optics::{self, OpticFrame};
use crate::render_helpers::material::ring::{self, BeamFrame};
use crate::render_helpers::material::view::{self, SwingFrom, ViewPose};
use crate::render_helpers::material::{
    apply_resolved, background_mapping, bevel_depth, drawn_area, glass_signal_inputs, jelly_state,
    material_frame, slab_reach, ElementView, GlassSignalFingerprint, GlassSignalInputs,
    InputFingerprint, JellyFingerprint, JellyUniforms, MaterialFrame, MaterialRenderConfig,
    MaterialRenderElement, MaterialState, SignalUniforms,
};
use crate::render_helpers::offscreen::{OffscreenBuffer, OffscreenRenderElement};
use crate::render_helpers::renderer::NiriRenderer;
use crate::render_helpers::resize::ResizeRenderElement;
use crate::render_helpers::shaders::material_programs::ProgramPair;
use crate::render_helpers::shadow::ShadowRenderElement;
use crate::render_helpers::signal::{
    solve, EffectiveSignal, FrameInputs, SignalFingerprint, Swing, SwingEase,
};
use crate::render_helpers::snapshot::RenderSnapshot;
use crate::render_helpers::solid_color::{SolidColorBuffer, SolidColorRenderElement};
use crate::render_helpers::xray::{Xray, XrayPos};
use crate::render_helpers::{RenderCtx, RenderTarget};
use crate::utils::transaction::Transaction;
use crate::utils::{
    baba_is_float_offset, round_logical_in_physical, round_logical_in_physical_max1,
};

/// Toplevel window with decorations.
#[derive(Debug)]
pub struct Tile<W: LayoutElement> {
    /// The toplevel window itself.
    window: W,

    /// The border around the window.
    border: FocusRing,

    /// The focus ring around the window.
    focus_ring: FocusRing,

    /// The shadow around the window.
    shadow: Shadow,

    /// This tile's current sizing mode.
    ///
    /// This will update only when the `window` actually goes maximized or fullscreen, rather than
    /// right away, to avoid black backdrop flicker before the window has had a chance to resize.
    sizing_mode: SizingMode,

    /// The black backdrop for fullscreen windows.
    fullscreen_backdrop: SolidColorBuffer,

    /// Whether the tile should float upon unfullscreening.
    pub(super) restore_to_floating: bool,

    /// The size that the window should assume when going floating.
    ///
    /// This is generally the last size the window had when it was floating. It can be unknown if
    /// the window starts out in the tiling layout or fullscreen.
    pub(super) floating_window_size: Option<Size<i32, Logical>>,

    /// The position that the tile should assume when going floating, relative to the floating
    /// space working area.
    ///
    /// This is generally the last position the tile had when it was floating. It can be unknown if
    /// the window starts out in the tiling layout.
    pub(super) floating_pos: Option<Point<f64, SizeFrac>>,

    /// Currently selected preset width index when this tile is floating.
    pub(super) floating_preset_width_idx: Option<usize>,

    /// Currently selected preset height index when this tile is floating.
    pub(super) floating_preset_height_idx: Option<usize>,

    /// The animation upon opening a window.
    open_animation: Option<OpenAnimation>,

    /// The animation of the window resizing.
    resize_animation: Option<ResizeAnimation>,

    /// The animation of a tile visually moving horizontally.
    move_x_animation: Option<MoveAnimation>,

    /// The animation of a tile visually moving vertically.
    move_y_animation: Option<MoveAnimation>,

    /// Follow-lag of an interactive move: decays on the tile through release
    /// (docs/materials/motion.md#drag-follow-lag).
    drag_follower: Option<DragFollower>,

    /// The animation of the tile's opacity.
    pub(super) alpha_animation: Option<AlphaAnimation>,

    /// Offset during the initial interactive move rubberband.
    pub(super) interactive_move_offset: Point<f64, Logical>,

    /// Snapshot of the last render for use in the close animation.
    unmap_snapshot: Option<TileRenderSnapshot>,

    /// Extra damage for clipped surface corner radius changes.
    rounded_corner_damage: RoundedCornerDamage,

    /// The view size for the tile's workspace.
    ///
    /// Used as the fullscreen target size.
    view_size: Size<f64, Logical>,

    /// Scale of the output the tile is on (and rounds its sizes to).
    scale: f64,

    /// Clock for driving animations.
    pub(super) clock: Clock,

    /// State for slice-0 material rendering.
    material: Option<MaterialState>,

    signal_crossfade: Option<SignalCrossfade>,
    signal_target: Option<(f32, Option<[f32; 3]>)>,
    signal_frame_cache: RefCell<Option<(EffectiveSignal, FrameInputs)>>,
    /// The attention light's ease between swings (docs/materials/signals.md#attention-light).
    swing_ease: Option<SwingEaseAnim>,
    /// What the light swung to at the last frame: the motion and the swing, `None` at rest.
    swing_target: Option<(niri_ipc::SignalMotion, Swing)>,
    signal_render_visible: bool,
    /// Whether the swing's footprint was in view at the last `update_render_elements`: what
    /// keeps a running swing on the animation loop, even for a pane whose resting slab is hidden.
    view_swing_visible: bool,
    /// Whether this tile was active at the last `update_render_elements`.
    active: bool,
    /// The input-activity gate at the last `update_render_elements`
    /// (docs/materials/motion.md#focus-activity).
    input_active: bool,
    focus_crossfade: Option<FocusCrossfade>,
    focus_beam: Option<FocusBeam>,
    view_swing: Option<ViewSwing>,

    /// Configurable properties of the layout.
    pub(super) options: Rc<Options>,
}

niri_render_elements! {
    TileRenderElement<R> => {
        LayoutElement = LayoutElementRenderElement<R>,
        FocusRing = FocusRingRenderElement,
        SolidColor = SolidColorRenderElement,
        Opening = OpeningWindowRenderElement,
        Resize = ResizeRenderElement,
        Material = MaterialRenderElement,
        Border = BorderRenderElement,
        Shadow = ShadowRenderElement,
        ClippedSurface = ClippedSurfaceRenderElement<R>,
        Offscreen = OffscreenRenderElement,
        ExtraDamage = ExtraDamage,
        BackgroundEffect = BackgroundEffectElement,
    }
}

pub type TileRenderSnapshot =
    RenderSnapshot<TileRenderElement<GlesRenderer>, TileRenderElement<GlesRenderer>>;

/// Whether a material's backdrop blur is actually on, given the global switch.
///
/// `BlurOptions` carries only `passes` and `offset` and drops `off`, so any
/// consumer that re-derived this would silently ignore `blur { off }` — the
/// same reason the background effect gates separately at
/// `src/render_helpers/background_effect.rs:172`.
fn backdrop_blur_enabled(glass: &ResolvedGlass, blur: &niri_config::Blur) -> bool {
    glass.backdrop_blur && !blur.off
}

/// The material a window resolves to under the current config, if any.
///
/// A name the current config does not define is not an error. `reload_config`
/// updates the layout before it recomputes window rules, so a tile is
/// re-resolved against the new config while its window still carries the name
/// resolved against the old one — the case a rename or a removal produces.
/// Config parsing rejects genuinely dangling references, so the only reachable
/// miss is that transient one; dropping the material lets `apply_resolved`
/// clear the state, and the rule recompute that follows re-resolves the tile
/// through `Tile::update_window`.
///
/// The global `blur { off }` switch is applied here, so every consumer
/// downstream reads one already-gated value rather than re-deriving it.
/// The noise and saturation inherit rule lives in their optics, which read
/// the gated value through `OpticFrame`.
fn resolve_material(
    reference: Option<&MaterialRef>,
    options: &Options,
) -> Option<MaterialRenderConfig> {
    let reference = reference?;
    let mut material = options.materials.get(&reference.name).cloned()?;
    let backdrop_blur = backdrop_blur_enabled(&material.glass, &options.blur);
    material.glass.backdrop_blur = backdrop_blur;
    let selected = material.response(reference.response.as_deref());
    material.responses = vec![(String::from("default"), selected)];
    Some(MaterialRenderConfig { material })
}

/// Routes one window render element through the clip-to-geometry path:
/// clipped Wayland surface, radius-rounded blocked-out solid color, or
/// passthrough — the same behavior with and without a material.
fn clip_window_element<R: NiriRenderer>(
    elem: LayoutElementRenderElement<R>,
    scale: Scale<f64>,
    geo: Rectangle<f64, Logical>,
    radius: CornerRadius,
    clip_to_geometry: bool,
    clip_shader: Option<&GlesTexProgram>,
    has_border_shader: bool,
) -> TileRenderElement<R> {
    match elem {
        LayoutElementRenderElement::Wayland(elem) => {
            // If we should clip to geometry, render a clipped window.
            if clip_to_geometry {
                if let Some(shader) = clip_shader {
                    if ClippedSurfaceRenderElement::will_clip(&elem, scale, geo, radius) {
                        return ClippedSurfaceRenderElement::new(
                            elem,
                            scale,
                            geo,
                            shader.clone(),
                            radius,
                        )
                        .into();
                    }
                }
            }

            // Otherwise, render it normally.
            LayoutElementRenderElement::Wayland(elem).into()
        }
        LayoutElementRenderElement::SolidColor(elem) => {
            // In this branch we're rendering a blocked-out window with a solid
            // color. We need to render it with a rounded corner shader even if
            // clip_to_geometry is false, because in this case we're assuming that
            // the unclipped window CSD already has corners rounded to the
            // user-provided radius, so our blocked-out rendering should match that
            // radius.
            if radius != CornerRadius::default() && has_border_shader {
                return BorderRenderElement::new(
                    geo.size,
                    Rectangle::from_size(geo.size),
                    GradientInterpolation::default(),
                    Color::from_color32f(elem.color()),
                    Color::from_color32f(elem.color()),
                    0.,
                    Rectangle::from_size(geo.size),
                    0.,
                    radius,
                    scale.x as f32,
                    1.,
                )
                .with_location(geo.loc)
                .into();
            }

            // Otherwise, render the solid color as is.
            LayoutElementRenderElement::SolidColor(elem).into()
        }
        elem @ LayoutElementRenderElement::BackgroundEffect(_) => {
            // This is only used on popups for now. If subsurface blur is implemented, this
            // will need to be handled somehow.
            error!("background effect clipping is unimplemented");
            elem.into()
        }
    }
}

#[derive(Debug)]
struct ResizeAnimation {
    anim: Animation,
    size_from: Size<f64, Logical>,
    snapshot: LayoutElementRenderSnapshot,
    offscreen: OffscreenBuffer,
    tile_size_from: Size<f64, Logical>,
    // If the resize involved the fullscreen state at some point, this is the progress toward the
    // fullscreen state. Used for things like fullscreen backdrop alpha.
    //
    // Note that this can be set even if this specific resize is between two non-fullscreen states,
    // for example when issuing a new resize during an unfullscreen resize.
    fullscreen_progress: Option<Animation>,
    // Similar to above but for fullscreen-or-maximized.
    expanded_progress: Option<Animation>,
}

#[derive(Debug)]
struct MoveAnimation {
    anim: Animation,
    from: f64,
}

#[derive(Debug)]
pub(super) struct AlphaAnimation {
    pub(super) anim: Animation,
    /// Whether the animation should persist after it's done.
    ///
    /// This is used by things like interactive move which need to animate alpha to
    /// semitransparent, then hold it at semitransparent for a while, until the operation
    /// completes.
    pub(super) hold_after_done: bool,
    offscreen: OffscreenBuffer,
}

#[derive(Debug)]
struct SignalCrossfade {
    anim: Animation,
    level_from: f32,
    level_to: f32,
    /// Straight colors. `None` on one side means that side has no accent;
    /// the other side's color is held for the whole fade and `presence`
    /// carries the fade.
    accent_from: Option<[f32; 3]>,
    accent_to: Option<[f32; 3]>,
    presence_from: f32,
    presence_to: f32,
    /// Tint chromaticity at each end (`accent_chroma`), held like the
    /// accent when one side has none.
    tint_from: Option<[f32; 3]>,
    tint_to: Option<[f32; 3]>,
}

struct MaterialDynamics {
    jelly_fingerprint: JellyFingerprint,
    jelly_uniforms: JellyUniforms,
    signal_fingerprint: SignalFingerprint,
    signal_uniforms: SignalUniforms,
    glass_signal_fingerprint: GlassSignalFingerprint,
    glass_signal: GlassSignalInputs,
    optics: Vec<smithay::backend::renderer::gles::Uniform<'static>>,
    /// This frame's pose of the rigid tilt; `None` at rest.
    view: Option<ViewPose>,
}

/// One point of the signal crossfade.
#[derive(Debug, Clone, Copy, PartialEq)]
struct CrossfadePoint {
    level: f32,
    /// Straight linear accent; `presence` says how much of it shows.
    accent: Option<[f32; 3]>,
    presence: f32,
    /// Interpolated between the endpoints, never derived from `accent`;
    /// `None` exactly when `accent` is.
    tint_chroma: Option<[f32; 3]>,
}

impl CrossfadePoint {
    /// A settled target: presence 1 with an accent, else 0.
    fn settled(level: f32, accent: Option<[f32; 3]>) -> Self {
        Self {
            level,
            accent,
            presence: if accent.is_some() { 1. } else { 0. },
            tint_chroma: accent.map(crate::render_helpers::signal::accent_chroma),
        }
    }
}

/// Linear interpolation that holds the present side when the other is absent.
fn lerp_held(from: Option<[f32; 3]>, to: Option<[f32; 3]>, t: f32) -> Option<[f32; 3]> {
    match (from, to) {
        (Some(a), Some(b)) => Some([0, 1, 2].map(|i| a[i] + (b[i] - a[i]) * t)),
        (None, Some(b)) => Some(b),
        (Some(a), None) => Some(a),
        (None, None) => None,
    }
}

impl SignalCrossfade {
    /// The crossfade at the current clock.
    fn current(&self) -> CrossfadePoint {
        self.at(self.anim.clamped_value() as f32)
    }

    /// The crossfade at fraction `t`.
    fn at(&self, t: f32) -> CrossfadePoint {
        CrossfadePoint {
            level: self.level_from + (self.level_to - self.level_from) * t,
            accent: lerp_held(self.accent_from, self.accent_to, t),
            presence: self.presence_from + (self.presence_to - self.presence_from) * t,
            tint_chroma: lerp_held(self.tint_from, self.tint_to, t),
        }
    }
}

/// Where a new signal crossfade starts: the current point of a running
/// one (so an interrupted fade continues from where it is), else the last
/// settled target, else quiet.
fn crossfade_origin(
    running: Option<&SignalCrossfade>,
    settled: Option<(f32, Option<[f32; 3]>)>,
) -> CrossfadePoint {
    running
        .map(SignalCrossfade::current)
        .or(settled.map(|(level, accent)| CrossfadePoint::settled(level, accent)))
        .unwrap_or(CrossfadePoint::settled(0., None))
}

/// The attention light easing from where it was drawn when its swing changed to
/// where the new swing puts it.
#[derive(Debug)]
struct SwingEaseAnim {
    anim: Animation,
    /// The offset drawn when the swing changed, as a share of the perimeter.
    from: f32,
}

impl SwingEaseAnim {
    fn current(&self) -> SwingEase {
        SwingEase {
            from: self.from,
            t: self.anim.clamped_value() as f32,
        }
    }
}

#[derive(Debug)]
struct FocusCrossfade {
    anim: Animation,
    from: f32,
    to: f32,
}

impl FocusCrossfade {
    fn current(&self) -> f32 {
        self.from + (self.to - self.from) * self.anim.clamped_value() as f32
    }
}

/// One beam of the ring's light around the face on focus gain
/// (docs/materials/motion.md#ring-beam). Only the start and the speed are snapshotted.
/// The run's end is decided in `material_dynamics`, on the perimeter of the
/// face it has just computed for this frame — never on a cached limit, so a
/// window that grows past an old limit keeps its beam.
#[derive(Debug)]
struct FocusBeam {
    /// Start instant on the unadjusted clock.
    started: Duration,
    /// px/s, snapshotted so a reload mid-run does not jump the head.
    speed: f64,
    /// Set on the first geometry evaluation; disables the unrendered timeout.
    rendered: Cell<bool>,
    /// Set by the frame that saw the head past `ring::run_length` (the tail
    /// cleared, or the decay gone dark); the next `advance_animations` drops
    /// the beam.
    done: Cell<bool>,
}

impl FocusBeam {
    fn elapsed(&self, clock: &Clock) -> Duration {
        clock.now_unadjusted().saturating_sub(self.started)
    }

    fn head_px(&self, clock: &Clock) -> f64 {
        self.speed * self.elapsed(clock).as_secs_f64()
    }

    /// A clock set to complete instantly (the fixtures' fast-forward; in
    /// production it mirrors `animations { off }`, which already cuts the
    /// beam) finishes at once; a rendered frame that saw the run complete
    /// finishes it; and a beam that has never rendered expires at
    /// `BEAM_MAX_RUN`. A rendered beam has no wall-clock cap: even a slow
    /// run must finish its lap and tail on the current geometry.
    fn is_done(&self, clock: &Clock) -> bool {
        clock.should_complete_instantly()
            || self.done.get()
            || (!self.rendered.get() && self.elapsed(clock) >= ring::BEAM_MAX_RUN)
    }
}

/// The rigid tilt's swing on focus gain (docs/materials/motion.md#rigid-tilt). Everything is
/// snapshotted at the start, so a reload or a material swap mid-run does not move the pane; the
/// `Layout` starts it, never the tile's own focus flag.
#[derive(Debug)]
struct ViewSwing {
    /// Start instant on the unadjusted clock.
    started: Duration,
    /// Peak angle, degrees.
    peak: f64,
    settle: Duration,
    /// κ.
    kappa: f64,
    /// Unit direction in output-local logical coordinates.
    dir: DVec2,
}

impl ViewSwing {
    fn elapsed(&self, clock: &Clock) -> Duration {
        clock.now_unadjusted().saturating_sub(self.started)
    }

    fn is_done(&self, clock: &Clock) -> bool {
        clock.should_complete_instantly() || self.elapsed(clock) >= self.settle
    }

    /// The pose now; `None` once done, and on the frames where the curve is exactly zero.
    fn pose(&self, clock: &Clock) -> Option<ViewPose> {
        if self.is_done(clock) {
            return None;
        }
        ViewPose::at(
            self.peak,
            self.settle,
            self.elapsed(clock),
            self.dir,
            self.kappa,
        )
    }
}

/// A swing's direction with no usable origin: the pane's own seed keeps two panes apart, and
/// the start instant keeps one pane's successive fallbacks from repeating.
fn fallback_direction(material: &MaterialState, started: Duration) -> [f64; 2] {
    view::seeded_direction(material.jelly_seed()[0].to_bits() ^ started.as_millis() as u32)
}

impl<W: LayoutElement> Tile<W> {
    pub fn new(
        window: W,
        view_size: Size<f64, Logical>,
        scale: f64,
        clock: Clock,
        options: Rc<Options>,
    ) -> Self {
        let rules = window.rules();
        let border_config = options.layout.border.merged_with(&rules.border);
        let focus_ring_config = options.layout.focus_ring.merged_with(&rules.focus_ring);
        let shadow_config = options.layout.shadow.merged_with(&rules.shadow);
        let sizing_mode = window.sizing_mode();
        let material =
            resolve_material(window.rules().material.as_ref(), &options).map(MaterialState::new);

        Self {
            window,
            border: FocusRing::new(border_config.into()),
            focus_ring: FocusRing::new(focus_ring_config),
            shadow: Shadow::new(shadow_config),
            sizing_mode,
            fullscreen_backdrop: SolidColorBuffer::new((0., 0.), [0., 0., 0., 1.]),
            restore_to_floating: false,
            floating_window_size: None,
            floating_pos: None,
            floating_preset_width_idx: None,
            floating_preset_height_idx: None,
            open_animation: None,
            resize_animation: None,
            move_x_animation: None,
            move_y_animation: None,
            drag_follower: None,
            alpha_animation: None,
            interactive_move_offset: Point::from((0., 0.)),
            unmap_snapshot: None,
            rounded_corner_damage: Default::default(),
            view_size,
            scale,
            clock,
            material,
            signal_crossfade: None,
            signal_target: Some((0., None)),
            signal_frame_cache: RefCell::new(None),
            swing_ease: None,
            swing_target: None,
            signal_render_visible: false,
            view_swing_visible: false,
            active: false,
            input_active: true,
            focus_crossfade: None,
            focus_beam: None,
            view_swing: None,
            options,
        }
    }

    pub fn update_config(
        &mut self,
        view_size: Size<f64, Logical>,
        scale: f64,
        options: Rc<Options>,
    ) {
        // If preset widths or heights changed, clear our stored preset index.
        if self.options.layout.preset_column_widths != options.layout.preset_column_widths {
            self.floating_preset_width_idx = None;
        }
        if self.options.layout.preset_window_heights != options.layout.preset_window_heights {
            self.floating_preset_height_idx = None;
        }

        self.view_size = view_size;
        self.scale = scale;
        self.options = options;
        // Off, easing, or a spring that cannot settle ends drag lag. A changed
        // spring takes over continuously; instant completion is handled on advance.
        match FollowSpring::from_config(&self.options.animations.window_movement.0) {
            None => self.drag_follower = None,
            Some(spring) if spring.stiffness <= 0. => self.drag_follower = None,
            Some(spring) => {
                if let Some(f) = &mut self.drag_follower {
                    if f.spring() != spring {
                        f.set_spring(self.clock.now(), spring);
                    }
                }
            }
        }
        self.cut_beam_if_forbidden();
        self.cut_view_swing_if_forbidden();

        let round_max1 = |logical| round_logical_in_physical_max1(self.scale, logical);

        let rules = self.window.rules();

        let mut border_config = self.options.layout.border.merged_with(&rules.border);
        border_config.width = round_max1(border_config.width);
        self.border.update_config(border_config.into());

        let mut focus_ring_config = self
            .options
            .layout
            .focus_ring
            .merged_with(&rules.focus_ring);
        focus_ring_config.width = round_max1(focus_ring_config.width);
        self.focus_ring.update_config(focus_ring_config);

        let shadow_config = self.options.layout.shadow.merged_with(&rules.shadow);
        self.shadow.update_config(shadow_config);

        self.window.update_config(self.options.blur);
        self.refresh_material();
    }

    pub fn update_shaders(&mut self) {
        self.border.update_shaders();
        self.focus_ring.update_shaders();
        self.shadow.update_shaders();
    }

    /// Re-resolves this tile's material from its window rules and the current config, keeping the
    /// existing state when only parameters changed.
    fn refresh_material(&mut self) {
        let resolved = resolve_material(self.window.rules().material.as_ref(), &self.options);
        apply_resolved(&mut self.material, resolved.as_ref());
        self.cut_beam_if_forbidden();
        self.cut_view_swing_if_forbidden();
    }

    /// Crossfaded focus, 0 to 1.
    fn focus_value(&self) -> f32 {
        self.focus_crossfade
            .as_ref()
            .map(FocusCrossfade::current)
            .unwrap_or(if self.active { 1. } else { 0. })
    }

    /// Whether the policy allows motion at all: `motion full`, animations on.
    fn motion_allowed(&self) -> bool {
        self.options.signal.motion == niri_config::SignalMotionPolicy::Full
            && !self.options.animations.off
    }

    /// Whether the policy and response allow the ring's beam to move at all: `focus
    /// ring-light` and `motion_allowed`. This is the cut rule's test; it says
    /// nothing about the speed, which is snapshotted per beam.
    fn beam_allowed(&self, response: &ResolvedResponse) -> bool {
        response.focus == niri_config::FocusResponse::RingLight && self.motion_allowed()
    }

    /// Start eligibility: allowed, and the response asks for a beam.
    fn beam_permitted(&self, response: &ResolvedResponse) -> bool {
        self.beam_allowed(response) && response.ring_beam_speed > 0.
    }

    /// Cut rule: a beam in progress ends at rest the moment motion is no
    /// longer allowed (policy, animations, or the response's focus changed).
    /// A reload that only changes `ring-beam-speed`, to zero included,
    /// leaves the running beam on its snapshotted speed.
    fn cut_beam_if_forbidden(&mut self) {
        let allowed = self
            .material
            .as_ref()
            .is_some_and(|material| self.beam_allowed(&material.material().response(None)));
        if !allowed {
            self.focus_beam = None;
        }
    }

    /// Starts the swing for a focus gain the `Layout` observed
    /// (docs/materials/motion.md#swing-origin). Nothing
    /// happens without a material, at `view-tilt 0`, when motion is not allowed, on an
    /// ineligible tile, or while a swing runs: a pane refocused mid-swing finishes the swing it
    /// has.
    pub fn start_view_swing(&mut self, from: SwingFrom) {
        if self
            .view_swing
            .as_ref()
            .is_some_and(|swing| !swing.is_done(&self.clock))
        {
            return;
        }
        let Some(material) = &self.material else {
            return;
        };
        let response = material.material().response(None);
        if response.view_tilt <= 0. || !self.motion_allowed() || !self.view_swing_eligible() {
            return;
        }
        let started = self.clock.now_unadjusted();
        let dir = match from {
            SwingFrom::Origin(dir) => dir,
            SwingFrom::Fallback => fallback_direction(material, started),
        };
        self.view_swing = Some(ViewSwing {
            started,
            peak: response.view_tilt,
            settle: Duration::from_secs_f64(response.view_tilt_settle / 1000.),
            kappa: response.view_distance,
            dir: DVec2::from(dir),
        });
    }

    /// What a swing asks of the tile itself (docs/materials/signals.md#focus-tilt): not
    /// fullscreen or opening, border and focus ring off,
    /// and a background effect that does not draw.
    fn view_swing_eligible(&self) -> bool {
        !self.sizing_mode.is_fullscreen()
            && self.fullscreen_progress() == 0.
            && self.open_animation.is_none()
            && self.border.is_off()
            && self.focus_ring.is_off()
            && !self.window.background_effect_visible()
    }

    /// Cut rule for the swing: it ends at rest the moment motion is no longer allowed. A reload
    /// that only changes `view-tilt` or `view-distance` leaves a running swing on its snapshot.
    fn cut_view_swing_if_forbidden(&mut self) {
        if !self.motion_allowed() {
            self.view_swing = None;
        }
    }

    /// This frame's pose: the frozen renders' forced one, else the running swing's.
    pub(crate) fn view_pose(&self) -> Option<ViewPose> {
        #[cfg(test)]
        if let Some(pose) = view::hooks::POSE.with(std::cell::Cell::get) {
            return Some(pose);
        }
        self.view_swing
            .as_ref()
            .and_then(|swing| swing.pose(&self.clock))
    }

    #[cfg(test)]
    pub(crate) fn view_swing_start(&self) -> Option<(Duration, [f64; 2])> {
        self.view_swing
            .as_ref()
            .map(|swing| (swing.started, swing.dir.to_array()))
    }

    /// The direction a fallback swing started at `started` takes on this tile, so layout tests
    /// can tell a fallback from an origin direction.
    #[cfg(test)]
    pub(crate) fn fallback_direction_at(&self, started: Duration) -> [f64; 2] {
        fallback_direction(self.material.as_ref().expect("a glass tile"), started)
    }

    /// Stage 1 plus crossfade bookkeeping. Returns the effective signal and
    /// the crossfaded frame inputs, or `None` when the window has no signal,
    /// no crossfade is running and the tile is neither focused nor fading.
    fn signal_for_frame(
        &mut self,
        response: &ResolvedResponse,
        seed: f32,
    ) -> Option<(EffectiveSignal, FrameInputs)> {
        use crate::render_helpers::signal::{
            color_linear, eased_swing_offset, effective, level_value, swing_offset,
        };

        let folded = self.window.signal(self.clock.now_unadjusted());
        let eff = folded
            .as_ref()
            .map(|folded| {
                effective(
                    folded,
                    self.options.signal.motion,
                    response,
                    self.input_active,
                )
            })
            .unwrap_or(EffectiveSignal {
                accent: None,
                level: niri_ipc::SignalLevel::Quiet,
                motion: niri_ipc::SignalMotion::Static,
                swing: None,
                impulses: vec![],
            });
        let target = (level_value(eff.level), eff.accent.map(color_linear));

        if self.signal_target != Some(target) {
            let from = crossfade_origin(self.signal_crossfade.as_ref(), self.signal_target);
            let to = CrossfadePoint::settled(target.0, target.1);
            self.signal_crossfade = Some(SignalCrossfade {
                anim: Animation::new(
                    self.clock.clone(),
                    0.,
                    1.,
                    0.,
                    self.options.animations.material_signal.0,
                ),
                level_from: from.level,
                level_to: to.level,
                accent_from: from.accent,
                accent_to: to.accent,
                presence_from: from.presence,
                presence_to: to.presence,
                tint_from: from.tint_chroma,
                tint_to: to.tint_chroma,
            });
            self.signal_target = Some(target);
        }

        // Any change to what swings the attention light (its motion gate, the
        // signal's motion or level, a reloaded rate or travel) eases the light
        // from where it is drawn to where the new swing puts it, instead of
        // jumping there.
        let swing_target = eff.swing.map(|swing| (eff.motion, swing));
        if self.swing_target != swing_target {
            let now = self.clock.now_unadjusted();
            let live = self.swing_target.map_or(0., |(motion, swing)| {
                swing_offset(motion, Some(swing), now, seed)
            });
            let from =
                eased_swing_offset(live, self.swing_ease.as_ref().map(SwingEaseAnim::current));
            self.swing_ease = Some(SwingEaseAnim {
                anim: Animation::new(
                    self.clock.clone(),
                    0.,
                    1.,
                    0.,
                    self.options.animations.material_signal.0,
                ),
                from,
            });
            self.swing_target = swing_target;
        }

        let focus = if response.focus == niri_config::FocusResponse::RingLight {
            self.focus_value()
        } else {
            0.
        };
        let focus_fading = self
            .focus_crossfade
            .as_ref()
            .is_some_and(|crossfade| !crossfade.anim.is_done());
        if folded.is_none()
            && self.signal_crossfade.is_none()
            && self.swing_ease.is_none()
            && focus <= 0.
            && !focus_fading
        {
            return None;
        }

        let point = self
            .signal_crossfade
            .as_ref()
            .map(SignalCrossfade::current)
            .unwrap_or(CrossfadePoint::settled(target.0, target.1));
        // The beam's frame values need the geometry; `material_dynamics`
        // fills them on its local copy of these inputs.
        Some((
            eff,
            FrameInputs {
                level: point.level,
                accent: point.accent,
                presence: point.presence,
                tint_chroma: point.tint_chroma,
                focus,
                beam: BeamFrame::REST,
                swing_ease: self.swing_ease.as_ref().map(SwingEaseAnim::current),
            },
        ))
    }

    /// What the optics may depend on this frame beyond their configuration.
    fn optic_frame<'a>(
        &'a self,
        material: &MaterialState,
        logical_now: Duration,
    ) -> OpticFrame<'a> {
        OpticFrame {
            logical_now,
            motion: self.options.signal.motion,
            animations_off: self.options.animations.off,
            backdrop_blur: material.material().glass.backdrop_blur,
            blur: &self.options.blur,
            seed: material.jelly_seed()[0],
        }
    }

    /// The optic uniforms for a frame at real time `now`, sampled from the
    /// shared optic timeline; records the render sample the idle hold keeps.
    pub(super) fn render_optics(
        &self,
        material: &MaterialState,
        now: Duration,
    ) -> Vec<smithay::backend::renderer::gles::Uniform<'static>> {
        let time = self.clock.optic_time(now);
        self.clock.record_optic_render(time.logical_now);
        optics::values(
            &material.material().glass,
            &self.optic_frame(material, time.logical_now),
            material.shape(),
        )
    }

    /// The per-frame material state for the rendered `frame` and the
    /// `corner_radius` the element gets: jelly, signal, optics. The one place
    /// the beam's frame values are computed and its run is ended, on the
    /// face this frame draws.
    fn material_dynamics(
        &self,
        material: &MaterialState,
        frame: &MaterialFrame,
        corner_radius: CornerRadius,
        motion_residual: Point<f64, Logical>,
        size_residual: (f64, f64),
        window_size: Size<f64, Logical>,
    ) -> MaterialDynamics {
        let glass = &material.material().glass;
        let response = material.material().response(None);
        let now = self.clock.now_unadjusted();
        let optics = self.render_optics(material, now);
        let max_flex = 0.25 * bevel_depth(f64::from(frame.chamfer), glass.thickness);
        let mut jelly = jelly_state(
            motion_residual,
            size_residual,
            window_size,
            glass.jelly_flex,
            max_flex,
        );
        let signal = self.signal_frame_cache.borrow().clone();
        let (signal_fingerprint, glass_signal, signal_uniforms) = match &signal {
            Some((effective, inputs)) => {
                let mut inputs = *inputs;
                if let Some(beam) = self
                    .focus_beam
                    .as_ref()
                    .filter(|beam| !beam.is_done(&self.clock))
                {
                    beam.rendered.set(true);
                    // The face the shader draws this frame: the rendered slab,
                    // its chamfer, the element's fitted radius, the jelly resize.
                    let slab = [
                        f64::from(frame.slab_rect[2] * frame.area_size[0]),
                        f64::from(frame.slab_rect[3] * frame.area_size[1]),
                    ];
                    let face = ring::face(
                        slab,
                        f64::from(frame.chamfer),
                        <[f32; 4]>::from(corner_radius).map(f64::from),
                        [f64::from(jelly.resize[0]), f64::from(jelly.resize[1])],
                    );
                    let perimeter = ring::beam_perimeter(&face, response.ring_gap);
                    let run_px = ring::run_length(perimeter, response.ring_beam_decay);
                    // The one place the run ends: on the geometry just computed,
                    // once the tail has cleared or the decay has gone dark.
                    if beam.head_px(&self.clock) >= run_px {
                        beam.done.set(true);
                    } else {
                        inputs.beam = ring::beam_frame(
                            beam.elapsed(&self.clock),
                            beam.speed,
                            perimeter,
                            ring::HeadNoise {
                                intensity: response.ring_beam_noise,
                                hz: response.ring_beam_noise_hz,
                                // The pane's own seed keeps two windows
                                // focused together out of step; the run's
                                // start keeps one window's successive runs
                                // from replaying the same wander.
                                seed: material.jelly_seed()[0].to_bits()
                                    ^ beam.started.as_millis() as u32,
                            },
                            response.ring_beam_decay,
                        );
                    }
                }
                let frame = solve(effective, now, material.jelly_seed()[0], inputs);
                let glass_signal = glass_signal_inputs(&frame, glass, &response);
                let uniforms = SignalUniforms::from_frame(&frame, &glass_signal, glass, &response);
                (SignalFingerprint::quantize(&frame), glass_signal, uniforms)
            }
            None => (
                SignalFingerprint::default(),
                GlassSignalInputs::quiet(glass),
                SignalUniforms::quiet(&response),
            ),
        };
        jelly.activity = (jelly.activity + glass_signal.activity_add).min(0.999);
        let time = self.clock.now().as_secs_f64();

        MaterialDynamics {
            jelly_fingerprint: JellyFingerprint::quantize(&jelly, time),
            jelly_uniforms: JellyUniforms {
                move_: jelly.move_,
                resize: jelly.resize,
                activity: jelly.activity,
                time: (time % 3600.) as f32,
            },
            signal_fingerprint,
            signal_uniforms,
            glass_signal_fingerprint: GlassSignalFingerprint::quantize(&glass_signal),
            glass_signal,
            optics,
            // A slab with no extent along the swing has no camera: it draws at rest.
            view: self.view_pose().filter(|pose| frame.carries(pose)),
        }
    }

    pub fn update_window(&mut self) {
        let prev_sizing_mode = self.sizing_mode;
        self.sizing_mode = self.window.sizing_mode();

        if let Some(animate_from) = self.window.take_animation_snapshot() {
            let params = if let Some(resize) = self.resize_animation.take() {
                // Compute like in animated_window_size(), but using the snapshot geometry (since
                // the current one is already overwritten).
                let mut size = animate_from.size;

                let val = resize.anim.value();
                let size_from = resize.size_from;
                let tile_size_from = resize.tile_size_from;

                size.w = size_from.w + (size.w - size_from.w) * val;
                size.h = size_from.h + (size.h - size_from.h) * val;

                let mut tile_size = animate_from.size;
                if prev_sizing_mode.is_fullscreen() {
                    tile_size.w = f64::max(tile_size.w, self.view_size.w);
                    tile_size.h = f64::max(tile_size.h, self.view_size.h);
                } else if prev_sizing_mode.is_normal() && !self.border.is_off() {
                    let width = self.border.width();
                    tile_size.w += width * 2.;
                    tile_size.h += width * 2.;
                }

                tile_size.w = tile_size_from.w + (tile_size.w - tile_size_from.w) * val;
                tile_size.h = tile_size_from.h + (tile_size.h - tile_size_from.h) * val;

                let fullscreen_from = resize
                    .fullscreen_progress
                    .map(|anim| anim.clamped_value().clamp(0., 1.))
                    .unwrap_or(if prev_sizing_mode.is_fullscreen() {
                        1.
                    } else {
                        0.
                    });

                let expanded_from = resize
                    .expanded_progress
                    .map(|anim| anim.clamped_value().clamp(0., 1.))
                    .unwrap_or(if prev_sizing_mode.is_normal() { 0. } else { 1. });

                // Also try to reuse the existing offscreen buffer if we have one.
                (
                    size,
                    tile_size,
                    fullscreen_from,
                    expanded_from,
                    resize.offscreen,
                )
            } else {
                let size = animate_from.size;

                // Compute like in tile_size().
                let mut tile_size = size;
                if prev_sizing_mode.is_fullscreen() {
                    tile_size.w = f64::max(tile_size.w, self.view_size.w);
                    tile_size.h = f64::max(tile_size.h, self.view_size.h);
                } else if prev_sizing_mode.is_normal() && !self.border.is_off() {
                    let width = self.border.width();
                    tile_size.w += width * 2.;
                    tile_size.h += width * 2.;
                }

                let fullscreen_from = if prev_sizing_mode.is_fullscreen() {
                    1.
                } else {
                    0.
                };

                let expanded_from = if prev_sizing_mode.is_normal() { 0. } else { 1. };

                (
                    size,
                    tile_size,
                    fullscreen_from,
                    expanded_from,
                    OffscreenBuffer::default(),
                )
            };
            let (size_from, tile_size_from, fullscreen_from, expanded_from, offscreen) = params;

            let change = self.window.size().to_f64().to_point() - size_from.to_point();
            let change = f64::max(change.x.abs(), change.y.abs());
            let tile_change = self.tile_size().to_f64().to_point() - tile_size_from.to_point();
            let tile_change = f64::max(tile_change.x.abs(), tile_change.y.abs());
            let change = f64::max(change, tile_change);
            if change > RESIZE_ANIMATION_THRESHOLD {
                let anim = Animation::new(
                    self.clock.clone(),
                    0.,
                    1.,
                    0.,
                    self.options.animations.window_resize.anim,
                );

                let fullscreen_to = if self.sizing_mode.is_fullscreen() {
                    1.
                } else {
                    0.
                };
                let expanded_to = if self.sizing_mode.is_normal() { 0. } else { 1. };
                let fullscreen_progress = (fullscreen_from != fullscreen_to)
                    .then(|| anim.restarted(fullscreen_from, fullscreen_to, 0.));
                let expanded_progress = (expanded_from != expanded_to)
                    .then(|| anim.restarted(expanded_from, expanded_to, 0.));

                self.resize_animation = Some(ResizeAnimation {
                    anim,
                    size_from,
                    snapshot: animate_from,
                    offscreen,
                    tile_size_from,
                    fullscreen_progress,
                    expanded_progress,
                });
            } else {
                self.resize_animation = None;
            }
        }

        let round_max1 = |logical| round_logical_in_physical_max1(self.scale, logical);

        let rules = self.window.rules();
        let mut border_config = self.options.layout.border.merged_with(&rules.border);
        border_config.width = round_max1(border_config.width);
        self.border.update_config(border_config.into());

        let mut focus_ring_config = self
            .options
            .layout
            .focus_ring
            .merged_with(&rules.focus_ring);
        focus_ring_config.width = round_max1(focus_ring_config.width);
        self.focus_ring.update_config(focus_ring_config);

        let shadow_config = self.options.layout.shadow.merged_with(&rules.shadow);
        self.shadow.update_config(shadow_config);

        let window_size = self.window_size();
        let radius = self
            .window
            .geometry_corner_radius()
            .fit_to(window_size.w as f32, window_size.h as f32);
        self.rounded_corner_damage.set_corner_radius(radius);

        self.refresh_material();
    }

    pub fn advance_animations(&mut self) {
        if let Some(open) = &mut self.open_animation {
            if open.is_done() {
                self.open_animation = None;
            }
        }

        if let Some(resize) = &mut self.resize_animation {
            if resize.anim.is_done() {
                self.resize_animation = None;
            }
        }

        if let Some(move_) = &mut self.move_x_animation {
            if move_.anim.is_done() {
                self.move_x_animation = None;
            }
        }
        if let Some(move_) = &mut self.move_y_animation {
            if move_.anim.is_done() {
                self.move_y_animation = None;
            }
        }

        if self.drag_follower.as_ref().is_some_and(|f| {
            self.clock.should_complete_instantly() || f.is_settled(self.clock.now())
        }) {
            self.drag_follower = None;
        }

        if let Some(alpha) = &mut self.alpha_animation {
            if !alpha.hold_after_done && alpha.anim.is_done() {
                self.alpha_animation = None;
            }
        }

        if self
            .signal_crossfade
            .as_ref()
            .is_some_and(|crossfade| crossfade.anim.is_done())
        {
            self.signal_crossfade = None;
        }

        if self
            .swing_ease
            .as_ref()
            .is_some_and(|ease| ease.anim.is_done())
        {
            self.swing_ease = None;
        }

        if self
            .focus_crossfade
            .as_ref()
            .is_some_and(|crossfade| crossfade.anim.is_done())
        {
            self.focus_crossfade = None;
        }

        if self
            .focus_beam
            .as_ref()
            .is_some_and(|beam| beam.is_done(&self.clock))
        {
            self.focus_beam = None;
        }

        if self
            .view_swing
            .as_ref()
            .is_some_and(|swing| swing.is_done(&self.clock))
        {
            self.view_swing = None;
        }
    }

    /// Everything that needs another frame. The beam lives here and not in
    /// `are_transitions_ongoing`: it schedules frames on the animation loop
    /// but is not a layout transition, and `are_transitions_ongoing` also
    /// gates the pointer-focus refresh in `Niri::refresh_pointer_contents`,
    /// which a 16–24 s run must not hold up.
    /// The drag follower lives here for the same reason: it is cosmetic and must
    /// not hold up pointer focus after a drop.
    /// The swing lives here for the same reason.
    pub fn are_animations_ongoing(&self) -> bool {
        self.are_transitions_ongoing()
            || self.has_drag_follower()
            || self.window.rules().baba_is_float == Some(true)
            || self.signal_render_visible
                && self
                    .focus_beam
                    .as_ref()
                    .is_some_and(|beam| !beam.is_done(&self.clock))
            || self.view_swing_visible
                && self
                    .view_swing
                    .as_ref()
                    .is_some_and(|swing| !swing.is_done(&self.clock))
    }

    pub fn are_transitions_ongoing(&self) -> bool {
        self.open_animation.is_some()
            || self.resize_animation.is_some()
            || self.move_x_animation.is_some()
            || self.move_y_animation.is_some()
            || self
                .alpha_animation
                .as_ref()
                .is_some_and(|alpha| !alpha.anim.is_done())
            || self.signal_render_visible
                && (self
                    .signal_crossfade
                    .as_ref()
                    .is_some_and(|crossfade| !crossfade.anim.is_done())
                    || self
                        .swing_ease
                        .as_ref()
                        .is_some_and(|ease| !ease.anim.is_done())
                    || self
                        .signal_frame_cache
                        .borrow()
                        .as_ref()
                        .is_some_and(|(eff, _)| eff.has_live_impulses(self.clock.now_unadjusted()))
                    || self
                        .focus_crossfade
                        .as_ref()
                        .is_some_and(|crossfade| !crossfade.anim.is_done()))
    }

    pub fn clear_signal_render_visibility(&mut self) {
        self.signal_render_visible = false;
        self.view_swing_visible = false;
    }

    /// `screen_view` is the output's area in this tile's coordinates, `None`
    /// for a hidden tile; `view_rect` is the workspace view, which gradients
    /// are relative to. They differ in the overview and during a workspace
    /// switch.
    pub fn update_render_elements(
        &mut self,
        is_active: bool,
        input_active: bool,
        screen_view: Option<Rectangle<f64, Logical>>,
        view_rect: Rectangle<f64, Logical>,
    ) {
        self.input_active = input_active;
        let response = self
            .material
            .as_ref()
            .map(|material| material.material().response(None));
        let lights_focus = response
            .as_ref()
            .is_some_and(|response| response.focus == niri_config::FocusResponse::RingLight);
        if self.active != is_active {
            let from = self.focus_value();
            self.active = is_active;
            self.focus_crossfade = lights_focus.then(|| FocusCrossfade {
                anim: Animation::new(
                    self.clock.clone(),
                    0.,
                    1.,
                    0.,
                    self.options.animations.material_signal.0,
                ),
                from,
                to: if is_active { 1. } else { 0. },
            });
            // Start rule (docs/materials/motion.md#focus-activity): every gain starts a beam,
            // replacing a running one; loss ends it.
            if is_active {
                if response.as_ref().is_some_and(|r| self.beam_permitted(r)) {
                    self.focus_beam = Some(FocusBeam {
                        started: self.clock.now_unadjusted(),
                        speed: response.as_ref().unwrap().ring_beam_speed,
                        rendered: Cell::new(false),
                        done: Cell::new(false),
                    });
                }
            } else {
                self.focus_beam = None;
            }
        }
        let seed = self
            .material
            .as_ref()
            .map(|material| material.jelly_seed()[0]);
        let signal = response
            .as_ref()
            .zip(seed)
            .and_then(|(response, seed)| self.signal_for_frame(response, seed));
        *self.signal_frame_cache.get_mut() = signal;
        self.signal_render_visible = screen_view.is_some_and(|screen_view| {
            self.material.as_ref().is_some_and(|material| {
                crate::render_helpers::signal::slab_in_view(
                    Point::default(),
                    self.tile_size(),
                    slab_reach(&material.material().glass, self.scale),
                    screen_view,
                )
            })
        });
        // A swing draws its footprint, which can reach the view while the resting slab does
        // not: the lifted wall of a pane just off the edge. The resting test still covers the
        // swing's first frame, whose pose is rest.
        self.view_swing_visible = self.signal_render_visible
            || screen_view.is_some_and(|view| {
                self.view_pose()
                    .and_then(|pose| self.swing_footprint(Point::default(), pose))
                    .is_some_and(|drawn| drawn.overlaps(view))
            });

        let rules = self.window.rules();
        let animated_tile_size = self.animated_tile_size();
        let expanded_progress = self.expanded_progress();

        let draw_border_with_background = rules
            .draw_border_with_background
            .unwrap_or_else(|| !self.window.has_ssd());
        let border_width = self.visual_border_width().unwrap_or(0.);

        // Do the inverse of tile_size() in order to handle the unfullscreen animation for windows
        // that were smaller than the fullscreen size, and therefore their animated_window_size() is
        // currently much smaller than the tile size.
        let mut border_window_size = animated_tile_size;
        border_window_size.w -= border_width * 2.;
        border_window_size.h -= border_width * 2.;

        // FIXME: this takes into account the animation from normal sizing mode to
        // maximized/fullscreen, but it doesn't take into account the corner radius animation from
        // the window itself.
        //
        // Currently, an easy way to see the problem is to start from a window with a nonzero
        // radius, then go from windowed fullscreen (that forces 0 radius) to regular fullscreen.
        // At the start of the animation, windowed fullscreen becomes false, but the window hasn't
        // animated to the normal fullscreen yet, so the radius here jumps to its nonzero value,
        // even though it should remain zero throughout.
        //
        // Later, when windows get the surface shape protocol with radii, this issue will happen
        // when that changes between animated commits.
        let radius = self
            .window
            .geometry_corner_radius()
            .expanded_by(border_width as f32)
            .scaled_by(1. - expanded_progress as f32);
        self.border.update_render_elements(
            border_window_size,
            is_active,
            !draw_border_with_background,
            self.window.is_urgent(),
            Rectangle::new(
                view_rect.loc - Point::from((border_width, border_width)),
                view_rect.size,
            ),
            radius,
            self.scale,
            1. - expanded_progress as f32,
        );

        let radius = if self.visual_border_width().is_some() {
            radius
        } else {
            self.window
                .geometry_corner_radius()
                .scaled_by(1. - expanded_progress as f32)
        };
        self.shadow.update_render_elements(
            animated_tile_size,
            is_active,
            radius,
            self.scale,
            1. - expanded_progress as f32,
        );

        let draw_focus_ring_with_background = if self.border.is_off() {
            draw_border_with_background
        } else {
            false
        };
        let radius = radius.expanded_by(self.focus_ring.width() as f32);
        self.focus_ring.update_render_elements(
            animated_tile_size,
            is_active,
            !draw_focus_ring_with_background,
            self.window.is_urgent(),
            view_rect,
            radius,
            self.scale,
            1. - expanded_progress as f32,
        );

        self.fullscreen_backdrop.resize(animated_tile_size);
    }

    pub fn scale(&self) -> f64 {
        self.scale
    }

    pub fn render_offset(&self) -> Point<f64, Logical> {
        let mut offset = Point::from((0., 0.));

        if let Some(move_) = &self.move_x_animation {
            offset.x += move_.from * move_.anim.value();
        }
        if let Some(move_) = &self.move_y_animation {
            offset.y += move_.from * move_.anim.value();
        }

        offset += self.interactive_move_offset;

        offset
    }

    /// Decaying move-animation residual: the tile's current render
    /// position minus its target, excluding the non-decaying
    /// interactive-move grab offset.
    pub fn animation_residual(&self) -> Point<f64, Logical> {
        let mut offset = Point::from((0., 0.));
        if let Some(move_) = &self.move_x_animation {
            offset.x += move_.from * move_.anim.value();
        }
        if let Some(move_) = &self.move_y_animation {
            offset.y += move_.from * move_.anim.value();
        }
        offset
    }

    /// The target moved by `delta` (workspace logical units) during an interactive
    /// move; the follower lags behind it.
    pub fn drag_follow(&mut self, delta: Point<f64, Logical>) {
        if self.clock.should_complete_instantly() {
            return;
        }
        let Some(spring) = FollowSpring::from_config(&self.options.animations.window_movement.0)
        else {
            return;
        };
        if spring.stiffness <= 0. {
            return;
        }
        let now = self.clock.now();
        self.drag_follower
            .get_or_insert_with(|| DragFollower::new(spring, now))
            .shift(now, delta);
    }

    pub fn drag_lag(&self) -> Point<f64, Logical> {
        match &self.drag_follower {
            Some(f) if !self.clock.should_complete_instantly() => f.lag(self.clock.now()),
            _ => Point::from((0., 0.)),
        }
    }

    /// The jelly's motion stimulus: move animations plus the drag follow-lag.
    pub fn motion_residual(&self) -> Point<f64, Logical> {
        self.animation_residual() + self.drag_lag()
    }

    pub(super) fn has_drag_follower(&self) -> bool {
        self.drag_follower.is_some()
    }

    #[cfg(test)]
    pub(super) fn clear_drag_follower(&mut self) {
        self.drag_follower = None;
    }

    pub fn start_open_animation(&mut self) {
        self.open_animation = Some(OpenAnimation::new(Animation::new(
            self.clock.clone(),
            0.,
            1.,
            0.,
            self.options.animations.window_open.anim,
        )));
    }

    pub fn resize_animation(&self) -> Option<&Animation> {
        self.resize_animation.as_ref().map(|resize| &resize.anim)
    }

    pub fn animate_move_from(&mut self, from: Point<f64, Logical>) {
        self.animate_move_x_from(from.x);
        self.animate_move_y_from(from.y);
    }

    pub fn animate_move_x_from(&mut self, from: f64) {
        self.animate_move_x_from_with_config(from, self.options.animations.window_movement.0);
    }

    pub fn animate_move_x_from_with_config(&mut self, from: f64, config: niri_config::Animation) {
        let current_offset = self.render_offset().x;

        // Preserve the previous config if ongoing.
        let anim = self.move_x_animation.take().map(|move_| move_.anim);
        let anim = anim
            .map(|anim| anim.restarted(1., 0., 0.))
            .unwrap_or_else(|| Animation::new(self.clock.clone(), 1., 0., 0., config));

        self.move_x_animation = Some(MoveAnimation {
            anim,
            from: from + current_offset,
        });
    }

    pub fn animate_move_y_from(&mut self, from: f64) {
        self.animate_move_y_from_with_config(from, self.options.animations.window_movement.0);
    }

    pub fn animate_move_y_from_with_config(&mut self, from: f64, config: niri_config::Animation) {
        let current_offset = self.render_offset().y;

        // Preserve the previous config if ongoing.
        let anim = self.move_y_animation.take().map(|move_| move_.anim);
        let anim = anim
            .map(|anim| anim.restarted(1., 0., 0.))
            .unwrap_or_else(|| Animation::new(self.clock.clone(), 1., 0., 0., config));

        self.move_y_animation = Some(MoveAnimation {
            anim,
            from: from + current_offset,
        });
    }

    pub fn offset_move_y_anim_current(&mut self, offset: f64) {
        if let Some(move_) = self.move_y_animation.as_mut() {
            // If the anim is almost done, there's little point trying to offset it; we can let
            // things jump. If it turns out like a bad idea, we could restart the anim instead.
            let value = move_.anim.value();
            if value > 0.001 {
                move_.from += offset / value;
            }
        }
    }

    pub fn stop_move_animations(&mut self) {
        self.move_x_animation = None;
        self.move_y_animation = None;
    }

    pub fn animate_alpha(&mut self, from: f64, to: f64, config: niri_config::Animation) {
        let from = from.clamp(0., 1.);
        let to = to.clamp(0., 1.);

        let (current, offscreen) = if let Some(alpha) = self.alpha_animation.take() {
            (alpha.anim.clamped_value(), alpha.offscreen)
        } else {
            (from, OffscreenBuffer::default())
        };

        self.alpha_animation = Some(AlphaAnimation {
            anim: Animation::new(self.clock.clone(), current, to, 0., config),
            hold_after_done: false,
            offscreen,
        });
    }

    pub fn ensure_alpha_animates_to_1(&mut self) {
        if let Some(alpha) = &self.alpha_animation {
            if alpha.anim.to() != 1. {
                // Cancel animation instead of starting a new one because the user likely wants to
                // see the tile right away.
                self.alpha_animation = None;
            }
        }
    }

    pub fn hold_alpha_animation_after_done(&mut self) {
        if let Some(alpha) = &mut self.alpha_animation {
            alpha.hold_after_done = true;
        }
    }

    pub fn window(&self) -> &W {
        &self.window
    }

    pub fn window_mut(&mut self) -> &mut W {
        &mut self.window
    }

    pub fn sizing_mode(&self) -> SizingMode {
        self.sizing_mode
    }

    fn fullscreen_progress(&self) -> f64 {
        if let Some(resize) = &self.resize_animation {
            if let Some(anim) = &resize.fullscreen_progress {
                return anim.clamped_value().clamp(0., 1.);
            }
        }

        if self.sizing_mode.is_fullscreen() {
            1.
        } else {
            0.
        }
    }

    fn expanded_progress(&self) -> f64 {
        if let Some(resize) = &self.resize_animation {
            if let Some(anim) = &resize.expanded_progress {
                return anim.clamped_value().clamp(0., 1.);
            }
        }

        if self.sizing_mode.is_normal() {
            0.
        } else {
            1.
        }
    }

    /// Returns `None` if the border is hidden and `Some(width)` if it should be shown.
    pub fn effective_border_width(&self) -> Option<f64> {
        if !self.sizing_mode.is_normal() {
            return None;
        }

        if self.border.is_off() {
            return None;
        }

        Some(self.border.width())
    }

    fn visual_border_width(&self) -> Option<f64> {
        if self.border.is_off() {
            return None;
        }

        let expanded_progress = self.expanded_progress();

        // Only hide the border when fully expanded to avoid jarring border appearance.
        if expanded_progress == 1. {
            return None;
        }

        // FIXME: would be cool to, like, gradually resize the border from full width to 0 during
        // fullscreening, but the rest of the code isn't quite ready for that yet. It needs to
        // handle things like computing intermediate tile size when an animated resize starts during
        // an animated unfullscreen resize.
        Some(self.border.width())
    }

    /// Returns the location of the window's visual geometry within this Tile.
    pub fn window_loc(&self) -> Point<f64, Logical> {
        let mut loc = Point::from((0., 0.));

        let window_size = self.animated_window_size();
        let target_size = self.animated_tile_size();

        // Center the window within its tile.
        //
        // - Without borders, the sizes match, so this difference is zero.
        // - Borders always match from all sides, so this difference is pre-rounded to physical.
        // - In fullscreen, if the window is smaller than the tile, then it gets centered, otherwise
        //   the tile size matches the window.
        // - During animations, the window remains centered within the tile; this is important for
        //   the to/from fullscreen animation.
        loc.x += (target_size.w - window_size.w) / 2.;
        loc.y += (target_size.h - window_size.h) / 2.;

        // Round to physical pixels.
        loc = loc
            .to_physical_precise_round(self.scale)
            .to_logical(self.scale);

        loc
    }

    pub fn tile_size(&self) -> Size<f64, Logical> {
        let mut size = self.window_size();

        if self.sizing_mode.is_fullscreen() {
            // Normally we'd just return the fullscreen size here, but this makes things a bit
            // nicer if a fullscreen window is bigger than the fullscreen size for some reason.
            size.w = f64::max(size.w, self.view_size.w);
            size.h = f64::max(size.h, self.view_size.h);
            return size;
        }

        if let Some(width) = self.effective_border_width() {
            size.w += width * 2.;
            size.h += width * 2.;
        }

        size
    }

    pub fn tile_expected_or_current_size(&self) -> Size<f64, Logical> {
        let mut size = self.window_expected_or_current_size();

        if self.sizing_mode.is_fullscreen() {
            // Normally we'd just return the fullscreen size here, but this makes things a bit
            // nicer if a fullscreen window is bigger than the fullscreen size for some reason.
            size.w = f64::max(size.w, self.view_size.w);
            size.h = f64::max(size.h, self.view_size.h);
            return size;
        }

        if let Some(width) = self.effective_border_width() {
            size.w += width * 2.;
            size.h += width * 2.;
        }

        size
    }

    pub fn window_size(&self) -> Size<f64, Logical> {
        let mut size = self.window.size().to_f64();
        size = size
            .to_physical_precise_round(self.scale)
            .to_logical(self.scale);
        size
    }

    pub fn window_expected_or_current_size(&self) -> Size<f64, Logical> {
        let size = self.window.expected_size();
        let mut size = size.unwrap_or_else(|| self.window.size()).to_f64();
        size = size
            .to_physical_precise_round(self.scale)
            .to_logical(self.scale);
        size
    }

    pub fn animated_window_size(&self) -> Size<f64, Logical> {
        let mut size = self.window_size();

        if let Some(resize) = &self.resize_animation {
            let val = resize.anim.value();
            let size_from = resize.size_from.to_f64();

            size.w = f64::max(1., size_from.w + (size.w - size_from.w) * val);
            size.h = f64::max(1., size_from.h + (size.h - size_from.h) * val);
            size = size
                .to_physical_precise_round(self.scale)
                .to_logical(self.scale);
        }

        size
    }

    pub fn animated_tile_size(&self) -> Size<f64, Logical> {
        let mut size = self.tile_size();

        if let Some(resize) = &self.resize_animation {
            let val = resize.anim.value();
            let size_from = resize.tile_size_from.to_f64();

            size.w = f64::max(1., size_from.w + (size.w - size_from.w) * val);
            size.h = f64::max(1., size_from.h + (size.h - size_from.h) * val);
            size = size
                .to_physical_precise_round(self.scale)
                .to_logical(self.scale);
        }

        size
    }

    pub fn buf_loc(&self) -> Point<f64, Logical> {
        let mut loc = Point::from((0., 0.));
        loc += self.window_loc();
        loc += self.window.buf_loc().to_f64();
        loc
    }

    /// Returns a partially-filled [`WindowLayout`].
    ///
    /// Only the sizing properties that a [`Tile`] can fill are filled.
    pub fn ipc_layout_template(&self) -> WindowLayout {
        WindowLayout {
            pos_in_scrolling_layout: None,
            tile_size: self.tile_size().into(),
            window_size: self.window().size().into(),
            tile_pos_in_workspace_view: None,
            window_offset_in_tile: self.window_loc().into(),
        }
    }

    fn is_in_input_region(&self, mut point: Point<f64, Logical>) -> bool {
        point -= self.window_loc().to_f64();
        self.window.is_in_input_region(point)
    }

    fn is_in_activation_region(&self, point: Point<f64, Logical>) -> bool {
        let activation_region = Rectangle::from_size(self.tile_size());
        activation_region.contains(point)
    }

    pub fn hit(&self, point: Point<f64, Logical>) -> Option<HitType> {
        let offset = self.bob_offset();
        let point = point - offset;

        if self.is_in_input_region(point) {
            let win_pos = self.buf_loc() + offset;
            Some(HitType::Input { win_pos })
        } else if self.is_in_activation_region(point) {
            Some(HitType::Activate {
                is_tab_indicator: false,
            })
        } else {
            None
        }
    }

    pub fn request_tile_size(
        &mut self,
        mut size: Size<f64, Logical>,
        animate: bool,
        transaction: Option<Transaction>,
    ) {
        // Can't go through effective_border_width() because we might be fullscreen.
        if !self.border.is_off() {
            let width = self.border.width();
            size.w = f64::max(1., size.w - width * 2.);
            size.h = f64::max(1., size.h - width * 2.);
        }

        // The size request has to be i32 unfortunately, due to Wayland. We floor here instead of
        // round to avoid situations where proportionally-sized columns don't fit on the screen
        // exactly.
        self.window.request_size(
            size.to_i32_floor(),
            SizingMode::Normal,
            animate,
            transaction,
        );
    }

    pub fn tile_width_for_window_width(&self, size: f64) -> f64 {
        if self.border.is_off() {
            size
        } else {
            size + self.border.width() * 2.
        }
    }

    pub fn tile_height_for_window_height(&self, size: f64) -> f64 {
        if self.border.is_off() {
            size
        } else {
            size + self.border.width() * 2.
        }
    }

    pub fn window_width_for_tile_width(&self, size: f64) -> f64 {
        if self.border.is_off() {
            size
        } else {
            size - self.border.width() * 2.
        }
    }

    pub fn window_height_for_tile_height(&self, size: f64) -> f64 {
        if self.border.is_off() {
            size
        } else {
            size - self.border.width() * 2.
        }
    }

    pub fn request_maximized(
        &mut self,
        size: Size<f64, Logical>,
        animate: bool,
        transaction: Option<Transaction>,
    ) {
        self.window.request_size(
            size.to_i32_round(),
            SizingMode::Maximized,
            animate,
            transaction,
        );
    }

    pub fn request_fullscreen(&mut self, animate: bool, transaction: Option<Transaction>) {
        self.window.request_size(
            self.view_size.to_i32_round(),
            SizingMode::Fullscreen,
            animate,
            transaction,
        );
    }

    pub fn min_size_nonfullscreen(&self) -> Size<f64, Logical> {
        let mut size = self.window.min_size().to_f64();

        // Can't go through effective_border_width() because we might be fullscreen.
        if !self.border.is_off() {
            let width = self.border.width();

            size.w = f64::max(1., size.w);
            size.h = f64::max(1., size.h);

            size.w += width * 2.;
            size.h += width * 2.;
        }

        size
    }

    pub fn max_size_nonfullscreen(&self) -> Size<f64, Logical> {
        let mut size = self.window.max_size().to_f64();

        // Can't go through effective_border_width() because we might be fullscreen.
        if !self.border.is_off() {
            let width = self.border.width();

            if size.w > 0. {
                size.w += width * 2.;
            }
            if size.h > 0. {
                size.h += width * 2.;
            }
        }

        size
    }

    pub fn bob_offset(&self) -> Point<f64, Logical> {
        if self.window.rules().baba_is_float != Some(true) {
            return Point::from((0., 0.));
        }

        let y = baba_is_float_offset(self.clock.now(), self.view_size.h);
        let y = round_logical_in_physical(self.scale, y);
        Point::from((0., y))
    }

    #[allow(clippy::too_many_arguments)]
    fn build_material_element(
        &self,
        material: &MaterialState,
        offscreen_elem: &OffscreenRenderElement,
        tex_geo: Rectangle<f64, Logical>,
        corner_radius: CornerRadius,
        window_render_loc: Point<f64, Logical>,
        animated_window_size: Size<f64, Logical>,
        motion_residual: Point<f64, Logical>,
        size_residual: (f64, f64),
        window_size: Size<f64, Logical>,
        win_alpha: f32,
        xray: &Xray,
        xray_pos: XrayPos,
        bg: Rc<RefCell<EffectBuffer>>,
        backdrop: Rc<RefCell<EffectBuffer>>,
        programs: &ProgramPair,
        ctx: &RenderCtx<'_, GlesRenderer>,
    ) -> MaterialRenderElement {
        let win_geo = Rectangle::new(window_render_loc, animated_window_size);
        let frame = material_frame(win_geo, tex_geo, &material.material().glass, self.scale);
        let dynamics = self.material_dynamics(
            material,
            &frame,
            corner_radius,
            motion_residual,
            size_residual,
            window_size,
        );

        let win_texture = offscreen_elem.texture().clone();
        let win_src = offscreen_elem.src();
        let tex_size = win_texture.size().to_f64();
        let win_rect = [
            (win_src.loc.x / tex_size.w) as f32,
            (win_src.loc.y / tex_size.h) as f32,
            (win_src.size.w / tex_size.w) as f32,
            (win_src.size.h / tex_size.h) as f32,
        ];

        let rel = frame.area.loc - window_render_loc;
        let geo_in_backdrop = Rectangle::new(
            (xray_pos.pos_in_backdrop + rel).upscale(xray_pos.zoom),
            frame.area.size.upscale(xray_pos.zoom),
        );
        let backdrop_size = backdrop.borrow().logical_size();
        let mapping = background_mapping(geo_in_backdrop, &xray.workspaces, backdrop_size);
        let backdrop_color = xray.backdrop_color.components();
        let (background_id, background) = {
            let bg = bg.borrow();
            (bg.id().clone(), bg.commit())
        };
        let (backdrop_id, backdrop_commit) = {
            let backdrop = backdrop.borrow();
            (backdrop.id().clone(), backdrop.commit())
        };
        // A pose draws with the view variant, which every shape has where a material of the
        // configuration can swing. A swing that outlives a reload to a configuration in
        // which none can ends at rest.
        let view_program = dynamics.view.and(programs.view.as_ref());
        let program = view_program.unwrap_or(&programs.rest).clone();
        let view = dynamics.view.filter(|_| view_program.is_some());
        let view = view.map(|pose| ElementView {
            pose,
            crop: ctx.signal_ticks.as_ref().map(|sink| sink.view),
            wall_spill: view::wall_spill(),
            grow: view::quad_grow(),
        });
        let inputs = InputFingerprint {
            window: offscreen_elem.current_commit(),
            background_id,
            background,
            backdrop_id,
            backdrop: backdrop_commit,
            mapping: mapping.clone(),
            backdrop_color,
            corner_radius,
            jelly: dynamics.jelly_fingerprint,
            signal: dynamics.signal_fingerprint,
            glass_signal: dynamics.glass_signal_fingerprint,
            optics: dynamics.optics.clone(),
            view,
        };

        material.element(
            frame,
            mapping,
            dynamics.jelly_uniforms,
            dynamics.signal_uniforms,
            dynamics.glass_signal,
            dynamics.optics,
            view,
            program,
            self.scale,
            win_alpha,
            ctx.target,
            inputs,
            win_rect,
            win_src,
            win_texture,
            bg,
            backdrop,
            backdrop_color,
        )
    }

    fn render_inner<R: NiriRenderer>(
        &self,
        mut ctx: RenderCtx<R>,
        location: Point<f64, Logical>,
        mut xray_pos: XrayPos,
        focus_ring: bool,
        motion_residual: Point<f64, Logical>,
        cull_body: bool,
        push: &mut dyn FnMut(TileRenderElement<R>),
    ) {
        let _span = tracy_client::span!("Tile::render_inner");

        let scale = Scale::from(self.scale);
        let fullscreen_progress = self.fullscreen_progress();
        let expanded_progress = self.expanded_progress();
        let material_ready = self.material.is_some() && ctx.xray.is_some();
        let win_alpha = if self.window.is_ignoring_opacity_window_rule() {
            1.
        } else {
            let alpha = self.window.rules().opacity.unwrap_or(1.).clamp(0., 1.);

            // Interpolate towards alpha = 1. at fullscreen.
            let p = fullscreen_progress as f32;
            alpha * (1. - p) + 1. * p
        };

        // This is here rather than in render_offset() because render_offset() is currently assumed
        // by the code to be temporary. So, for example, interactive move will try to "grab" the
        // tile at its current render offset and reset the render offset to zero by cancelling the
        // tile move animations. On the other hand, bob_offset() is not resettable, so adding it in
        // render_offset() would cause obvious animation glitches.
        //
        // This isn't to say that adding it here is perfect; indeed, it kind of breaks view_rect
        // passed to update_render_elements(). But, it works well enough for what it is.
        let bob_offset = self.bob_offset();
        let location = location + bob_offset;
        xray_pos = xray_pos.offset(bob_offset);

        let window_loc = self.window_loc();
        let window_size = self.window_size();
        let animated_window_size = self.animated_window_size();
        let size_residual = (
            animated_window_size.w - window_size.w,
            animated_window_size.h - window_size.h,
        );
        let window_render_loc = location + window_loc;
        let area = Rectangle::new(window_render_loc, animated_window_size);
        xray_pos = xray_pos.offset(window_loc);

        let rules = self.window.rules();

        // Clip to geometry including during the fullscreen animation to help with buggy clients
        // that submit a full-sized buffer before acking the fullscreen state (Firefox).
        let clip_to_geometry = fullscreen_progress < 1. && rules.clip_to_geometry == Some(true);
        let radius = self
            .window
            .geometry_corner_radius()
            .scaled_by(1. - expanded_progress as f32);

        // Popups go on top, whether it's resize or not.
        self.window.render_popups(
            ctx.r(),
            window_render_loc,
            scale,
            win_alpha,
            xray_pos,
            &mut |elem| push(elem.into()),
        );

        // If we're resizing, try to render a shader, or a fallback.
        let mut pushed_resize = false;
        if let Some(resize) = &self.resize_animation {
            if ResizeRenderElement::has_shader(ctx.renderer) {
                let mut ctx = ctx.as_gles();

                if let Some(texture_from) = resize.snapshot.texture(ctx.r(), scale) {
                    let mut window_elements = Vec::new();
                    self.window.render_normal(
                        ctx.r(),
                        Point::from((0., 0.)),
                        scale,
                        1.,
                        &mut |elem| window_elements.push(elem),
                    );

                    let current = resize
                        .offscreen
                        .render(ctx.renderer, scale, &window_elements)
                        .map_err(|err| warn!("error rendering window to texture: {err:?}"))
                        .ok();

                    // Clip blocked-out resizes unconditionally because they use solid color render
                    // elements.
                    let clip_to_geometry =
                        if ctx.target.should_block_out(resize.snapshot.block_out_from)
                            && ctx.target.should_block_out(rules.block_out_from)
                        {
                            true
                        } else {
                            clip_to_geometry
                        };

                    if let Some((elem_current, _sync_point, data)) = current {
                        let texture_current = elem_current.texture().clone();
                        // The offset and size are computed in physical pixels and converted to
                        // logical with the same `scale`, so converting them back with rounding
                        // inside the geometry() call gives us the same physical result back.
                        let texture_current_geo = elem_current.geometry(scale);

                        let elem = ResizeRenderElement::new(
                            area,
                            scale,
                            texture_from.clone(),
                            resize.snapshot.size,
                            (texture_current, texture_current_geo),
                            window_size,
                            resize.anim.value() as f32,
                            resize.anim.clamped_value().clamp(0., 1.) as f32,
                            radius,
                            clip_to_geometry,
                            win_alpha,
                        );

                        let mut data = Some(data);
                        let mut done = false;
                        if material_ready {
                            let material = self.material.as_ref().unwrap();
                            let xray = ctx.xray.unwrap();
                            let bg = xray.background[ctx.target as usize].clone();
                            let backdrop = xray.backdrop[ctx.target as usize].clone();

                            let backdrop_blur = material.material().glass.backdrop_blur;
                            let programs = MaterialState::programs(ctx.renderer, material.shape());
                            if let Some(programs) = programs.filter(|_| {
                                bg.borrow_mut().prepare(ctx.renderer, backdrop_blur)
                                    && backdrop.borrow_mut().prepare(ctx.renderer, backdrop_blur)
                            }) {
                                let material_elem = elem.clone().with_alpha(1.);
                                match material.offscreen.render(
                                    ctx.renderer,
                                    scale,
                                    std::slice::from_ref(&material_elem),
                                ) {
                                    Ok((offscreen_elem, _sync, mat_data)) => {
                                        let offscreen_geo = offscreen_elem
                                            .geometry(scale)
                                            .to_f64()
                                            .to_logical(scale);
                                        let tex_geo =
                                            Rectangle::new(offscreen_geo.loc, offscreen_geo.size);
                                        let corner_radius =
                                            radius.fit_to(area.size.w as f32, area.size.h as f32);
                                        let mat_elem = self.build_material_element(
                                            material,
                                            &offscreen_elem,
                                            tex_geo,
                                            corner_radius,
                                            window_render_loc,
                                            animated_window_size,
                                            motion_residual,
                                            size_residual,
                                            window_size,
                                            win_alpha,
                                            xray,
                                            xray_pos,
                                            bg,
                                            backdrop,
                                            &programs,
                                            &ctx,
                                        );

                                        let render_data = data.as_mut().unwrap();
                                        render_data.id = mat_elem.id().clone();
                                        render_data.states.states.extend(mat_data.states.states);
                                        self.window.set_offscreen_data(data.take());
                                        push(mat_elem.into());
                                        pushed_resize = true;
                                        done = true;
                                    }
                                    Err(err) => {
                                        warn!("material: error rendering resize element to offscreen: {err:?}");
                                    }
                                }
                            }
                        }

                        if !done {
                            let mut data = data.unwrap();
                            // We're drawing the resize shader, not the offscreen directly.
                            data.id = elem.id().clone();

                            // This is not a problem for split popups as the code will look for them
                            // by original id when it doesn't find them
                            // on the offscreen.
                            self.window.set_offscreen_data(Some(data));
                            push(elem.into());
                            pushed_resize = true;
                        }
                    }
                }
            }

            if !pushed_resize {
                let fallback_buffer = SolidColorBuffer::new(area.size, [1., 0., 0., 1.]);
                let elem = SolidColorRenderElement::from_buffer(
                    &fallback_buffer,
                    area.loc,
                    win_alpha,
                    Kind::Unspecified,
                );
                push(elem.into());
                pushed_resize = true;
            }
        }

        // If we're not resizing, render the window itself, unless it is culled.
        let has_border_shader = BorderRenderElement::has_shader(ctx.renderer);
        if !pushed_resize && !cull_body {
            let mut pushed_material = false;
            if material_ready {
                let material = self.material.as_ref().unwrap();
                let mut ctx = ctx.as_gles();

                if let Some(programs) = MaterialState::programs(ctx.renderer, material.shape()) {
                    let clip_shader = ClippedSurfaceRenderElement::shader(ctx.renderer).cloned();
                    let clip_geo = Rectangle::from_size(window_size);
                    let clip_radius = radius.fit_to(window_size.w as f32, window_size.h as f32);
                    let mut window_elements: Vec<TileRenderElement<GlesRenderer>> = Vec::new();
                    self.window.render_normal(
                        ctx.r(),
                        Point::from((0., 0.)),
                        scale,
                        1.,
                        &mut |elem| {
                            window_elements.push(clip_window_element(
                                elem,
                                scale,
                                clip_geo,
                                clip_radius,
                                clip_to_geometry,
                                clip_shader.as_ref(),
                                has_border_shader,
                            ))
                        },
                    );
                    if clip_to_geometry && clip_shader.is_some() {
                        window_elements.push(self.rounded_corner_damage.render(clip_geo).into());
                    }

                    let xray = ctx.xray.unwrap();
                    let bg = xray.background[ctx.target as usize].clone();
                    let backdrop = xray.backdrop[ctx.target as usize].clone();
                    let backdrop_blur = material.material().glass.backdrop_blur;
                    if bg.borrow_mut().prepare(ctx.renderer, backdrop_blur)
                        && backdrop.borrow_mut().prepare(ctx.renderer, backdrop_blur)
                    {
                        match material
                            .offscreen
                            .render(ctx.renderer, scale, &window_elements)
                        {
                            Ok((offscreen_elem, _sync, mut data)) => {
                                let offscreen_geo =
                                    offscreen_elem.geometry(scale).to_f64().to_logical(scale);
                                let tex_geo = Rectangle::new(
                                    window_render_loc + offscreen_geo.loc,
                                    offscreen_geo.size,
                                );
                                let elem = self.build_material_element(
                                    material,
                                    &offscreen_elem,
                                    tex_geo,
                                    clip_radius,
                                    window_render_loc,
                                    animated_window_size,
                                    motion_residual,
                                    size_residual,
                                    window_size,
                                    win_alpha,
                                    xray,
                                    xray_pos,
                                    bg,
                                    backdrop,
                                    &programs,
                                    &ctx,
                                );

                                data.id = elem.id().clone();
                                self.window.set_offscreen_data(Some(data));
                                push(elem.into());
                                pushed_material = true;
                            }
                            Err(err) => {
                                warn!("material: error rendering window to offscreen: {err:?}");
                            }
                        }
                    }
                }
            }

            if !pushed_material {
                let geo = Rectangle::new(window_render_loc, window_size);
                let radius = radius.fit_to(window_size.w as f32, window_size.h as f32);

                let clip_shader = ClippedSurfaceRenderElement::shader(ctx.renderer).cloned();

                if clip_to_geometry && clip_shader.is_some() {
                    let damage = self.rounded_corner_damage.render(geo);
                    push(damage.into());
                }

                self.window.render_normal(
                    ctx.r(),
                    window_render_loc,
                    scale,
                    win_alpha,
                    &mut |elem| {
                        push(clip_window_element(
                            elem,
                            scale,
                            geo,
                            radius,
                            clip_to_geometry,
                            clip_shader.as_ref(),
                            has_border_shader,
                        ))
                    },
                );
            }
        }

        if fullscreen_progress > 0. {
            let alpha = fullscreen_progress as f32;

            // During the un/fullscreen animation, render a border element in order to use the
            // animated corner radius.
            if fullscreen_progress < 1. && has_border_shader {
                let border_width = self.visual_border_width().unwrap_or(0.);
                let radius = self
                    .window
                    .geometry_corner_radius()
                    .expanded_by(border_width as f32)
                    .scaled_by(1. - expanded_progress as f32);

                let size = self.fullscreen_backdrop.size();
                let color = self.fullscreen_backdrop.color();
                let elem = BorderRenderElement::new(
                    size,
                    Rectangle::from_size(size),
                    GradientInterpolation::default(),
                    Color::from_color32f(color),
                    Color::from_color32f(color),
                    0.,
                    Rectangle::from_size(size),
                    0.,
                    radius,
                    scale.x as f32,
                    alpha,
                )
                .with_location(location);
                push(elem.into());
            } else {
                let elem = SolidColorRenderElement::from_buffer(
                    &self.fullscreen_backdrop,
                    location,
                    alpha,
                    Kind::Unspecified,
                );
                push(elem.into());
            }
        }

        if let Some(width) = self.visual_border_width() {
            self.border.render(
                ctx.renderer,
                location + Point::from((width, width)),
                &mut |elem| push(elem.into()),
            );
        }

        // Hide the focus ring when maximized/fullscreened. It's not normally visible anyway due to
        // being outside the monitor or obscured by a solid colored bar, but it is visible under
        // semitransparent bars in maximized state (which is a bit weird) and in the overview (also
        // a bit weird).
        if focus_ring && expanded_progress < 1. {
            self.focus_ring
                .render(ctx.renderer, location, &mut |elem| push(elem.into()));
        }

        if expanded_progress < 1. {
            self.shadow
                .render(ctx.renderer, location, &mut |elem| push(elem.into()));
        }

        let surface_anim_scale = animated_window_size / window_size;
        self.window.render_background_effect(
            ctx.as_gles(),
            area,
            self.scale,
            clip_to_geometry,
            surface_anim_scale,
            radius,
            xray_pos,
            &mut |elem| push(elem.into()),
        );
    }

    pub fn render<R: NiriRenderer>(
        &self,
        mut ctx: RenderCtx<R>,
        location: Point<f64, Logical>,
        xray_pos: XrayPos,
        focus_ring: bool,
        motion_residual: Point<f64, Logical>,
        push: &mut dyn FnMut(TileRenderElement<R>),
    ) {
        let _span = tracy_client::span!("Tile::render");

        if let Some(sink) = &ctx.signal_ticks {
            if let Some(deadline) =
                self.tick_deadline(location, sink.view, self.clock.now_unadjusted())
            {
                sink.ticks.report(deadline);
            }
        }

        let scale = Scale::from(self.scale);

        let tile_alpha = self
            .alpha_animation
            .as_ref()
            .map_or(1., |alpha| alpha.anim.clamped_value()) as f32;

        // A material tile whose whole body is outside the output skips its window body: the
        // effect-buffer prepare, the offscreen pass, the dynamics and the element. Only for the
        // output, and never inside the open or alpha animation's offscreen or during a resize,
        // whose areas the extent does not bound. The cleared
        // offscreen data reads as not presented, as for a hidden tab.
        let cull_body = self.open_animation.is_none()
            && self.alpha_animation.is_none()
            && self.resize_animation.is_none()
            && ctx
                .signal_ticks
                .as_ref()
                .is_some_and(|sink| self.material_out_of_view(location, sink.view));

        let mut pushed = false;
        self.window().set_offscreen_data(None);

        if let Some(open) = &self.open_animation {
            let mut ctx = ctx.as_gles();
            // The offscreen draws the tile at (0, 0): move the view the crop takes with it.
            if let Some(sink) = &mut ctx.signal_ticks {
                sink.view.loc -= location;
            }
            let mut elements = Vec::new();
            self.render_inner(
                ctx.r(),
                Point::new(0., 0.),
                xray_pos,
                focus_ring,
                motion_residual,
                false,
                &mut |elem| elements.push(elem),
            );
            match open.render(
                ctx.renderer,
                &elements,
                self.animated_tile_size(),
                location,
                scale,
                tile_alpha,
            ) {
                Ok((elem, data)) => {
                    self.window().set_offscreen_data(Some(data));
                    push(elem.into());
                    pushed = true;
                }
                Err(err) => {
                    warn!("error rendering window opening animation: {err:?}");
                }
            }
        } else if let Some(alpha) = &self.alpha_animation {
            let mut ctx = ctx.as_gles();
            // The offscreen draws the tile at (0, 0): move the view the crop takes with it.
            if let Some(sink) = &mut ctx.signal_ticks {
                sink.view.loc -= location;
            }
            let mut elements = Vec::new();
            self.render_inner(
                ctx.r(),
                Point::new(0., 0.),
                xray_pos,
                focus_ring,
                motion_residual,
                false,
                &mut |elem| elements.push(elem),
            );
            match alpha.offscreen.render(ctx.renderer, scale, &elements) {
                Ok((elem, _sync, data)) => {
                    let offset = elem.offset();
                    let elem = elem.with_alpha(tile_alpha).with_offset(location + offset);

                    self.window().set_offscreen_data(Some(data));
                    push(elem.into());
                    pushed = true;
                }
                Err(err) => {
                    warn!("error rendering tile to offscreen for alpha animation: {err:?}");
                }
            }
        }

        if !pushed {
            self.render_inner(
                ctx,
                location,
                xray_pos,
                focus_ring,
                motion_residual,
                cull_body,
                &mut |elem| push(elem),
            );
        }
    }

    /// Whether the input-activity gate changes what this tile renders: its
    /// window's signal has sustained motion while input is active. The gate
    /// touches nothing else, so a tile without such a
    /// signal needs no redraw when the gate flips.
    pub fn attention_gated(&self) -> bool {
        use crate::render_helpers::signal::effective;

        let Some(material) = &self.material else {
            return false;
        };
        let response = material.material().response(None);
        self.window
            .signal(self.clock.now_unadjusted())
            .is_some_and(|folded| {
                effective(&folded, self.options.signal.motion, &response, true).is_sustained()
            })
    }

    pub fn activity_gated(&self) -> bool {
        if self.attention_gated() {
            return true;
        }
        let Some(material) = &self.material else {
            return false;
        };
        let now = self.clock.now_unadjusted();
        let time = self.clock.optic_time(now);
        let glass = &material.material().glass;
        optics::next_logical_change(glass, &self.optic_frame(material, time.logical_now)).is_some()
    }

    /// Next instant this tile needs a redraw for its material: the earliest
    /// of any optic's own change and the sustained-signal bucket boundary,
    /// while the slab band is in view. The focus beam runs on the animation
    /// loop and has no arm here.
    ///
    /// The optic deadline does not sit behind the signal frame cache: an
    /// unfocused, signal-free window has no cache, and an animated optic
    /// must keep it redrawing all the same.
    pub fn tick_deadline(
        &self,
        location: Point<f64, Logical>,
        view: Rectangle<f64, Logical>,
        now: Duration,
    ) -> Option<Duration> {
        use crate::render_helpers::signal::{slab_in_view, tick_deadline};

        let material = self.material.as_ref()?;
        let glass = &material.material().glass;
        if !slab_in_view(
            location,
            self.tile_size(),
            slab_reach(glass, self.scale),
            view,
        ) {
            return None;
        }
        let time = self.clock.optic_time(now);
        let optic =
            optics::next_change(glass, &self.optic_frame(material, time.logical_now), &time);
        let signal = self
            .signal_frame_cache
            .borrow()
            .as_ref()
            .and_then(|(eff, _)| tick_deadline(eff, true, now));
        match (optic, signal) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// Whether the material body at `location` lies wholly outside `view`. The extent is the
    /// slab band that `tick_deadline` and `signal_render_visible` test, also at the bob offset,
    /// and the window's buffers (CSD shadows, subsurfaces), which the material footprint
    /// covers. The view is grown by two physical pixels: the drawn slab rounds its inset and
    /// offset to physical pixels (up to about one past the band), and `signal_render_visible`
    /// tests an unrounded position (up to half a pixel from `location`). A body out of view
    /// therefore never has its band in view, so a focus beam on it cannot hold the animation
    /// loop while it goes undrawn. A tile without a material is never out of view here.
    fn material_out_of_view(
        &self,
        location: Point<f64, Logical>,
        view: Rectangle<f64, Logical>,
    ) -> bool {
        use crate::render_helpers::signal::slab_in_view;

        let Some(material) = &self.material else {
            return false;
        };
        let margin = 2. / self.scale;
        let view = Rectangle::new(
            view.loc - Point::from((margin, margin)),
            Size::from((view.size.w + 2. * margin, view.size.h + 2. * margin)),
        );
        // A swing draws its footprint, which contains the buffers.
        if let Some(drawn) = self
            .view_pose()
            .and_then(|pose| self.swing_footprint(location, pose))
        {
            return !drawn.overlaps(view);
        }
        let reach = slab_reach(&material.material().glass, self.scale);
        let size = self.tile_size();
        let bobbed = location + self.bob_offset();
        let bbox = self.window.buf_bbox().to_f64();
        let buffers = Rectangle::new(bobbed + self.window_loc() + bbox.loc, bbox.size);
        !(slab_in_view(location, size, reach, view)
            || slab_in_view(bobbed, size, reach, view)
            || buffers.overlaps(view))
    }

    /// The swing's drawn area for a tile at `location`
    /// (docs/materials/render-pipeline.md#under-a-swing-the-rigid-tilt), from the
    /// window's buffers, as `material_out_of_view` bounds the resting body. `None` without a
    /// material, or for a slab that carries no swing, which draws at rest.
    fn swing_footprint(
        &self,
        location: Point<f64, Logical>,
        pose: ViewPose,
    ) -> Option<Rectangle<f64, Logical>> {
        let material = self.material.as_ref()?;
        let bobbed = location + self.bob_offset();
        let bbox = self.window.buf_bbox().to_f64();
        let buffers = Rectangle::new(bobbed + self.window_loc() + bbox.loc, bbox.size);
        let win = Rectangle::new(bobbed + self.window_loc(), self.animated_window_size());
        let glass = &material.material().glass;
        let frame = material_frame(win, buffers, glass, self.scale);
        if !frame.carries(&pose) {
            return None;
        }
        let view = ElementView {
            pose,
            crop: None,
            wall_spill: 1.,
            grow: 0.,
        };
        Some(drawn_area(&frame, Some(&view), glass.thickness, self.scale))
    }

    pub fn store_unmap_snapshot_if_empty(
        &mut self,
        renderer: &mut GlesRenderer,
        xray: Option<&mut Xray>,
        xray_has_blocked_out_layers: bool,
        xray_pos: XrayPos,
        motion_residual: Point<f64, Logical>,
    ) {
        if self.unmap_snapshot.is_some() {
            return;
        }

        self.unmap_snapshot = Some(self.render_snapshot(
            renderer,
            xray,
            xray_has_blocked_out_layers,
            xray_pos,
            motion_residual,
        ));
    }

    fn render_snapshot(
        &self,
        renderer: &mut GlesRenderer,
        mut xray: Option<&mut Xray>,
        xray_has_blocked_out_layers: bool,
        xray_pos: XrayPos,
        motion_residual: Point<f64, Logical>,
    ) -> TileRenderSnapshot {
        let _span = tracy_client::span!("Tile::render_snapshot");

        let mut contents = Vec::new();
        self.render(
            RenderCtx {
                target: RenderTarget::Output,
                renderer,
                xray: xray.as_deref(),
                signal_ticks: None,
            },
            Point::from((0., 0.)),
            xray_pos,
            false,
            motion_residual,
            &mut |elem| contents.push(elem),
        );

        let mut contents_with_blocked_out_bg = None;

        // Do a bit of pointer surgery on Xray.
        //
        // The idea is to avoid the combinatorial combination of rendering snapshots for target
        // (Output, Screencast) × Xray target (Output, Screencast, ScreenCapture).
        //
        // Our main goals:
        // - Everything must look unblocked for RenderTarget::Output.
        // - If anything is potentially blocked-out, it must not show up on any screen capture.
        //
        // Right above we rendered a fully-unblocked snapshot for the Output, so that's covered.
        //
        // Next, *only if Xray has any blocked-out surfaces* (which is a rare case), we will render
        // a snapshot where the window itself is unblocked, but the Xray background is blocked. To
        // do this, we swap the Output target buffers in Xray with the Screencast target buffers
        // (which were prepared for us higher up the stack).
        //
        // Finally, we render a fully blocked-out snapshot. If Xray has blocked-out surfaces, then
        // Xray's Screencast buffers are already filled-in, but if not, then we swap in the Output
        // buffers, to avoid an extra render. This is safe since we know there are no blocked
        // surfaces there.
        let output_idx = RenderTarget::Output as usize;
        let screencast_idx = RenderTarget::Screencast as usize;
        let mut screencast_background = None;
        let mut screencast_backdrop = None;
        let mut output_background = None;
        let mut output_backdrop = None;
        if let Some(xray) = &mut xray {
            screencast_background = Some(Rc::clone(&xray.background[screencast_idx]));
            screencast_backdrop = Some(Rc::clone(&xray.backdrop[screencast_idx]));
            output_background = Some(Rc::clone(&xray.background[output_idx]));
            output_backdrop = Some(Rc::clone(&xray.backdrop[output_idx]));

            if xray_has_blocked_out_layers {
                xray.background[output_idx] = screencast_background.clone().unwrap();
                xray.backdrop[output_idx] = screencast_backdrop.clone().unwrap();

                let mut contents = Vec::new();
                self.render(
                    RenderCtx {
                        target: RenderTarget::Output,
                        renderer,
                        xray: Some(xray),
                        signal_ticks: None,
                    },
                    Point::from((0., 0.)),
                    xray_pos,
                    false,
                    motion_residual,
                    &mut |elem| contents.push(elem),
                );
                contents_with_blocked_out_bg = Some(contents);
            } else {
                xray.background[screencast_idx] = output_background.clone().unwrap();
                xray.backdrop[screencast_idx] = output_backdrop.clone().unwrap();
            }
        }

        // A bit of a hack to render blocked out as for screencast, but I think it's fine here.
        let mut blocked_out_contents = Vec::new();
        self.render(
            RenderCtx {
                target: RenderTarget::Screencast,
                renderer,
                xray: xray.as_deref(),
                signal_ticks: None,
            },
            Point::from((0., 0.)),
            xray_pos,
            false,
            motion_residual,
            &mut |elem| blocked_out_contents.push(elem),
        );

        // Put everything back to normal.
        if let Some(xray) = &mut xray {
            if xray_has_blocked_out_layers {
                xray.background[output_idx] = output_background.take().unwrap();
                xray.backdrop[output_idx] = output_backdrop.take().unwrap();
            } else {
                xray.background[screencast_idx] = screencast_background.take().unwrap();
                xray.backdrop[screencast_idx] = screencast_backdrop.take().unwrap();
            }
        }

        RenderSnapshot {
            contents,
            contents_with_blocked_out_bg,
            blocked_out_contents,
            block_out_from: self.window.rules().block_out_from,
            size: self.animated_tile_size(),
            texture: Default::default(),
            texture_with_blocked_out_bg: Default::default(),
            blocked_out_texture: Default::default(),
        }
    }

    pub fn take_unmap_snapshot(&mut self) -> Option<TileRenderSnapshot> {
        self.unmap_snapshot.take()
    }

    pub fn border(&self) -> &FocusRing {
        &self.border
    }

    pub fn focus_ring(&self) -> &FocusRing {
        &self.focus_ring
    }

    pub fn options(&self) -> &Rc<Options> {
        &self.options
    }

    pub fn material(&self) -> Option<&MaterialState> {
        self.material.as_ref()
    }

    #[cfg(test)]
    pub fn view_size(&self) -> Size<f64, Logical> {
        self.view_size
    }

    #[cfg(test)]
    pub fn verify_invariants(&self) {
        use approx::assert_abs_diff_eq;

        assert_eq!(self.sizing_mode, self.window.sizing_mode());

        let scale = self.scale;
        let size = self.tile_size();
        let rounded = size.to_physical_precise_round(scale).to_logical(scale);
        assert_abs_diff_eq!(size.w, rounded.w, epsilon = 1e-5);
        assert_abs_diff_eq!(size.h, rounded.h, epsilon = 1e-5);
    }
}

#[cfg(test)]
#[path = "tile_tests.rs"]
mod tests;
