//! Per-frame material geometry, dynamics, signals and damage inputs.

use glam::DVec2;
use niri_config::{CornerRadius, ResolvedGlass};
use smithay::backend::renderer::element::Id;
use smithay::backend::renderer::gles::Uniform;
use smithay::backend::renderer::utils::CommitCounter;
use smithay::backend::renderer::Color32F;
use smithay::utils::{Logical, Point, Rectangle, Size};

#[cfg(test)]
use super::ring::BeamFrame;
use super::tint;
use super::view::{self, bounds, footprint, Camera, ViewPose};
use crate::render_helpers::signal::{color_linear, ImpulseFrame, SignalFingerprint, SignalFrame};

/// Per-fragment background composition inputs, mirroring `XrayElement`'s
/// two-layer stack for the one workspace the element belongs to.
#[derive(Debug, Clone, PartialEq)]
pub struct BackgroundMapping {
    /// Element rect in background-buffer UV, mapped through the workspace
    /// rect (each workspace shows the full buffer).
    pub bg_rect: [f32; 4],
    /// Element rect in backdrop-buffer UV.
    pub backdrop_rect: [f32; 4],
    /// Workspace rect in element UV: inside it the shader samples the
    /// background buffer over the workspace color, outside the backdrop
    /// buffer over the backdrop color. Empty = backdrop everywhere.
    pub ws_rect: [f32; 4],
    /// Premultiplied workspace background color.
    pub ws_color: [f32; 4],
}

/// Selects the workspace containing the element's center and derives the
/// UV mappings. An element straddling a workspace boundary during a
/// workspace switch resolves to its center's workspace; fragments outside
/// that workspace's rect fall back to the backdrop layer.
pub fn background_mapping(
    geo_in_backdrop: Rectangle<f64, Logical>,
    workspaces: &[(Rectangle<f64, Logical>, Color32F)],
    backdrop_size: Size<f64, Logical>,
) -> BackgroundMapping {
    let center = Point::from((
        geo_in_backdrop.loc.x + geo_in_backdrop.size.w / 2.,
        geo_in_backdrop.loc.y + geo_in_backdrop.size.h / 2.,
    ));
    let (bg_rect, ws_rect, ws_color) = match workspaces.iter().find(|(geo, _)| geo.contains(center))
    {
        Some((ws_geo, color)) => (
            [
                ((geo_in_backdrop.loc.x - ws_geo.loc.x) / ws_geo.size.w) as f32,
                ((geo_in_backdrop.loc.y - ws_geo.loc.y) / ws_geo.size.h) as f32,
                (geo_in_backdrop.size.w / ws_geo.size.w) as f32,
                (geo_in_backdrop.size.h / ws_geo.size.h) as f32,
            ],
            uv_rect(*ws_geo, geo_in_backdrop),
            color.components(),
        ),
        None => ([0.; 4], [0.; 4], [0.; 4]),
    };

    BackgroundMapping {
        bg_rect,
        backdrop_rect: [
            (geo_in_backdrop.loc.x / backdrop_size.w) as f32,
            (geo_in_backdrop.loc.y / backdrop_size.h) as f32,
            (geo_in_backdrop.size.w / backdrop_size.w) as f32,
            (geo_in_backdrop.size.h / backdrop_size.h) as f32,
        ],
        ws_rect,
        ws_color,
    }
}

/// The slab's bevel depth: the shallower of the chamfer and the slab.
///
/// A bevel cannot be deeper than the glass it is cut into. This mirrors the
/// shader's `min(mat_chamfer, mat_thickness)`; both must change together.
/// Pass `MaterialFrame::chamfer`, which is already clamped to what the shader
/// will draw — passing the configured bevel would disagree on small windows.
pub(crate) fn bevel_depth(chamfer: f64, thickness: f64) -> f64 {
    chamfer.min(thickness)
}

/// Refraction taps for the shader's multi-tap loop.
///
/// This is a cost dial, not an appearance one, so it is derived rather than
/// configured: a stronger effect needs more samples to stay smooth, and
/// dialing an effect down lowers its cost without a second knob. Zero
/// strength keeps the shader's single-tap fast path. Strength 0.5 yields 4,
/// the count the Quickshell prototype shipped as its default.
fn tap_count(anisotropic_blur: f64, chromatic_aberration: f64) -> u8 {
    let strength = anisotropic_blur.max(chromatic_aberration);
    if strength <= 0. {
        return 1;
    }
    (8. * strength).ceil().clamp(2., 8.) as u8
}

/// Glass-specific interpretation of a `SignalFrame` (docs/materials/signals.md#signal-responses).
/// The one place glass selectors are read.
#[derive(Debug, Clone, PartialEq)]
pub struct GlassSignalInputs {
    pub activity_add: f32,
    pub chromatic_aberration: f64,
    pub distortion: f64,
    /// `attenuation-color` after the accent tint (docs/materials/glass-optics.md#accent-tint);
    /// the configured color, bit for bit, when untinted.
    pub attenuation_color: [f32; 4],
    /// The key light's colour after it takes the accent's hue
    /// (docs/materials/glass-optics.md#key-light); `key_light_rgb`, bit for
    /// bit, when it takes none.
    pub key_light: [f32; 3],
    pub samples: u8,
    pub impulses: [ImpulseFrame; 4],
}

impl GlassSignalInputs {
    pub fn quiet(glass: &ResolvedGlass) -> Self {
        Self {
            activity_add: 0.,
            chromatic_aberration: glass.chromatic_aberration,
            distortion: glass.distortion,
            attenuation_color: glass.attenuation_color.to_array_unpremul(),
            key_light: key_light_rgb(glass),
            samples: tap_count(glass.anisotropic_blur, glass.chromatic_aberration),
            impulses: Default::default(),
        }
    }
}

/// Glass-specific interpretation of a `SignalFrame`. The one
/// place glass selectors and the accent tint are read.
pub fn glass_signal_inputs(
    frame: &SignalFrame,
    glass: &ResolvedGlass,
    response: &niri_config::ResolvedResponse,
) -> GlassSignalInputs {
    use niri_config::ImpulseResponse as R;

    let mut activity_add = 0.;
    let mut flash = 0f32;
    let mut impulses = frame.impulses;
    for impulse in &mut impulses {
        match impulse.selector {
            selector if selector == R::Ripple as u8 => {
                activity_add += impulse.envelope;
                *impulse = ImpulseFrame::default();
            }
            selector if selector == R::Flash as u8 => {
                flash = flash.max(impulse.envelope);
                *impulse = ImpulseFrame::default();
            }
            _ => {}
        }
    }
    let chromatic_aberration = (glass.chromatic_aberration + 0.5 * f64::from(flash)).min(1.);
    let distortion = (glass.distortion + 0.25 * f64::from(flash)).min(1.);
    GlassSignalInputs {
        activity_add: activity_add.min(0.999),
        chromatic_aberration,
        distortion,
        attenuation_color: tint::accent_tint(
            glass.attenuation_color,
            glass.thickness,
            glass.attenuation_distance,
            frame.tint_chroma,
            response.accent_tint * f64::from(frame.presence),
        ),
        key_light: key_light_toward(
            key_light_rgb(glass),
            frame.accent,
            response.key_light_accent as f32 * frame.presence,
        ),
        samples: tap_count(glass.anisotropic_blur, chromatic_aberration),
        impulses,
    }
}

/// The material element's coordinate frame: the inflated element area plus
/// every rect the shader needs, expressed in element UV.
#[derive(Debug, Clone, PartialEq)]
pub struct MaterialFrame {
    /// Element area: union of the window-texture footprint and the slab.
    pub area: Rectangle<f64, Logical>,
    /// Window-texture footprint in element UV (where `niri_tex_win` maps).
    pub geo_rect: [f32; 4],
    /// Slab silhouette in element UV.
    pub slab_rect: [f32; 4],
    /// Element size in logical px.
    pub area_size: [f32; 2],
    /// Chamfer width in logical px: `bevel`, clamped to what the slab can
    /// carry — the band actually drawn.
    pub chamfer: f32,
    /// The slab silhouette and the window-texture footprint, absolute logical: the rects
    /// `slab_rect` and `geo_rect` express, which the swing's footprint projects.
    pub slab: Rectangle<f64, Logical>,
    pub tex: Rectangle<f64, Logical>,
}

impl MaterialFrame {
    /// Whether the slab can carry `pose`: its camera divides by the slab's extent along the
    /// swing, which a slab of no width or height lacks. Such a slab takes no view and
    /// draws at rest.
    pub fn carries(&self, pose: &ViewPose) -> bool {
        view::extent(pose.dir, DVec2::new(self.slab.size.w, self.slab.size.h)) > 0.
    }
}

/// Directional jelly flex derived from animation residuals — a port of the
/// legacy jelly math (`jelly.mjs` in the niri-glass repository). The flex
/// is tanh-saturated toward `max_flex`; `activity` normalizes overall
/// residual magnitude into [0, 1) for the ripple gate.
#[derive(Debug, Clone, PartialEq)]
pub struct JellyState {
    pub move_: [f32; 2],
    pub resize: [f32; 2],
    pub activity: f32,
}

pub fn jelly_state(
    residual: Point<f64, Logical>,
    size_residual: (f64, f64),
    target_size: Size<f64, Logical>,
    flex: f64,
    max_flex: f64,
) -> JellyState {
    // The legacy math works on deltas toward the target.
    let dx = -residual.x;
    let dy = -residual.y;
    let dw = -size_residual.0;
    let dh = -size_residual.1;

    let residual_magnitude = (dx * dx + dy * dy + dw * dw + dh * dh).sqrt();
    let response_distance = (0.5 * target_size.w.hypot(target_size.h)).max(1.);
    let activity = (residual_magnitude / response_distance).tanh() as f32;

    if max_flex <= 0. || flex <= 0. {
        return JellyState {
            move_: [0.; 2],
            resize: [0.; 2],
            activity,
        };
    }

    let raw_x = -flex * dx;
    let raw_y = -flex * dy;
    let raw_mag = raw_x.hypot(raw_y);
    let factor = if raw_mag > 0. {
        max_flex * (raw_mag / max_flex).tanh() / raw_mag
    } else {
        1.
    };

    JellyState {
        move_: [(raw_x * factor) as f32, (raw_y * factor) as f32],
        resize: [
            (max_flex * (-flex * dw / max_flex).tanh()) as f32,
            (max_flex * (-flex * dh / max_flex).tanh()) as f32,
        ],
        activity,
    }
}

/// Jelly values as they reach the shader.
#[derive(Debug, Clone, PartialEq)]
pub struct JellyUniforms {
    pub move_: [f32; 2],
    pub resize: [f32; 2],
    pub activity: f32,
    /// Seconds, wrapped hourly to keep f32 precision; only relative motion
    /// matters to the ripple phase.
    pub time: f32,
}

/// The direction toward the key light for `azimuth` degrees clockwise from
/// up, element-local with y down, scaled so its larger component is 1; the
/// shader normalizes it. At the neutral 315 that is the diagonal `[-1, -1]`
/// exactly, so neutral glass renders bit for bit as it did before the
/// parameter existed (docs/materials/glass-optics.md#key-light). Scaled by
/// the face's half extents it is also the rim point the attention light
/// rests at: the corner for a diagonal light, an edge's middle for a square one.
pub fn key_light_direction(azimuth: f64) -> [f32; 2] {
    let (sin, cos) = azimuth.to_radians().sin_cos();
    let (x, y) = (sin as f32, -cos as f32);
    let scale = x.abs().max(y.abs());
    [x / scale, y / scale]
}

/// The key light's colour as the shader multiplies it into the glint and the
/// edge highlight: linear RGB times `key-light-intensity`, alpha ignored. The
/// neutral white is exactly 1 in every channel, the factor the shader had
/// before the parameters existed; intensity 0 is black, no key light at all.
pub fn key_light_rgb(glass: &ResolvedGlass) -> [f32; 3] {
    color_linear(glass.key_light_color).map(|v| v * glass.key_light_intensity as f32)
}

/// The key light turned toward the signal accent's hue by `weight`
/// (`key-light-accent × presence`). The accent gives its hue and saturation
/// only: it is scaled to the key light's own strongest channel, so a dark
/// accent does not dim the glint and a dim key light stays dim. Weight 0, no
/// accent and a black accent return `key` bit for bit.
pub fn key_light_toward(key: [f32; 3], accent: Option<[f32; 3]>, weight: f32) -> [f32; 3] {
    let Some(accent) = accent else { return key };
    let peak = accent[0].max(accent[1]).max(accent[2]);
    if weight <= 0. || peak < 1e-6 {
        return key;
    }
    let strength = key[0].max(key[1]).max(key[2]);
    let w = weight.min(1.);
    // Exact at both ends: the configured colour at 0, the accent's at 1.
    [0, 1, 2].map(|i| key[i] * (1. - w) + accent[i] / peak * strength * w)
}

/// The attention light's linear gain at full level and intensity 1: half of
/// full white, art-directed like the sweep's.
pub const ATTENTION_BASE: f32 = 0.5;

/// Uniform values for the signal responses.
#[derive(Debug, Clone, PartialEq)]
pub struct SignalUniforms {
    pub accent: [f32; 4],
    pub level: f32,
    pub breath: f32,
    /// The attention light (docs/materials/signals.md#attention-light): its
    /// centre's offset from where the key light strikes the rim, as a signed
    /// fraction of the face's perimeter, its Gaussian radius along the rim
    /// and its radius across it, px; a zero radius across is unconfined.
    pub attention: [f32; 3],
    /// The attention light's colour times its gain, linear RGB; zero is no light.
    pub attention_light: [f32; 3],
    pub impulse_env: [f32; 4],
    pub impulse_prog: [f32; 4],
    pub impulse_rgb: [[f32; 3]; 4],
    pub impulse_resp: [i32; 4],
    pub response: [i32; 3],
    /// Gap from the face edge, band width, glow, rest level.
    pub ring: [f32; 4],
    /// Focus, beam head px, head cutoff, decay.
    pub focus: [f32; 4],
    /// Filament base color, linear RGB.
    pub ring_color: [f32; 3],
    /// Scale of the signal accent's own glow on the band.
    pub ring_accent: f32,
}

impl SignalUniforms {
    /// A window with no signal: bit-identical to today's output.
    pub fn quiet(response: &niri_config::ResolvedResponse) -> Self {
        Self {
            accent: [0.; 4],
            level: 0.,
            breath: 0.,
            attention: [
                0.,
                response.attention_softness as f32,
                response.attention_width as f32,
            ],
            attention_light: [0.; 3],
            impulse_env: [0.; 4],
            impulse_prog: [0.; 4],
            impulse_rgb: [[0.; 3]; 4],
            impulse_resp: [0; 4],
            response: [
                response.accent as i32,
                response.attention as i32,
                response.focus as i32,
            ],
            ring: [
                response.ring_gap as f32,
                response.ring_width as f32,
                response.ring_glow as f32,
                response.ring_rest as f32,
            ],
            focus: [0., 0., 0., 0.],
            ring_color: color_linear(response.ring_color),
            ring_accent: response.ring_accent as f32,
        }
    }

    /// Builds the uniforms from a frame after glass interpretation.
    pub fn from_frame(
        frame: &SignalFrame,
        glass_signal: &GlassSignalInputs,
        glass: &ResolvedGlass,
        response: &niri_config::ResolvedResponse,
    ) -> Self {
        // The attention light: the key light's colour, or the accent's as far
        // as it is present, at a gain the level, its own intensity and a flash
        // set. Not the key light's intensity: a dark key light must not hide a
        // window that wants attention.
        let attention_light = if response.attention == niri_config::AttentionResponse::RimOrbit {
            let key = color_linear(glass.key_light_color);
            let accent = frame.accent.unwrap_or(key);
            let gain =
                ATTENTION_BASE * response.attention_intensity as f32 * frame.level * frame.blink;
            [0, 1, 2].map(|i| (key[i] + (accent[i] - key[i]) * frame.presence) * gain)
        } else {
            [0.; 3]
        };
        // The response's values come from the quiet uniforms; only the
        // frame's are written here.
        let mut u = Self::quiet(response);
        u.accent = {
            let rgb = frame.accent.unwrap_or([0.; 3]);
            [rgb[0], rgb[1], rgb[2], frame.presence]
        };
        u.level = frame.level;
        u.breath = frame.breath;
        u.attention[0] = frame.swing;
        u.attention_light = attention_light;
        for (slot, impulse) in glass_signal.impulses.iter().enumerate() {
            u.impulse_env[slot] = impulse.envelope;
            u.impulse_prog[slot] = impulse.progress;
            u.impulse_resp[slot] = i32::from(impulse.selector);
            u.impulse_rgb[slot] = impulse
                .accent
                .or_else(|| frame.accent.map(|c| c.map(|v| v * frame.presence)))
                .unwrap_or([1.; 3]);
        }
        u.focus = [
            frame.focus,
            frame.beam.head,
            frame.beam.env,
            frame.beam.decay,
        ];
        u
    }
}

/// Quantized jelly inputs for damage tracking: 1/1024-px buckets for the
/// shear, 1 ms buckets for the ripple clock while active. At rest the time
/// term is pinned so an idle slab contributes no damage. The clock is
/// wrapped hourly (matching the shader uniform) before quantizing —
/// absolute milliseconds would saturate `i32` after ~24.9 days of uptime
/// and silently freeze jelly damage.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct JellyFingerprint {
    move_q: [i32; 2],
    resize_q: [i32; 2],
    activity_q: i32,
    time_q: i32,
}

impl JellyFingerprint {
    pub fn quantize(jelly: &JellyState, time: f64) -> Self {
        let q = |v: f32| (v * 1024.).round() as i32;
        Self {
            move_q: [q(jelly.move_[0]), q(jelly.move_[1])],
            resize_q: [q(jelly.resize[0]), q(jelly.resize[1])],
            activity_q: q(jelly.activity),
            time_q: if jelly.activity > 0. {
                ((time % 3600.) * 1000.).round() as i32
            } else {
                0
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlassSignalFingerprint {
    activity_add_q: i32,
    chromatic_q: i32,
    distortion_q: i32,
    attenuation_q: [i32; 3],
    key_light_q: [i32; 3],
    samples: u8,
}

impl Default for GlassSignalFingerprint {
    fn default() -> Self {
        Self::quantize(&GlassSignalInputs::quiet(&ResolvedGlass::default()))
    }
}

impl GlassSignalFingerprint {
    pub fn quantize(glass_signal: &GlassSignalInputs) -> Self {
        Self {
            activity_add_q: (glass_signal.activity_add * 1024.).round() as i32,
            chromatic_q: (glass_signal.chromatic_aberration * 1024.).round() as i32,
            distortion_q: (glass_signal.distortion * 1024.).round() as i32,
            attenuation_q: [0, 1, 2]
                .map(|i| (glass_signal.attenuation_color[i] * 1024.).round() as i32),
            key_light_q: glass_signal.key_light.map(|v| (v * 1024.).round() as i32),
            samples: glass_signal.samples,
        }
    }
}

/// Maps `inner` into `area`-relative UV space.
fn uv_rect(inner: Rectangle<f64, Logical>, area: Rectangle<f64, Logical>) -> [f32; 4] {
    [
        ((inner.loc.x - area.loc.x) / area.size.w) as f32,
        ((inner.loc.y - area.loc.y) / area.size.h) as f32,
        (inner.size.w / area.size.w) as f32,
        (inner.size.h / area.size.h) as f32,
    ]
}

/// Minimum uniform inflation so the slab silhouette covers every point of the
/// window geometry (corners included) with full anti-aliased coverage
/// (`d <= -eps`) whenever `bevel > 0`.
///
/// For far-side slab margins `m_x = inflate - ox`, `m_y = inflate - oy` and
/// outer corner radius `r_inner + chamfer` (with `r_inner <= r_win` and
/// `chamfer <= bevel`), containing the window's rounded rectangle inside
/// `{p : sd_slab(p) <= -eps}` reduces — independently of all four corner
/// radii — to `m_x >= eps`, `m_y >= eps`, and
/// `max(delta - (m_x - eps), 0)^2 + max(delta - (m_y - eps), 0)^2 <= delta^2`,
/// where `delta = (bevel - eps).max(0)`.
fn coverage_inflate(bevel: f64, ox: f64, oy: f64, eps: f64) -> f64 {
    if bevel <= 0. {
        return 0.;
    }
    let delta = (bevel - eps).max(0.);
    let diff = (ox - oy).abs();
    if diff >= delta {
        ox.max(oy) + eps
    } else {
        let half_diff = 0.5 * diff;
        bevel + 0.5 * (ox + oy) - (0.5 * delta * delta - half_diff * half_diff).sqrt()
    }
}

/// Physical-pixel-aligned uniform inflation and translation for `glass`.
fn slab_inflate_and_offset(glass: &ResolvedGlass, scale: f64) -> (f64, Point<f64, Logical>) {
    let ceil = |v: f64| (v * scale).ceil() / scale;
    let round = |v: f64| (v * scale).round() / scale;

    let offset = Point::<f64, Logical>::from((round(glass.offset_x), round(glass.offset_y)));
    let base_inflate = glass.bevel - glass.offset_x.abs().max(glass.offset_y.abs());
    let aa = if glass.bevel > 0. { 1. / scale } else { 0. };
    let cover = coverage_inflate(glass.bevel, offset.x.abs(), offset.y.abs(), aa);
    let inflate = ceil(base_inflate.max(cover));
    (inflate, offset)
}

/// Maximum distance the resting slab extends past the window geometry on any
/// side, in logical px. Used by visibility/culling checks (`slab_in_view`) as a
/// superset of the drawn slab.
pub fn slab_reach(glass: &ResolvedGlass, scale: f64) -> f64 {
    let (inflate, offset) = slab_inflate_and_offset(glass, scale);
    inflate + offset.x.abs().max(offset.y.abs())
}

/// Computes the element frame for a window at `win_geo` whose rendered
/// texture covers `tex_geo` (both absolute logical rects).
///
/// The slab is the window rect inflated uniformly by at least
/// `bevel - max(|offset-x|, |offset-y|)` and at least the corner-and-AA
/// coverage minimum (`coverage_inflate`), rounded up to physical pixels, then
/// slid by the rounded (`offset-x`, `offset-y`). That preserves the pane shift
/// while guaranteeing the whole window geometry (corners included) sits inside
/// full slab coverage. The inflation is aligned to physical pixels the way
/// Shadow's is, so the element geometry and damage stay exact.
pub fn material_frame(
    win_geo: Rectangle<f64, Logical>,
    tex_geo: Rectangle<f64, Logical>,
    glass: &ResolvedGlass,
    scale: f64,
) -> MaterialFrame {
    let (inflate, offset) = slab_inflate_and_offset(glass, scale);
    let slab = Rectangle::new(
        win_geo.loc - Point::from((inflate, inflate)) + offset,
        win_geo.size + Size::from((inflate * 2., inflate * 2.)),
    );
    let area = tex_geo.merge(slab);

    MaterialFrame {
        geo_rect: uv_rect(tex_geo, area),
        slab_rect: uv_rect(slab, area),
        area_size: [area.size.w as f32, area.size.h as f32],
        // Mirrors the shader's tiny-slab guard: a window too small to carry
        // the configured band gets whatever fits, and the field is the
        // chamfer actually drawn so `bevel_depth` and the shader agree.
        chamfer: {
            let max_chamfer = (slab.size.w.min(slab.size.h) / 2. - 1.).max(0.);
            glass.bevel.min(max_chamfer) as f32
        },
        slab,
        tex: tex_geo,
        area,
    }
}

/// The rigid tilt's per-frame inputs to the element
/// (docs/materials/render-pipeline.md#under-a-swing-the-rigid-tilt).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ElementView {
    pub pose: ViewPose,
    /// The render view in the coordinates the tile draws in, when the render has one.
    pub crop: Option<Rectangle<f64, Logical>>,
    /// The wall's beam spill gain.
    pub wall_spill: f32,
    /// How far past the computed geometry the quad is drawn, logical px; 0 outside the
    /// containment test.
    pub grow: f64,
}

/// The frame's camera under `pose`, on its slab. The slab must carry the pose
/// (`MaterialFrame::carries`).
pub(super) fn frame_camera(frame: &MaterialFrame, pose: &ViewPose) -> Camera {
    let (min, max) = bounds(frame.slab);
    Camera::new(pose, min, max - min)
}

/// The element's drawn area: `frame.area` at rest; during a swing the
/// footprint merged with it, cropped to the render view grown by one physical px, and rounded
/// out to physical px. A crop that leaves nothing gives an empty rect.
pub fn drawn_area(
    frame: &MaterialFrame,
    view: Option<&ElementView>,
    thickness: f64,
    scale: f64,
) -> Rectangle<f64, Logical> {
    let Some(view) = view else {
        return frame.area;
    };
    let camera = frame_camera(frame, &view.pose);
    let (lo, hi) = footprint(&camera, bounds(frame.slab), bounds(frame.tex), thickness);
    let mut area = Rectangle::from_extremities((lo.x, lo.y), (hi.x, hi.y)).merge(frame.area);
    if let Some(crop) = view.crop {
        let px = 1. / scale;
        let grown = Rectangle::new(
            crop.loc - Point::from((px, px)),
            crop.size + Size::from((2. * px, 2. * px)),
        );
        let Some(cropped) = area.intersection(grown) else {
            return Rectangle::new(area.loc, Size::default());
        };
        area = cropped;
    }
    let g = view.grow;
    let area = Rectangle::new(
        area.loc - Point::from((g, g)),
        area.size + Size::from((2. * g, 2. * g)),
    );
    let lo = Point::from((
        (area.loc.x * scale).floor() / scale,
        (area.loc.y * scale).floor() / scale,
    ));
    let hi = Point::from((
        ((area.loc.x + area.size.w) * scale).ceil() / scale,
        ((area.loc.y + area.size.h) * scale).ceil() / scale,
    ));
    Rectangle::from_extremities(lo, hi)
}

/// Everything the material element's pixels depend on that the damage
/// tracker cannot see for itself.
///
/// Element geometry and alpha are deliberately absent: smithay's damage
/// tracker already compares those between frames.
#[derive(Debug, Clone, PartialEq)]
pub struct InputFingerprint {
    /// Commit of the offscreen the window body rendered into.
    pub window: CommitCounter,
    /// Identity of the background buffer being sampled.
    pub background_id: Id,
    /// Commit of the background buffer being sampled.
    pub background: CommitCounter,
    /// Identity of the backdrop buffer being sampled.
    pub backdrop_id: Id,
    /// Commit of the backdrop buffer being sampled.
    pub backdrop: CommitCounter,
    /// Pixel mapping and workspace color used by the shader.
    pub mapping: BackgroundMapping,
    /// Backdrop color composed behind the backdrop buffer.
    pub backdrop_color: [f32; 4],
    /// The window's rendered corner radius, which the shader rounds the slab
    /// to. Animated by the tile, so it changes with no config change.
    pub corner_radius: CornerRadius,
    pub jelly: JellyFingerprint,
    pub signal: SignalFingerprint,
    pub glass_signal: GlassSignalFingerprint,
    /// Every optic's uniform values this frame, in `OPTICS` order. Static
    /// optics repeat their values; an animated one changes them, which is
    /// damage.
    pub optics: Vec<Uniform<'static>>,
    /// The rigid tilt's inputs this frame; `None` at rest, so a settled pane's fingerprint is
    /// unchanged by the tilt.
    pub view: Option<ElementView>,
}

#[cfg(test)]
pub(super) fn commit_after(n: usize) -> CommitCounter {
    let mut c = CommitCounter::default();
    for _ in 0..n {
        c.increment();
    }
    c
}

#[cfg(test)]
pub(super) fn fingerprint(
    window: usize,
    background: usize,
    background_id: &Id,
    backdrop_id: &Id,
) -> InputFingerprint {
    fingerprint2(window, background, background_id, 1, backdrop_id)
}

#[cfg(test)]
pub(super) fn fingerprint2(
    window: usize,
    background: usize,
    background_id: &Id,
    backdrop: usize,
    backdrop_id: &Id,
) -> InputFingerprint {
    InputFingerprint {
        window: commit_after(window),
        background: commit_after(background),
        background_id: background_id.clone(),
        backdrop: commit_after(backdrop),
        backdrop_id: backdrop_id.clone(),
        mapping: BackgroundMapping {
            bg_rect: [0.; 4],
            backdrop_rect: [0.; 4],
            ws_rect: [0.; 4],
            ws_color: [0.; 4],
        },
        backdrop_color: [0.; 4],
        corner_radius: CornerRadius::default(),
        jelly: JellyFingerprint::default(),
        signal: SignalFingerprint::default(),
        glass_signal: GlassSignalFingerprint::default(),
        optics: Vec::new(),
        view: None,
    }
}

#[cfg(test)]
pub(super) fn accent_frame(
    accent: Option<[f32; 3]>,
    presence: f32,
) -> crate::render_helpers::signal::SignalFrame {
    crate::render_helpers::signal::SignalFrame {
        accent,
        level: 1. / 3.,
        breath: 0.,
        swing: 0.,
        blink: 1.,
        impulses: Default::default(),
        presence,
        tint_chroma: accent.map(crate::render_helpers::signal::accent_chroma),
        focus: 0.,
        beam: BeamFrame::REST,
    }
}

#[cfg(test)]
pub(super) fn accepted_glass() -> ResolvedGlass {
    ResolvedGlass {
        thickness: 31.2,
        attenuation_color: niri_config::Color::from_rgba8_unpremul(0x0d, 0x1d, 0x1e, 0xff),
        attenuation_distance: 11.,
        ..ResolvedGlass::default()
    }
}

#[cfg(test)]
pub(super) fn swing_view(pose: ViewPose, crop: Option<Rectangle<f64, Logical>>) -> ElementView {
    ElementView {
        pose,
        crop,
        wall_spill: 1.,
        grow: 0.,
    }
}

#[cfg(test)]
fn peak_pose() -> ViewPose {
    ViewPose {
        theta: 20f64.to_radians(),
        dir: DVec2::new(0.6, 0.8),
        weight: 1.,
        kappa: 1.5,
    }
}

#[cfg(test)]
mod tests {
    use smithay::utils::{Physical, Scale};

    use super::super::view::view_quad;
    use super::*;

    #[test]
    fn jelly_at_rest_is_neutral() {
        let j = jelly_state(
            Point::from((0., 0.)),
            (0., 0.),
            Size::new(800., 600.),
            0.004,
            3.,
        );
        assert_eq!(j.move_, [0., 0.]);
        assert_eq!(j.resize, [0., 0.]);
        assert_eq!(j.activity, 0.);
    }

    #[test]
    fn jelly_move_trails_the_residual() {
        // The tile sits 100 px left of its target (residual −100): the
        // front face must trail right→left, i.e. lag toward the old
        // position: negative x.
        let j = jelly_state(
            Point::from((-100., 0.)),
            (0., 0.),
            Size::new(800., 600.),
            0.004,
            3.,
        );
        assert!(j.move_[0] < 0.);
        assert_eq!(j.move_[1], 0.);
        assert!(j.activity > 0.);
    }

    #[test]
    fn jelly_move_saturates_at_max_flex() {
        let j = jelly_state(
            Point::from((100_000., 0.)),
            (0., 0.),
            Size::new(800., 600.),
            0.004,
            3.,
        );
        assert!(j.move_[0] <= 3.0 + 1e-4);
        assert!(j.move_[0] > 2.9);
    }

    #[test]
    fn jelly_zero_max_flex_still_reports_activity() {
        let j = jelly_state(
            Point::from((50., 0.)),
            (0., 0.),
            Size::new(800., 600.),
            0.004,
            0.,
        );
        assert_eq!(j.move_, [0., 0.]);
        assert!(j.activity > 0.);
    }

    #[test]
    fn jelly_fingerprint_ignores_time_at_rest() {
        let a = JellyFingerprint::quantize(
            &JellyState {
                move_: [0.; 2],
                resize: [0.; 2],
                activity: 0.,
            },
            1.0,
        );
        let b = JellyFingerprint::quantize(
            &JellyState {
                move_: [0.; 2],
                resize: [0.; 2],
                activity: 0.,
            },
            2.0,
        );
        assert_eq!(a, b);
    }

    #[test]
    fn jelly_fingerprint_tracks_time_while_active() {
        let j = JellyState {
            move_: [1., 0.],
            resize: [0.; 2],
            activity: 0.5,
        };
        let a = JellyFingerprint::quantize(&j, 1.0);
        let b = JellyFingerprint::quantize(&j, 1.05);
        assert_ne!(a, b);
    }

    #[test]
    fn background_mapping_at_rest_is_identity_like() {
        let ws = Rectangle::new(Point::new(0., 0.), Size::new(1920., 1080.));
        let color = Color32F::new(0.1, 0.2, 0.3, 1.);
        let geo = Rectangle::new(Point::new(192., 108.), Size::new(384., 216.));

        let m = background_mapping(geo, &[(ws, color)], Size::new(1920., 1080.));

        assert_eq!(m.bg_rect, [0.1, 0.1, 0.2, 0.2]);
        assert_eq!(m.backdrop_rect, [0.1, 0.1, 0.2, 0.2]);
        assert_eq!(m.ws_rect, [-0.5, -0.5, 5., 5.]);
        assert_eq!(m.ws_color, color.components());
    }

    #[test]
    fn background_mapping_overview_scales_through_the_workspace() {
        let ws = Rectangle::new(Point::new(480., 270.), Size::new(960., 540.));
        let color = Color32F::new(0., 0., 0., 1.);
        let geo = Rectangle::new(Point::new(720., 405.), Size::new(96., 54.));

        let m = background_mapping(geo, &[(ws, color)], Size::new(1920., 1080.));

        assert_eq!(m.bg_rect, [0.25, 0.25, 0.1, 0.1]);
    }

    #[test]
    fn background_mapping_without_a_containing_workspace_is_backdrop_only() {
        let geo = Rectangle::new(Point::new(0., 0.), Size::new(100., 100.));

        let m = background_mapping(geo, &[], Size::new(1920., 1080.));

        assert_eq!(m.ws_rect, [0.; 4]);
        assert_eq!(m.ws_color, [0.; 4]);
    }

    #[test]
    fn material_frame_inflates_by_bevel_less_offset() {
        let mut glass = ResolvedGlass::default();
        glass.bevel = 10.;
        glass.offset_x = 0.;
        glass.offset_y = 0.;
        let win = Rectangle::new(Point::new(0., 0.), Size::new(200., 100.));

        let frame = material_frame(win, win, &glass, 1.);

        // Zero offset: the whole bevel becomes uniform inflation.
        assert_eq!(
            frame.area,
            Rectangle::new(Point::new(-10., -10.), Size::new(220., 120.))
        );
        assert_eq!(frame.slab_rect, [0., 0., 1., 1.]);
        assert_eq!(
            frame.geo_rect,
            [10. / 220., 10. / 120., 200. / 220., 100. / 120.]
        );
        assert_eq!(frame.area_size, [220., 120.]);
        assert_eq!(frame.chamfer, 10.);
    }

    #[test]
    fn material_frame_offset_slides_the_slab() {
        let mut glass = ResolvedGlass::default();
        glass.bevel = 12.;
        glass.offset_x = 6.;
        glass.offset_y = 6.;
        let win = Rectangle::new(Point::new(100., 50.), Size::new(200., 100.));

        let frame = material_frame(win, win, &glass, 1.);

        // Coverage minimum at bevel 12, offset (6, 6), scale 1 (aa = 1):
        // 12 + 6 - sqrt(11^2 / 2) = 10.222 -> ceil = 11, then slid by (6, 6),
        // leaving +5 margin on top/left (clearing the outer corner arc + AA)
        // and +17 on right/bottom while keeping the exact (6, 6) center shift.
        assert_eq!(
            frame.area,
            Rectangle::new(Point::new(95., 45.), Size::new(222., 122.))
        );
        assert_eq!(frame.chamfer, 12.);
    }

    #[test]
    fn material_frame_defaults_cover_window_with_shipped_shift() {
        let glass = ResolvedGlass::default();
        let win = Rectangle::new(Point::new(100., 50.), Size::new(200., 100.));

        let frame = material_frame(win, win, &glass, 1.);

        assert_eq!(
            frame.area,
            Rectangle::new(Point::new(95., 45.), Size::new(222., 122.))
        );
        assert_eq!(frame.chamfer, 12.);
        assert_eq!(slab_reach(&glass, 1.), 17.);
    }

    #[test]
    fn material_frame_clamps_the_chamfer_on_a_tiny_window() {
        let tiny = Rectangle::new(Point::new(0., 0.), Size::new(4., 4.));
        let mut glass = ResolvedGlass::default();
        glass.bevel = 12.;

        // Zero offset inflates by the whole bevel, so the slab always grows
        // faster than the band: 4x4 becomes 28x28, half 14, cap 13 >= 12.
        glass.offset_x = 0.;
        glass.offset_y = 0.;
        assert_eq!(material_frame(tiny, tiny, &glass, 1.).chamfer, 12.);

        // A moderate offset (3, 3) still uses base inflate = 9 (exceeding the
        // coverage minimum 7.22), so 4x4 becomes 22x22: half is 11 and the
        // band the shader draws clamps to 10.
        glass.offset_x = 3.;
        glass.offset_y = 3.;
        assert_eq!(material_frame(tiny, tiny, &glass, 1.).chamfer, 10.);
    }

    /// Mirrors `fitRadii` in `prelude.frag` (CSS corner-overlap fitting).
    fn fit_radii(r: [f64; 4], half_ext: DVec2) -> [f64; 4] {
        let edge = 2. * half_ext;
        let k = (edge.x / (r[0] + r[1]).max(1e-6))
            .min(edge.x / (r[3] + r[2]).max(1e-6))
            .min(edge.y / (r[0] + r[3]).max(1e-6))
            .min(edge.y / (r[1] + r[2]).max(1e-6))
            .min(1.);
        r.map(|v| v * k)
    }

    #[test]
    fn slab_always_covers_the_whole_window_geometry() {
        use super::super::bevel::sd_rounded_box;

        let check_case = |win: Rectangle<f64, Logical>,
                          glass: &ResolvedGlass,
                          radii: [f64; 4],
                          scale: f64| {
            let frame = material_frame(win, win, glass, scale);
            let slab_half = DVec2::new(frame.slab.size.w / 2., frame.slab.size.h / 2.);
            let slab_center = DVec2::new(
                frame.slab.loc.x + slab_half.x,
                frame.slab.loc.y + slab_half.y,
            );
            let win_half = DVec2::new(win.size.w / 2., win.size.h / 2.);
            let win_center = DVec2::new(win.loc.x + win_half.x, win.loc.y + win_half.y);

            // Pane shift is preserved: the slab center still translates by the rounded offset.
            let expected_shift = DVec2::new(
                (glass.offset_x * scale).round() / scale,
                (glass.offset_y * scale).round() / scale,
            );
            let got_shift = slab_center - win_center;
            assert!(
                    (got_shift - expected_shift).length() < 1e-9,
                    "shift lost for bevel={} off=({}, {}) scale={scale}: got {got_shift}, want {expected_shift}",
                    glass.bevel,
                    glass.offset_x,
                    glass.offset_y
                );

            // Fit window corner radii to the window (as the tile passes `mat_corner_radius`),
            // then to the slab face box (as `slabSurface` does).
            let win_r = fit_radii(radii, win_half);
            let chamfer = f64::from(frame.chamfer);
            let inner_r = fit_radii(win_r, slab_half - DVec2::splat(chamfer));
            let outer_r = inner_r.map(|r| r + chamfer);

            // For bevel > 0, require full coverage (`d <= -1/scale`, i.e. `coverage == 1`)
            // across the entire window rounded box; for bevel == 0, `d <= 0`.
            let max_d = if glass.bevel > 0. { -1. / scale } else { 0. };

            // Check straight-edge midpoints and dense samples along all four corner arcs.
            let mut worst = f64::NEG_INFINITY;
            let mut worst_pt = DVec2::ZERO;
            let mut sample = |p: DVec2| {
                let d = sd_rounded_box(p - slab_center, slab_half, outer_r);
                if d > worst {
                    worst = d;
                    worst_pt = p;
                }
            };

            // Midpoints of the four window edges.
            sample(win_center + DVec2::new(-win_half.x, 0.));
            sample(win_center + DVec2::new(win_half.x, 0.));
            sample(win_center + DVec2::new(0., -win_half.y));
            sample(win_center + DVec2::new(0., win_half.y));

            // All four corners: TL (r[0]), TR (r[1]), BR (r[2]), BL (r[3]).
            let corners = [
                (DVec2::new(-1., -1.), win_r[0]),
                (DVec2::new(1., -1.), win_r[1]),
                (DVec2::new(1., 1.), win_r[2]),
                (DVec2::new(-1., 1.), win_r[3]),
            ];
            for (sign, r) in corners {
                let arc_center = win_center + sign * (win_half - DVec2::splat(r));
                for i in 0..=32 {
                    let a = std::f64::consts::FRAC_PI_2 * f64::from(i) / 32.;
                    let p = arc_center + sign * DVec2::new(a.cos() * r, a.sin() * r);
                    sample(p);
                }
            }

            // Also verify physical pixel centers inside the window's rounded box
            // along a band near each edge.
            let px = 1. / scale;
            let x0 = (win.loc.x * scale).floor() as i64;
            let x1 = ((win.loc.x + win.size.w) * scale).ceil() as i64;
            let y0 = (win.loc.y * scale).floor() as i64;
            let y1 = ((win.loc.y + win.size.h) * scale).ceil() as i64;
            let margin_px = 40i64;
            for iy in y0..y1 {
                let near_y = iy < y0 + margin_px || iy >= y1 - margin_px;
                for ix in x0..x1 {
                    if !near_y && ix >= x0 + margin_px && ix < x1 - margin_px {
                        continue;
                    }
                    let p = DVec2::new((ix as f64 + 0.5) * px, (iy as f64 + 0.5) * px);
                    if sd_rounded_box(p - win_center, win_half, win_r) <= 0. {
                        sample(p);
                    }
                }
            }

            assert!(
                worst <= max_d + 1e-9,
                "window point {worst_pt} outside slab coverage (d={worst:.4} > {max_d:.4}) \
                     for bevel={} off=({}, {}) radii={radii:?} scale={scale} slab={:?}",
                glass.bevel,
                glass.offset_x,
                glass.offset_y,
                frame.slab
            );
        };

        let win = Rectangle::new(Point::new(100., 80.), Size::new(200., 120.));

        // 1. Live prism.kdl case from material-b8f1a9 (bevel 14, offset -4/-8, radius 20).
        let live = ResolvedGlass {
            bevel: 14.,
            offset_x: -4.,
            offset_y: -8.,
            ..ResolvedGlass::default()
        };
        for scale in [1., 1.25, 1.5, 1.75, 2.] {
            check_case(win, &live, [20.; 4], scale);
        }

        // 2. Sweep of bevels, offsets up to bevel (both signs, both axes), corner radii (sharp,
        //    uniform, stadium, asymmetric), and integer + fractional scales.
        let radii_cases: [[f64; 4]; 6] = [
            [0.; 4],
            [8.; 4],
            [20.; 4],
            [60.; 4],
            [0., 20., 0., 20.],
            [20., 0., 12., 4.],
        ];
        let win_frac = Rectangle::new(Point::new(100.4, 80.8), Size::new(180., 110.));
        for bevel in [0., 0.5, 6., 12., 14.] {
            let fracs: &[f64] = if bevel == 0. {
                &[0.]
            } else {
                &[-1., -0.75, -0.5, -0.25, 0., 0.25, 0.5, 0.75, 1.]
            };
            for &fx in fracs {
                for &fy in fracs {
                    let glass = ResolvedGlass {
                        bevel,
                        offset_x: bevel * fx,
                        offset_y: bevel * fy,
                        ..ResolvedGlass::default()
                    };
                    for &radii in &radii_cases {
                        check_case(win, &glass, radii, 1.);
                    }
                    check_case(win_frac, &glass, [20., 0., 12., 4.], 1.25);
                    check_case(win_frac, &glass, [20.; 4], 1.5);
                }
            }
        }
    }

    #[test]
    fn bevel_depth_is_the_shallower_of_bevel_and_thickness() {
        // Default: bevel 12, thickness 20 — the old constant was also 12, so
        // the shipped look is unchanged.
        assert_eq!(bevel_depth(12., 20.), 12.);
        // A bevel deeper than the old constant but shallower than the slab
        // is now honoured; the old code capped it at 12.
        assert_eq!(bevel_depth(15., 20.), 15.);
        // A slab shallower than the bevel now limits it; the old code
        // returned 12 regardless of thickness.
        assert_eq!(bevel_depth(12., 5.), 5.);
        // Both directions collapse to the bevel when it is the shallower.
        assert_eq!(bevel_depth(4., 20.), 4.);
    }

    #[test]
    fn tap_count_follows_the_strongest_multi_tap_effect() {
        // Neutral: the shader's single-tap fast path.
        assert_eq!(tap_count(0., 0.), 1);
        // Below one tap's worth still gets a real average, not one sample.
        assert_eq!(tap_count(0.125, 0.), 2);
        // The prototype shipped `samples 4`; mid strength reproduces it.
        assert_eq!(tap_count(0.5, 0.), 4);
        assert_eq!(tap_count(0., 0.5), 4);
        // Full strength is the old maximum.
        assert_eq!(tap_count(1., 0.), 8);
        // The stronger effect wins.
        assert_eq!(tap_count(0.125, 1.), 8);
    }

    #[test]
    fn glass_signal_inputs_sums_ripples_and_maxes_flash() {
        use niri_config::ImpulseResponse as R;

        use crate::render_helpers::signal::{ImpulseFrame, SignalFrame};

        let mut frame = SignalFrame {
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
        frame.impulses[0] = ImpulseFrame {
            selector: R::Ripple as u8,
            envelope: 0.7,
            progress: 0.1,
            accent: None,
        };
        frame.impulses[1] = ImpulseFrame {
            selector: R::Ripple as u8,
            envelope: 0.6,
            progress: 0.2,
            accent: None,
        };
        frame.impulses[2] = ImpulseFrame {
            selector: R::Flash as u8,
            envelope: 0.4,
            progress: 0.3,
            accent: None,
        };
        frame.impulses[3] = ImpulseFrame {
            selector: R::Flash as u8,
            envelope: 0.8,
            progress: 0.4,
            accent: None,
        };
        let glass = ResolvedGlass::default();
        let g = glass_signal_inputs(&frame, &glass, &niri_config::ResolvedResponse::default());

        assert!(
            (g.activity_add - 0.999).abs() < 1e-6,
            "ripples clamp to [0, 1)"
        );
        assert!(
            (g.chromatic_aberration - 0.4).abs() < 1e-6,
            "0 + 0.5 * max(0.4, 0.8)"
        );
        assert!((g.distortion - 0.2).abs() < 1e-6);
        assert_eq!(g.samples, tap_count(0., 0.4));
        assert!(
            g.impulses.iter().all(|i| i.selector == R::None as u8),
            "consumed slots become none"
        );
    }

    #[test]
    fn glass_signal_inputs_leaves_sweep_alone() {
        use niri_config::ImpulseResponse as R;

        use crate::render_helpers::signal::{ImpulseFrame, SignalFrame};

        let mut frame = SignalFrame {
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
        frame.impulses[0] = ImpulseFrame {
            selector: R::Sweep as u8,
            envelope: 0.5,
            progress: 0.5,
            accent: None,
        };
        let g = glass_signal_inputs(
            &frame,
            &ResolvedGlass::default(),
            &niri_config::ResolvedResponse::default(),
        );

        assert_eq!(g.impulses[0].selector, R::Sweep as u8);
        assert_eq!(g.activity_add, 0.);
        assert_eq!(g.samples, 1);
    }

    #[test]
    fn default_glass_signal_fingerprint_matches_quiet_default_glass() {
        let quiet = GlassSignalInputs::quiet(&ResolvedGlass::default());
        assert_eq!(
            GlassSignalFingerprint::default(),
            GlassSignalFingerprint::quantize(&quiet)
        );
    }

    #[test]
    fn material_frame_aligns_to_physical_pixels() {
        let mut glass = ResolvedGlass::default();
        glass.bevel = 5.3;
        glass.offset_x = 0.;
        glass.offset_y = 0.;
        let win = Rectangle::new(Point::new(0., 0.), Size::new(100., 100.));

        let frame = material_frame(win, win, &glass, 2.);

        // ceil(5.3 * 2) / 2 = 5.5
        assert_eq!(frame.area.loc, Point::new(-5.5, -5.5));
        // The inflation is still snapped up to the physical grid, but the
        // chamfer is the bevel exactly. The old code reused its rounded lip
        // for both, so `lip 5.3` at scale 2 reported a 5.5 chamfer; the band
        // width has no reason to be pixel-aligned.
        assert_eq!(frame.chamfer, 5.3);
    }

    #[test]
    fn material_frame_merges_an_oversized_texture_footprint() {
        let mut glass = ResolvedGlass::default();
        glass.bevel = 6.;
        glass.offset_x = 0.;
        glass.offset_y = 0.;
        let win = Rectangle::new(Point::new(0., 0.), Size::new(200., 100.));
        // CSD shadows: the texture extends 20 px past the window.
        let tex = Rectangle::new(Point::new(-20., -20.), Size::new(240., 140.));

        let frame = material_frame(win, tex, &glass, 1.);

        assert_eq!(frame.area, tex);
        // The slab is smaller than the area here.
        assert_eq!(
            frame.slab_rect,
            [14. / 240., 14. / 140., 212. / 240., 112. / 140.]
        );
    }

    #[test]
    fn signal_uniforms_carry_presence_focus_beam_and_selectors() {
        use niri_config::{FocusResponse, ResolvedResponse};

        use crate::render_helpers::signal::{color_linear, SignalFrame};

        let mut r = ResolvedResponse::default();
        let quiet = SignalUniforms::quiet(&r);
        assert_eq!(quiet.focus, [0., 0., 0., 0.]);
        assert_eq!(quiet.ring, [8., 2.6, 1., 1.], "gap, width, glow, rest");
        assert_eq!(quiet.ring_accent, 1.);
        assert_eq!(quiet.ring_color, color_linear(r.ring_color));
        assert_eq!(quiet.response, [1, 1, 1], "ring, rim-orbit, ring-light");
        assert_eq!(quiet.accent[3], 0.);

        let frame = SignalFrame {
            accent: Some([1., 0.5, 0.]),
            level: 0.,
            breath: 0.,
            swing: 0.,
            blink: 1.,
            impulses: Default::default(),
            presence: 0.25,
            tint_chroma: Some(crate::render_helpers::signal::accent_chroma([1., 0.5, 0.])),
            focus: 1.,
            beam: BeamFrame {
                head: 1234.5,
                env: 0.5,
                decay: 1.,
            },
        };
        let g = glass_signal_inputs(
            &frame,
            &ResolvedGlass::default(),
            &niri_config::ResolvedResponse::default(),
        );
        let u = SignalUniforms::from_frame(&frame, &g, &ResolvedGlass::default(), &r);
        assert_eq!(
            u.accent,
            [1., 0.5, 0., 0.25],
            "straight rgb, presence in alpha"
        );
        assert_eq!(u.focus, [1., 1234.5, 0.5, 1.], "focus, head, env, decay");
        assert_eq!(u.ring, [8., 2.6, 1., 1.]);
        r.ring_rest = 0.;
        assert_eq!(
            SignalUniforms::from_frame(&frame, &g, &ResolvedGlass::default(), &r).ring[3],
            0.
        );
        r.ring_accent = 0.;
        assert_eq!(
            SignalUniforms::from_frame(&frame, &g, &ResolvedGlass::default(), &r).ring_accent,
            0.
        );

        r.focus = FocusResponse::None;
        assert_eq!(
            SignalUniforms::from_frame(&frame, &g, &ResolvedGlass::default(), &r).response[2],
            0
        );

        // All four accent/focus selector combinations reach the shader independently.
        use niri_config::AccentResponse;
        for (accent, focus, want) in [
            (AccentResponse::Ring, FocusResponse::RingLight, [1, 1]),
            (AccentResponse::Ring, FocusResponse::None, [1, 0]),
            (AccentResponse::None, FocusResponse::RingLight, [0, 1]),
            (AccentResponse::None, FocusResponse::None, [0, 0]),
        ] {
            r.accent = accent;
            r.focus = focus;
            let u = SignalUniforms::from_frame(&frame, &g, &ResolvedGlass::default(), &r);
            assert_eq!([u.response[0], u.response[2]], want, "{accent:?} {focus:?}");
        }

        // A response with every field the uniforms read off the default, and a
        // frame with every dynamic value set. Both paths are spelled out field
        // by field, so a new field must say which side it comes from: the
        // active path starts from the quiet one and must not inherit a dynamic
        // value from it.
        let r = ResolvedResponse {
            accent: AccentResponse::None,
            attention: niri_config::AttentionResponse::RingPulse,
            focus: FocusResponse::None,
            attention_softness: 7.,
            attention_width: 9.,
            ring_gap: 3.,
            ring_width: 4.,
            ring_glow: 2.,
            ring_rest: 0.5,
            ring_accent: 0.25,
            ring_color: niri_config::Color::new_unpremul(0.2, 0.4, 0.6, 1.),
            ..ResolvedResponse::default()
        };
        let quiet = SignalUniforms {
            accent: [0.; 4],
            level: 0.,
            breath: 0.,
            attention: [0., 7., 9.],
            attention_light: [0.; 3],
            impulse_env: [0.; 4],
            impulse_prog: [0.; 4],
            impulse_rgb: [[0.; 3]; 4],
            impulse_resp: [0; 4],
            response: [0, 2, 0],
            ring: [3., 4., 2., 0.5],
            focus: [0.; 4],
            ring_color: color_linear(r.ring_color),
            ring_accent: 0.25,
        };
        assert_eq!(SignalUniforms::quiet(&r), quiet);

        let mut frame = frame;
        frame.level = 0.75;
        frame.breath = 0.5;
        frame.swing = 0.125;
        frame.impulses[1] = crate::render_helpers::signal::ImpulseFrame {
            selector: niri_config::ImpulseResponse::Sweep as u8,
            envelope: 0.5,
            progress: 0.25,
            accent: Some([0., 1., 0.]),
        };
        let g = glass_signal_inputs(&frame, &ResolvedGlass::default(), &r);
        let faded = [0.25, 0.125, 0.];
        assert_eq!(
            SignalUniforms::from_frame(&frame, &g, &ResolvedGlass::default(), &r),
            SignalUniforms {
                accent: [1., 0.5, 0., 0.25],
                level: 0.75,
                breath: 0.5,
                attention: [0.125, 7., 9.],
                attention_light: [0.; 3],
                impulse_env: [0., 0.5, 0., 0.],
                impulse_prog: [0., 0.25, 0., 0.],
                impulse_rgb: [faded, [0., 1., 0.], faded, faded],
                impulse_resp: [0, 3, 0, 0],
                response: [0, 2, 0],
                ring: [3., 4., 2., 0.5],
                focus: [1., 1234.5, 0.5, 1.],
                ring_color: color_linear(r.ring_color),
                ring_accent: 0.25,
            },
            "the response's values in both paths, the frame's only in the active one"
        );
    }

    #[test]
    fn inherited_impulse_color_fades_with_presence() {
        use niri_config::{ImpulseResponse as R, ResolvedResponse};

        use crate::render_helpers::signal::{ImpulseFrame, SignalFrame};

        let r = ResolvedResponse::default();
        let mut frame = SignalFrame {
            accent: Some([1., 0.5, 0.]),
            level: 0.,
            breath: 0.,
            swing: 0.,
            blink: 1.,
            impulses: Default::default(),
            presence: 0.5,
            tint_chroma: Some(crate::render_helpers::signal::accent_chroma([1., 0.5, 0.])),
            focus: 0.,
            beam: BeamFrame::REST,
        };
        frame.impulses[0] = ImpulseFrame {
            selector: R::Sweep as u8,
            envelope: 1.,
            progress: 0.2,
            accent: None,
        };
        frame.impulses[1] = ImpulseFrame {
            selector: R::Sweep as u8,
            envelope: 1.,
            progress: 0.2,
            accent: Some([0., 0., 1.]),
        };
        let g = glass_signal_inputs(
            &frame,
            &ResolvedGlass::default(),
            &niri_config::ResolvedResponse::default(),
        );
        let u = SignalUniforms::from_frame(&frame, &g, &ResolvedGlass::default(), &r);
        assert_eq!(
            u.impulse_rgb[0],
            [0.5, 0.25, 0.],
            "inherited window accent scaled by presence"
        );
        assert_eq!(
            u.impulse_rgb[1],
            [0., 0., 1.],
            "explicit impulse color untouched"
        );

        frame.accent = None;
        frame.presence = 0.;
        let g = glass_signal_inputs(
            &frame,
            &ResolvedGlass::default(),
            &niri_config::ResolvedResponse::default(),
        );
        let u = SignalUniforms::from_frame(&frame, &g, &ResolvedGlass::default(), &r);
        assert_eq!(
            u.impulse_rgb[0],
            [1., 1., 1.],
            "no accent falls back to white"
        );
    }

    #[test]
    fn the_neutral_key_light_uploads_exact_white() {
        // The colour multiplies the glint and the highlight, so anything but
        // exactly 1 would shift neutral glass from the build before.
        assert_eq!(key_light_rgb(&ResolvedGlass::default()), [1.; 3]);
        let amber = ResolvedGlass {
            key_light_color: niri_config::Color::from_rgba8_unpremul(0xff, 0x9a, 0x3c, 0x40),
            ..ResolvedGlass::default()
        };
        let [r, g, b] = key_light_rgb(&amber);
        assert!(
            r == 1. && g < 0.4 && b < 0.1,
            "linear amber, alpha ignored: {r} {g} {b}"
        );
    }

    #[test]
    fn the_key_light_upload_scales_with_its_intensity() {
        use niri_config::ResolvedResponse;

        let sun = |key_light_intensity| ResolvedGlass {
            key_light_color: niri_config::Color::from_rgba8_unpremul(0xff, 0xd9, 0xa0, 0xff),
            key_light_intensity,
            ..ResolvedGlass::default()
        };
        let full = key_light_rgb(&sun(1.));
        assert_eq!(key_light_rgb(&sun(2.)), full.map(|v| v * 2.));
        assert_eq!(key_light_rgb(&sun(0.)), [0.; 3], "off is black");

        // An accent gives the key light its hue, never light of its own.
        let response = ResolvedResponse {
            key_light_accent: 1.,
            ..Default::default()
        };
        let frame = accent_frame(Some([0.05, 0.1, 0.5]), 1.);
        let lit = |intensity| glass_signal_inputs(&frame, &sun(intensity), &response).key_light;
        assert_eq!(lit(0.), [0.; 3]);
        assert_eq!(lit(2.), [0.2, 0.4, 2.]);
    }

    #[test]
    fn the_attention_light_ignores_the_key_light_intensity() {
        let r = niri_config::ResolvedResponse::default();
        let at = |key_light_intensity| {
            let glass = ResolvedGlass {
                key_light_intensity,
                ..ResolvedGlass::default()
            };
            attention_uniforms(&attention_frame(1., 0.), &glass, &r).attention_light
        };
        assert_eq!(at(0.), [ATTENTION_BASE; 3]);
        assert_eq!(at(3.), [ATTENTION_BASE; 3]);
    }

    #[test]
    fn the_key_light_takes_the_accents_hue_as_far_as_asked() {
        use niri_config::ResolvedResponse;

        let sun = ResolvedGlass {
            key_light_color: niri_config::Color::from_rgba8_unpremul(0xff, 0xd9, 0xa0, 0xff),
            ..ResolvedGlass::default()
        };
        let configured = key_light_rgb(&sun);
        let at = |glass: &ResolvedGlass, accent, presence, share| {
            let response = ResolvedResponse {
                key_light_accent: share,
                ..Default::default()
            };
            glass_signal_inputs(&accent_frame(accent, presence), glass, &response).key_light
        };
        // A dim blue: the key light takes its hue, never its darkness.
        let blue = Some([0.05, 0.1, 0.5]);

        // Off, absent, or with nothing to take, the upload is the configured
        // colour bit for bit.
        assert_eq!(GlassSignalInputs::quiet(&sun).key_light, configured);
        assert_eq!(at(&sun, blue, 1., 0.), configured, "off");
        assert_eq!(at(&sun, blue, 0., 1.), configured, "accent absent");
        assert_eq!(at(&sun, None, 1., 1.), configured, "no accent");
        assert_eq!(
            at(&sun, Some([0.; 3]), 1., 1.),
            configured,
            "a black accent"
        );
        assert_eq!(
            at(&ResolvedGlass::default(), blue, 1., 0.),
            [1.; 3],
            "the neutral white stays exactly 1"
        );

        // Fully taken: the accent scaled to the key light's strongest channel.
        assert_eq!(at(&sun, blue, 1., 1.), [0.1, 0.2, 1.]);
        // Half way, by the share or by presence alike.
        let half = [0, 1, 2].map(|i| (configured[i] + [0.1, 0.2, 1.][i]) / 2.);
        for mixed in [at(&sun, blue, 1., 0.5), at(&sun, blue, 0.5, 1.)] {
            for i in 0..3 {
                assert!((mixed[i] - half[i]).abs() < 1e-6, "{mixed:?} {half:?}");
            }
        }

        // A dim key light stays dim under the accent.
        let dim = ResolvedGlass {
            key_light_color: niri_config::Color::from_rgba8_unpremul(0xbc, 0xbc, 0xbc, 0xff),
            ..ResolvedGlass::default()
        };
        let strength = key_light_rgb(&dim)[0];
        let lit = at(&dim, blue, 1., 1.);
        assert!(strength < 0.6, "{strength}");
        assert_eq!(lit[2], strength);
        assert!((lit[0] - 0.1 * strength).abs() < 1e-6, "{lit:?}");
    }

    #[test]
    fn a_key_light_that_takes_the_accent_commits_damage() {
        use niri_config::ResolvedResponse;

        let glass = ResolvedGlass::default();
        let at = |presence| {
            let r = ResolvedResponse {
                key_light_accent: 1.,
                ..Default::default()
            };
            let frame = accent_frame(Some([1., 0.133, 0.]), presence);
            GlassSignalFingerprint::quantize(&glass_signal_inputs(&frame, &glass, &r))
        };
        assert_ne!(at(0.), at(1.));
        assert_eq!(at(0.5), at(0.5));
    }

    #[test]
    fn the_key_light_direction_points_at_its_azimuth() {
        assert_eq!(
            key_light_direction(315.),
            [-1., -1.],
            "the neutral azimuth is the exact diagonal the shader normalized before the parameter"
        );
        for (azimuth, want) in [
            (0., [0., -1.]),
            (90., [1., 0.]),
            (180., [0., 1.]),
            (270., [-1., 0.]),
            (360., [0., -1.]),
            (135., [1., 1.]),
        ] {
            let [x, y] = key_light_direction(azimuth);
            assert!(
                (x - want[0]).abs() < 1e-6 && (y - want[1]).abs() < 1e-6,
                "{azimuth}: ({x}, {y})"
            );
        }
    }

    fn attention_frame(level: f32, swing: f32) -> SignalFrame {
        SignalFrame {
            accent: None,
            level,
            breath: 0.,
            swing,
            blink: 1.,
            impulses: Default::default(),
            presence: 0.,
            tint_chroma: None,
            focus: 0.,
            beam: BeamFrame::REST,
        }
    }

    fn attention_uniforms(
        frame: &SignalFrame,
        glass: &ResolvedGlass,
        response: &niri_config::ResolvedResponse,
    ) -> SignalUniforms {
        let g = glass_signal_inputs(frame, glass, response);
        SignalUniforms::from_frame(frame, &g, glass, response)
    }

    #[test]
    fn the_attention_light_is_lit_only_under_rim_orbit() {
        use niri_config::{AttentionResponse, ResolvedResponse};

        let glass = ResolvedGlass::default();
        let frame = attention_frame(1., 0.5);
        let mut r = ResolvedResponse::default();
        for (attention, lit) in [
            (AttentionResponse::RimOrbit, true),
            (AttentionResponse::RingPulse, false),
            (AttentionResponse::None, false),
        ] {
            r.attention = attention;
            let u = attention_uniforms(&frame, &glass, &r);
            assert_eq!(u.attention_light != [0.; 3], lit, "{attention:?}");
        }
        // A window with no signal carries no light.
        r.attention = AttentionResponse::RimOrbit;
        assert_eq!(SignalUniforms::quiet(&r).attention_light, [0.; 3]);
        assert_eq!(
            attention_uniforms(&attention_frame(0., 0.5), &glass, &r).attention_light,
            [0.; 3]
        );
    }

    #[test]
    fn the_attention_light_scales_with_level_intensity_and_blink() {
        let glass = ResolvedGlass::default();
        let r = niri_config::ResolvedResponse::default();
        let gain = |frame: &SignalFrame, r: &niri_config::ResolvedResponse| {
            attention_uniforms(frame, &glass, r).attention_light
        };
        // A white key light at full level and intensity 1: the base gain.
        assert_eq!(gain(&attention_frame(1., 0.), &r), [ATTENTION_BASE; 3]);
        assert_eq!(
            gain(&attention_frame(0.5, 0.), &r),
            [0.5 * ATTENTION_BASE; 3]
        );
        let bright = niri_config::ResolvedResponse {
            attention_intensity: 2.,
            ..r
        };
        assert_eq!(
            gain(&attention_frame(1., 0.), &bright),
            [2. * ATTENTION_BASE; 3]
        );
        let off = niri_config::ResolvedResponse {
            attention_intensity: 0.,
            ..r
        };
        assert_eq!(gain(&attention_frame(1., 0.), &off), [0.; 3]);
        // A flash blinks it: dark on the off half, full on the on half.
        let blinked = SignalFrame {
            blink: 0.,
            ..attention_frame(1., 0.)
        };
        assert_eq!(gain(&blinked, &r), [0.; 3]);
    }

    #[test]
    fn the_attention_light_takes_the_accent_or_the_key_light_colour() {
        use crate::render_helpers::signal::color_linear;

        let r = niri_config::ResolvedResponse::default();
        let amber = niri_config::Color::from_rgba8_unpremul(0xff, 0x9a, 0x3c, 0xff);
        let lantern = ResolvedGlass {
            key_light_color: amber,
            ..ResolvedGlass::default()
        };
        let key = color_linear(amber).map(|v| v * ATTENTION_BASE);
        assert_eq!(
            attention_uniforms(&attention_frame(1., 0.), &lantern, &r).attention_light,
            key
        );
        // A present accent replaces the key light's colour; a fading one mixes.
        let accent = [0.1, 0.6, 1.];
        let with = |presence| SignalFrame {
            accent: Some(accent),
            presence,
            ..attention_frame(1., 0.)
        };
        let full = attention_uniforms(&with(1.), &lantern, &r).attention_light;
        for i in 0..3 {
            assert!(
                (full[i] - accent[i] * ATTENTION_BASE).abs() < 1e-6,
                "{full:?}"
            );
        }
        let half = attention_uniforms(&with(0.5), &lantern, &r).attention_light;
        for i in 0..3 {
            let want = 0.5 * (key[i] + accent[i] * ATTENTION_BASE);
            assert!((half[i] - want).abs() < 1e-6, "{half:?}");
        }
    }

    #[test]
    fn the_attention_light_takes_the_frames_offset_as_it_is() {
        // The frame's offset already carries the travel and any ease
        // (`signal::swing_offset`): the uniform must not scale it again.
        let glass = ResolvedGlass::default();
        let r = niri_config::ResolvedResponse {
            attention_travel: 0.3,
            attention_softness: 64.,
            attention_width: 3.,
            ..Default::default()
        };
        for offset in [-0.15, 0., 0.075, 0.5] {
            let u = attention_uniforms(&attention_frame(1., offset), &glass, &r);
            assert_eq!(u.attention[0], offset, "{u:?}");
            assert_eq!(u.attention[1..], [64., 3.]);
        }
        assert_eq!(SignalUniforms::quiet(&r).attention, [0., 64., 3.]);
    }

    #[test]
    fn the_attention_light_shader_reads_the_same_uniforms() {
        let attention = include_str!("../shaders/material/attention_light.frag");
        let glint = include_str!("../shaders/material/glint.frag");
        let main = include_str!("../shaders/material/main.frag");
        for line in [
            "float rest = arcPosition(f, f.faceCenter + mat_key_light_dir * f.faceHalf, 0.0, P);",
            "vec2 centre = f.faceCenter + arcPoint(f, rest + mat_sig_attention.x * P, 0.0);",
            "float sigma = mat_sig_attention.y;",
            "float width = min(mat_sig_attention.z, max(f.innerDist - f.outerDist, 0.0) / 6.0);",
            "float off = 0.5 * (f.innerDist + f.outerDist);",
            "return mat_sig_attention_light * exp(-dot(d, d) / (2.0 * sigma * sigma)) * band;",
        ] {
            assert!(
                attention.contains(line),
                "attention_light.frag lacks `{line}`"
            );
        }
        assert!(main.contains("emissive += attention_light_light(f);"));
        // The glint keeps the key light's direction and no longer answers a signal.
        assert!(glint.contains("normalize(mat_key_light_dir)), 0.0);"));
        assert!(!glint.contains("mat_sig_light"));
        assert!(!main.contains("mat_sig_light"));
    }

    #[test]
    fn the_glint_and_the_highlight_take_the_key_light_colour() {
        let glint = include_str!("../shaders/material/glint.frag");
        let line = "return mat_key_light_color * (f.fresnel * (0.15 + 0.85 * facing));";
        assert!(glint.contains(line), "glint.frag lacks `{line}`");
        let highlight = include_str!("../shaders/material/edge_highlight.frag");
        let line = "return specular + mat_key_light_color * (mat_edge_highlight * tilt * lobe);";
        assert!(
            highlight.contains(line),
            "edge_highlight.frag lacks `{line}`"
        );
    }

    #[test]
    fn untinted_attenuation_is_the_configured_color_bitwise() {
        use niri_config::ResolvedResponse;

        let orange = Some([1., 0.133, 0.]);
        let tinted = ResolvedResponse {
            accent_tint: 1.,
            ..Default::default()
        };
        for glass in [ResolvedGlass::default(), accepted_glass()] {
            let configured = glass.attenuation_color.to_array_unpremul();
            let cases = [
                (
                    "weight 0",
                    glass_signal_inputs(
                        &accent_frame(orange, 1.),
                        &glass,
                        &ResolvedResponse::default(),
                    ),
                ),
                (
                    "presence 0",
                    glass_signal_inputs(&accent_frame(orange, 0.), &glass, &tinted),
                ),
                (
                    "no accent",
                    glass_signal_inputs(&accent_frame(None, 0.), &glass, &tinted),
                ),
                ("quiet", GlassSignalInputs::quiet(&glass)),
            ];
            for (name, g) in cases {
                assert_eq!(g.attenuation_color, configured, "{name}");
            }
        }
    }

    #[test]
    fn attenuation_tint_weight_is_accent_tint_times_presence() {
        use niri_config::ResolvedResponse;

        use crate::render_helpers::material::tint::accent_tint;
        use crate::render_helpers::signal::accent_chroma;

        let glass = accepted_glass();
        let half = ResolvedResponse {
            accent_tint: 0.5,
            ..Default::default()
        };
        let orange = [1., 0.133, 0.];
        let blue = [0., 0.133, 1.];
        // A frame mid-way through orange → blue, and black → orange.
        for (from, to) in [(orange, blue), ([0.; 3], orange)] {
            for t in [0., 0.5, 1.] {
                let k = [0, 1, 2].map(|i| {
                    accent_chroma(from)[i] + (accent_chroma(to)[i] - accent_chroma(from)[i]) * t
                });
                let mut frame = accent_frame(Some(to), 0.5);
                frame.tint_chroma = Some(k);
                let g = glass_signal_inputs(&frame, &glass, &half);
                let expected = accent_tint(
                    glass.attenuation_color,
                    glass.thickness,
                    glass.attenuation_distance,
                    Some(k),
                    0.25,
                );
                assert_eq!(g.attenuation_color, expected, "t={t}");
            }
        }
    }

    #[test]
    fn a_weight_only_change_changes_the_glass_fingerprint() {
        use niri_config::ResolvedResponse;

        let glass = accepted_glass();
        let frame = accent_frame(Some([1., 0.133, 0.]), 1.);
        let at = |w| {
            let r = ResolvedResponse {
                accent_tint: w,
                ..Default::default()
            };
            GlassSignalFingerprint::quantize(&glass_signal_inputs(&frame, &glass, &r))
        };
        assert_ne!(
            at(0.4),
            at(0.6),
            "a reload that changes only accent-tint commits damage"
        );
        assert_eq!(at(0.4), at(0.4));
    }

    #[test]
    fn the_drawn_area_is_the_resting_area_at_rest_and_the_footprint_in_a_swing() {
        let glass = ResolvedGlass::default();
        let win = Rectangle::new(Point::new(100., 80.), Size::new(400., 300.));
        let tex = Rectangle::new(Point::new(60., 40.), Size::new(480., 380.));
        let frame = material_frame(win, tex, &glass, 1.);
        assert_eq!(drawn_area(&frame, None, glass.thickness, 1.), frame.area);
        let identity = swing_view(ViewPose::identity(DVec2::X, 6.), None);
        assert_eq!(
            drawn_area(&frame, Some(&identity), glass.thickness, 1.),
            frame.area
        );

        let swing = swing_view(peak_pose(), None);
        let drawn = drawn_area(&frame, Some(&swing), glass.thickness, 1.);
        let camera = frame_camera(&frame, &peak_pose());
        let (lo, hi) = footprint(
            &camera,
            bounds(frame.slab),
            bounds(frame.tex),
            glass.thickness,
        );
        assert!(drawn.contains_rect(frame.area), "{drawn:?}");
        assert!(drawn.loc.x <= lo.x && drawn.loc.y <= lo.y);
        assert!(drawn.loc.x + drawn.size.w >= hi.x && drawn.loc.y + drawn.size.h >= hi.y);

        let crop = Rectangle::new(Point::new(0., 0.), Size::new(300., 1000.));
        let cropped = drawn_area(
            &frame,
            Some(&swing_view(peak_pose(), Some(crop))),
            glass.thickness,
            1.,
        );
        assert_eq!(cropped.loc.x, drawn.loc.x.max(-1.));
        assert_eq!(
            cropped.loc.x + cropped.size.w,
            301.,
            "the crop grown by one physical px"
        );
        let away = Rectangle::new(Point::new(5000., 0.), Size::new(10., 10.));
        let gone = drawn_area(
            &frame,
            Some(&swing_view(peak_pose(), Some(away))),
            glass.thickness,
            1.,
        );
        assert!(gone.is_empty(), "{gone:?}");
    }

    #[test]
    fn a_slab_with_no_extent_along_the_swing_carries_no_view() {
        // A zero-width window on a flat slab: no extent along x, so no camera (λ = w / (κE)).
        let glass = ResolvedGlass {
            bevel: 0.,
            offset_x: 0.,
            offset_y: 0.,
            ..Default::default()
        };
        let win = Rectangle::new(Point::new(100., 80.), Size::new(0., 300.));
        let frame = material_frame(win, win, &glass, 1.);
        assert_eq!(frame.slab.size.w, 0., "the case");
        let along_x = ViewPose {
            dir: DVec2::X,
            ..peak_pose()
        };
        assert!(!frame.carries(&along_x));
        assert!(!frame.carries(&ViewPose::identity(DVec2::X, 6.)));
        // Along y the slab has its height.
        assert!(frame.carries(&ViewPose {
            dir: DVec2::Y,
            ..peak_pose()
        }));
        assert!(frame.carries(&peak_pose()));
    }

    #[test]
    fn the_drawn_quad_maps_the_resting_area_at_fractional_scale() {
        let glass = ResolvedGlass::default();
        for scale in [1., 1.25, 1.5, 2.] {
            let win = Rectangle::new(Point::new(100.4, 80.8), Size::new(400., 300.));
            let frame = material_frame(win, win, &glass, scale);
            let drawn = drawn_area(
                &frame,
                Some(&swing_view(peak_pose(), None)),
                glass.thickness,
                scale,
            );
            assert!(drawn.contains_rect(frame.area), "{scale}: {drawn:?}");
            for v in [drawn.loc.x, drawn.loc.y, drawn.size.w, drawn.size.h] {
                assert!(
                    ((v * scale) - (v * scale).round()).abs() < 1e-9,
                    "{scale}: {drawn:?}"
                );
            }
            let q = view_quad(frame.area, drawn, scale);
            let s = Scale::from(scale);
            let a: Rectangle<i32, Physical> = frame.area.to_physical_precise_round(s);
            let d: Rectangle<i32, Physical> = drawn.to_physical_precise_round(s);
            // The drawn quad's UV at the area's physical corners is the area's UV 0 and 1.
            for (corner, want) in [(a.loc, 0.), (a.loc + a.size.to_point(), 1.)] {
                let u = f64::from(corner.x - d.loc.x) / f64::from(d.size.w);
                let got = f64::from(q[0]) + u * f64::from(q[2]);
                assert!((got - want).abs() < 1e-6, "{scale}: x {got} vs {want}");
                let v = f64::from(corner.y - d.loc.y) / f64::from(d.size.h);
                let got = f64::from(q[1]) + v * f64::from(q[3]);
                assert!((got - want).abs() < 1e-6, "{scale}: y {got} vs {want}");
            }
            assert_eq!(view_quad(frame.area, frame.area, scale), [0., 0., 1., 1.]);
        }
    }

    #[test]
    fn the_view_joins_the_fingerprint() {
        let background_id = Id::new();
        let backdrop_id = Id::new();
        let at_rest = fingerprint(1, 1, &background_id, &backdrop_id);
        assert_eq!(at_rest.view, None);
        let swinging = InputFingerprint {
            view: Some(swing_view(peak_pose(), None)),
            ..at_rest.clone()
        };
        assert_ne!(at_rest, swinging);
    }
}
