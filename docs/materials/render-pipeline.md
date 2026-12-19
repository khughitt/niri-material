# Material render pipeline

Type: guide; document types 1. What runs in what order when a glass window is
drawn, what each stage samples, and which parameter acts at which stage. Read
this before touching
`src/render_helpers/material/mod.rs`, `src/render_helpers/material/optics/`,
`src/render_helpers/shaders/material/prelude.frag`,
`src/render_helpers/shaders/material/main.frag`, and one shader file per optic,
or the postprocess and effect-buffer code; it is the frame the other material
references assume. What each stage computes is in
[glass-optics.md](glass-optics.md), the same order as data in
[pipeline-schema.md](pipeline-schema.md), the parameters in
[material-config.md](material-config.md), and the recipe for a new stage in
[adding-an-optic.md](adding-an-optic.md).

Sources: `src/niri.rs` (`fill_xray_elements`, `update_xray_render_elements`),
`src/render_helpers/effect_buffer.rs`, `src/render_helpers/blur.rs`,
`src/layout/tile.rs` (`Tile::render_inner`, `resolve_material`),
`src/render_helpers/material/mod.rs`, `src/render_helpers/material/optics/`,
`src/render_helpers/shaders/material/prelude.frag`,
`src/render_helpers/shaders/material/main.frag`, and one shader file per optic,
`src/render_helpers/background_effect.rs`, `src/render_helpers/xray.rs`,
`src/render_helpers/framebuffer_effect.rs`,
`src/render_helpers/shaders/postprocess.frag`.

## 1. The frame, top down

Render element lists are front to back: the first element pushed is the
topmost. Per output, per frame:

1. **Backdrop buffers are filled** (`niri.rs`). Each output owns an `Xray`
   with two `EffectBuffer`s per render target (output, screencast, capture):
   `background`, the Background layer surfaces as they appear inside a
   workspace, and `backdrop`, the same layer drawn as the overview backdrop.
   Both receive the global `blur { passes; offset }` as their blur options.
2. **Each `EffectBuffer` renders lazily** (`effect_buffer.rs`): its elements
   into a full-output offscreen (the *sharp* texture); when the materials' `source` chain holds noise layers, a cached grain pass
   applying them in order over that texture, each on its seed slot (`grain.rs`,
   `grain.frag`), shared by every consumer below; on request, a
   dual-Kawase blur of that texture (`blur_down.frag` / `blur_up.frag`,
   `blur.rs`), cached until the source or the blur options change; on
   request, a downsample pyramid of either texture for roughness.
3. **Tiles render** (`Tile::render_inner`). Push order, top to bottom:
   popups; the window body (material element, resize element, or the plain
   clipped window); the fullscreen backdrop; the border; the focus ring; the
   shadow; the window's `background-effect` elements. During a rigid-tilt swing the material element's geometry is its footprint (the section *Under a swing*); the other elements keep theirs.
4. **Below the tiles**: Bottom and Background layer surfaces per workspace,
   the workspace background color, the workspace shadows, then the output
   backdrop.

Layer surfaces (any layer) with a `surface-remap` rule draw through
`surface_remap.frag` instead of the default texture program: their own
pixels, before compositing. It is not a material stage and changes no pass
order above; background effects behind the layer are unchanged.
[shell-remap.md](shell-remap.md) describes the remap.

Three elements carry effects, each drawn by a different program:

| Element | Program | What it draws |
| --- | --- | --- |
| Material element | The material program of the material's chain shape (`material_source` in `shaders/material_programs.rs`; [programs per chain shape](#programs-per-chain-shape)) | The window body composed over the glass slab. Everything in section 2. |
| Background-effect element | `postprocess_and_clip` (`clipped_surface.frag` + `postprocess.frag`) | The sampled backdrop behind the window, with `blur { noise; saturation }` or the window rule's `background-effect` overrides, drawn *under* the window body. |
| Surface remap element | `surface_remap.frag` (+ `common.frag`) | A layer surface's pixels with its surface family moved to the glass face and the held hue ([shell-remap.md](shell-remap.md#oklab-remap)). |

Prism's terminal window rule writes
`background-effect { blur false; noise 0; saturation 1 }`, so for Prism-managed windows the second element is
inert and every visible effect comes from the material element.

## 2. The material element

`resolve_material` (`tile.rs`) resolves the window rule's material when the
config or the window's rules change (`refresh_material`), settles the `backdrop-blur && !blur.off` source gate, and attaches the
selected response block. The noise and saturation optics own their
inherit-or-neutral rules and read the effective gate and global `blur` block
through `OpticFrame`.

The window body (the client surfaces, corner clipped, or the resize
crossfade) is first rendered into the tile's offscreen. The material element
then binds five textures: that offscreen (`niri_tex_win`), and a low and
high prefilter level of both the background and the backdrop buffer.
`render_prefiltered` picks the sharp or blurred source from the gate above,
then `roughness * clamp(ior * 2 - 2, 0, 1)` picks the pyramid levels and the
mix between them. Roughness zero binds level zero twice and samples once.

Uniforms carry the slab frame, the corner radius, the jelly state, the
signal state, and every glass parameter.

The program assembles the shared GLSL, the prelude, the noise core, the public
`OPTICS`, the internal `FIXED_STAGES` and `main.frag`. The two registries live
in `src/render_helpers/material/optics/mod.rs`. Fixed stages declare and bind
their own static uniforms. The public optics continue to upload their values
through `Optic::values` using shared logical time. Each optic's `next_change` returns
a logical deadline; the registry suppresses it while input is idle and maps
the earliest one to real time when active. Aurora uniforms hold through idle
client or backdrop damage and resume from the held phase. Attention keeps its
separate absolute-clock deadline and resume behavior.

The focus beam is one run on the animation loop — the head's lap plus its
tail, `(perimeter + tail) / ring-beam-speed` long, or `ring-beam-decay /
ring-beam-speed` when the decay darkens the comet first, ended by the frame
whose geometry sees the tail clear or the comet dark — reported through `are_animations_ongoing`
while the band is in view; it has no bucket clock and no deadline. The
`ring-beam-noise` wander on the head's brightness is computed per frame
inside that run and adds no clock of its own: it multiplies the head
amplitude the run already sends, and is exactly absent once the head's lap
is over. It is not
a layout transition: `are_transitions_ongoing`, which also gates the
pointer-focus refresh in `Niri::refresh_pointer_contents`, does not report it. Settled
focus reports no deadline and a constant fingerprint. Sustained attention motion keeps its bucket deadline
(`Tile::tick_deadline`) while the band is in view.

## 3. Inside the material shader, per fragment

After the opaque-window early return, the geometry builds one `Frag` for
the fragment. It carries the position, texture and seed coordinates, slab
geometry and structural normal. The normal stages update its perturbed
normal for the taps and lights. `setFragOptics` fills in its structural
cosine, Fresnel and body transmittance inside the transmit chain, just
before `tint` or after the chain's last stage when it has no `tint`; they
are zero until then, so `normal`, the taps and the transmit stages before
`tint` must not read them.
During a tilt it also carries the view direction, ray, seed glide and wall
hit. The rest program omits the view fields. `main.frag` calls the fixed
stages below in order, calls the two generated chains (`chain_transmit`,
`chain_film`) where the table places them, and applies coverage and
compositing. Rows 3a, 3b and 4 are the transmit chain in its default order;
a material's `transmit` block gives its own
([colour chains](#colour-chains)).

| # | Stage | Samples | Parameters |
| --- | --- | --- | --- |
| 0 | **Window sample.** Read the offscreen inside the window rect. An opaque pixel returns immediately, untouched. | `niri_tex_win` | — |
| 1 | **Slab geometry** (`slabSurface`). Signed distance to the slab silhouette gives anti-aliased coverage. The bevel is a height field between two boundaries, the fixed silhouette and the face that trails the jelly shear and resize: `u = innerDist / (innerDist - outerDist)` runs from 0 at the face edge to 1 at the silhouette on every side, the local height is `thickness - R * f(u)` with `R = min(bevel, thickness)` and `f(u) = 1 - (1 - u^k)^(1/k)`, and the structural normal comes from that height field, its slope capped at 20. `k = 1` is a planar chamfer. | — | `bevel`, `bevel-profile`, `offset-x`, `offset-y`, `thickness`, window corner radius, `jelly-flex` (through the move and resize residuals) |
| 2 | **Normal perturbation.** Fractal simplex noise on element position bends the normal; then, while a spring runs, two-octave simplex ripple scaled by jelly activity. | — | `distortion`, `distortion scale=`, `jelly-ripple` |
| 3 | **Refraction taps** (`tap`). Refract the orthographic ray at the perturbed normal, lifted to `n.z >= 0.05`, with `ior`, follow it to the backdrop plane under the local height (`L = h / max(-t.z, 0.25)`), and sample the composed background there, in linear light. Composition per tap: background buffer over the workspace color, over the backdrop buffer over the backdrop color; outside the workspace rect, the backdrop alone. One tap when both smear controls are zero; otherwise up to eight jittered taps, per channel under aberration. | `niri_tex_bg[_high]`, `niri_tex_backdrop[_high]` | `ior`, `thickness`, `bevel`, `bevel-profile`, `backdrop-blur`, `roughness`, `anisotropic-blur`, `chromatic-aberration` |
| 3a | **Transmit chain: saturation** (`saturation_colour`). Encode the linear carrier, apply `mix(luma(encoded), encoded, saturation)`, then decode. Neutral returns before conversion. | — | `saturation`; neutral 1 |
| 3b | **Transmit chain: noise** (`noise_colour_layer`). Each run of adjacent noise stages encodes the carrier once, adds each white or fine layer's grain in encoding or moves a lightness layer's Oklab lightness (re-encoding only when another layer of the run follows), then returns linear light. Grain stays screen-seeded per seed slot; above `scale=` 1 it is a normalised value-noise lattice of that cell size. Lightness keeps its gamut clamp. | — | `noise`, `noise type=`, `noise scale=`, `noise slot=`; neutral 0 |
| 4 | **Transmit chain: tint** (`tint_colour`), Beer-Lambert attenuation. `attenuation-color ^ (L / attenuation-distance)`, where `L` is the structural ray's path under the local height: the face's path is `thickness`; the bevel thins toward the silhouette. After the chain, transmitted light is scaled by `1 - F` (Schlick, stage 6). | — | `attenuation-color`, `attenuation-distance`, `thickness`, `ior`, `bevel`, `bevel-profile`, response `accent-tint` (tints `attenuation-color` on the CPU before upload) |
| 5 | **Within: ring and aurora.** The ring beam lands through the light-path index at 20 % of thickness, measured from the face edge (`ring-gap` inward from where the flat face begins, from the face geometry in `Frag`); its brightness along the band is an arc-length comet — a Gaussian head at `arcPosition`, whose amplitude carries the `ring-beam-noise` wander, a tail behind it, both darkened together over `ring-beam-decay` px — over a resting glow scaled by `ring-rest`; edge spill on the bevel, fading from the face edge to the silhouette along `u`. Aurora lands the same way. Each contributes `att ^ 0.2`. The ring has no face mask; roughness scatters its Gaussian core and halo with integral conservation. | — | `light-ior`, `roughness`, `ring-gap`, `ring-width`, `ring-color`, `ring-beam-speed`, `ring-beam-noise`, `ring-beam-noise-hz`, `ring-beam-decay`, `ring-glow`, `ring-rest`, `ring-accent`, response `focus` / `accent` / `attention`, `aurora`, `aurora drift-hz`, `aurora color` (optic `aurora`; neutral 0) |
| 6 | **Fresnel glint.** Schlick from `ior` on the structural normal, in the key light's colour at its intensity and weighted toward its direction; no signal moves it, and the response `key-light-accent` turns its colour toward the signal accent's hue for the glint and the highlight alike. Additive. Then the `reflection` optic adds the five-tap edge-averaged scene just beyond the silhouette on the bevel — untinted under `F` plus a `u^2` piped edge-light term tinted by `attenuation-color` over `(1 - u) * bevel / attenuation-distance` — then the `edge-highlight` optic adds a GGX key-light lobe on the bevel, in the same colour and direction; `iridescence` then hues all of it from the view angle. Specular hooks take the accumulated light and the fragment's `Frag`. | `niri_tex_bg[_high]`, `niri_tex_backdrop[_high]` (reflection) | `key-light-color`, `key-light-intensity`, `key-light-azimuth`, `ior`, `thickness`, `bevel`, `bevel-profile`, `attenuation-color`, `attenuation-distance`, `reflection` (optic `reflection`; neutral 0), `edge-highlight` (optic `edge-highlight`; neutral 0), `iridescence` (optic `iridescence`; neutral 0), response `accent-tint` (through `attenuation-color`, in the reflection's piped term), response `key-light-accent` (turns `key-light-color` toward the accent on the CPU before upload) |
| 7 | **Emissive: sweeps, then the attention light.** A diagonal Gaussian sweep per impulse whose response is `sweep`, coloured by the impulse's own accent or, without one, the signal accent scaled by presence. The other impulse responses act earlier: `ripple` adds to the jelly activity of step 2, `flash` raises aberration and distortion for steps 2 and 3. Under `attention "rim-orbit"` a signal then adds the attention light: `mat_sig_attention_light * exp(-d² / (2 σ²))`, where `d` is the distance from the nearest point of the face to the light's centre and `σ` is `attention-softness`; under `attention-width` it is multiplied by a second Gaussian of the distance from the rim's middle line, `(innerDist + outerDist) / 2`, with radius `min(attention-width, rim width / 6)`. The centre is `arcPoint(rest + offset * P)` on the face edge: `rest` is the `arcPosition` of the key light's direction scaled by the face's half extents, `P` the face's perimeter, and `offset` the signal's sway times `attention-travel / 2`, eased over `animations { material-signal }` whenever the swing changes (`swing_offset`, `eased_swing_offset`). The colour is `key-light-color` without `key-light-intensity`, mixed to the accent by its presence, times `0.5 * attention-intensity * level` and the flash's blink, all on the CPU (`SignalUniforms::from_frame`). Both additive. | — | response `ping` / `done` / `error`, `attention`, `attention-rate`, `attention-travel`, `attention-intensity`, `attention-softness`, `attention-width`, signal accent, `key-light-color`, `key-light-azimuth` |
| 8 | **Encode.** `glass = linearToSrgb((1 - F) * transmitted + within + specular + emissive)`, where `transmitted` is the transmit chain's result (`sampled * att` when it ends in `tint`). | — | — |
| 9 | **Film chain** (`chain_film`, `noise_colour_film`). The `film` block's noise layers, in the order written, on the encoded glass: over transmitted light, ring, aurora, glint, reflection, edge highlight, sweeps and the attention light, before coverage. The formulas and seeds of 3b act in encoding. | — | `noise`, `noise type=`, `noise scale=`, `noise slot=`; neutral 0 |
| 10 | **Coverage.** Multiply by the slab coverage from step 1; the result is premultiplied. | — | — |
| 11 | **Composite.** `out = win + (1 - win.a) * glass`, then `* niri_alpha` (window-rule opacity, applied exactly once). | — | window-rule `opacity` |

Stages 2 to 7 operate on the normal, sampled backdrop, or additive light;
they never read window pixels. An optic enters through one of three hooks:
`colour` (a chain stage), `light` (interior light) or `specular`; see
[adding-an-optic.md](adding-an-optic.md).

### Colour chains

`saturation`, `noise` and `tint` are colour stages: a material's `source`,
`transmit` and `film` blocks say which of them run and in which order
([material-config.md](material-config.md)). `niri-config` resolves the
blocks to `Chains` (`material/chains.rs`), the one statement of colour
order: the shader text, the uniform values, the source grain pass, the
shell remap's check and the schema's `chains` all read it.

- `transmit` runs between the taps and the lights, on linear light. The
  generated `chain_transmit` calls each stage's `<name>_colour` function in
  order. Adjacent noise stages share one encode and decode; a stage between
  them splits the run. The slot-0 layer at scale 1 or less, while the
  material's other layers are at amount 0, its `source` layers included
  (`mat_noise_source`), takes the single-layer body (`noise_colour_lone`):
  the driver compiles the layered arithmetic differently by one code, and
  both pictures are pinned.
- `film` runs after the encode, on encoded sRGB (`chain_film`).
- `source` does not run in the material program. Its noise layers are the
  output's grain pass (step 2 of section 1), one setting every material
  agrees on.

Noise seeds have two namespaces of four slots: `source` alone, and
`transmit` with `film`. A layer's slot, not its place in a chain, picks its
pattern.

### Programs per chain shape

A material's *shape* is its `transmit` and `film` stage kinds in order,
with each noise layer's slot; values, and the `source` chain, are not part
of it. `material_programs.rs` generates one program text per shape and
variant (rest, and view under `#define MATERIAL_VIEW`): the common code,
the prelude, the optics the shape uses, the fixed stages, the two generated
chain functions, then `main.frag`. A program declares only the uniforms its
text reads, and the element uploads exactly those. Materials of equal shape
share programs.

Each GL context keeps a cache (`MaterialPrograms`): the programs its current
configuration needs, and up to 32 others, least recently needed first out.
A configuration needs the rest program of each of its shapes, and every
shape's view variant where one of its materials can swing: one with a
non-zero `view-tilt` in any of its responses. A swing is snapshotted on its
tile and outlives a rule's swap to another material, so any shape can come
to draw one. A tile is handed the view variant only while the configuration
needs it, never one kept from an earlier configuration, so what a swing
draws does not depend on what the cache holds. An element holds its program
for as long as it lives;
a program leaves GL when the cache and every element have let it go, through
the context's retire queue.

Programs are prepared before the configuration that needs them applies, so
no draw compiles one. Preparing has three steps (`MaterialCompiler`):
*issue* makes the compile and link calls and reads no status, *is complete*
asks the driver whether it is done (`GL_KHR_parallel_shader_compile`), and
*finish* reads the link status and the uniform locations.

- **Start-up and a new render context** issue every program, then finish
  each, waiting for the driver. Nothing can draw before that.
- **A reload that needs no new program** applies in the same call. A change
  of values only is one: it compiles nothing.
- **A reload that brings a new shape** issues its programs and, where the
  driver compiles on its own threads (Winit and Tty set
  `glMaxShaderCompilerThreadsKHR`), is *held*: the running configuration and
  its programs keep drawing while a timer polls. Once the driver is done the
  programs are finished, one per event-loop pass, and the candidate applies
  whole. So every change in such a reload, not only the chain, shows late
  the first time a shape is used. A newer reload replaces a held one and
  takes over the programs both need; a failed parse cancels it. A reload
  still compiling after 10 s is finished in place.
- **Where the driver has no compiler threads**, or the context did not turn
  them on (the headless backend), the reload applies in the same call:
  such a context is never asked for completion, and the finish waits for
  whatever the issuing calls left undone.

A legal shape the driver fails to compile rejects the reload at its finish,
as a parse error does: the running configuration and its programs stay, and
the candidate's programs are let go. The log names the shape, the variant,
the driver's error and the candidate's materials of that shape.

The reload announces its outcome on the IPC event stream (`ConfigLoaded`)
when it is known: in its own call where it applies or is refused there, and
for a held candidate when it applies or its program fails, never while the
running configuration is still in force. A candidate that a newer reload
replaced is not announced; the newer one is. At start-up there is no configuration
to keep: the failure is logged, no material program is published, and every
material's tiles draw without glass. A later reload that still contains the
shape compiles it again and is rejected.

Each program has a second link compiled with `DEBUG_FLAGS`, issued with the
first. Its status is read when debug flags first draw with the program, not
when the program is prepared. A debug link that fails then is logged once,
and the program draws with its normal link.

## Under a swing (the rigid tilt)

While a swing runs (`view-tilt`),
the element binds its shape's view variant, the same text
compiled with `#define MATERIAL_VIEW` (`MaterialVariant::View`). A swing
that outlives a reload to a configuration without that variant ends at
rest. The variant's `mat_view_on` is 1, and the shader takes
one branch before stage 0:

1. The drawn quad is the swing's footprint; `mat_view_quad` maps it back to
   the resting area's UV.
2. The camera ray through the pixel, turned into the slab's frame, meets the
   window plane at `h₀`; the window texture (stage 0) is sampled there, up to
   the near clip.
3. A ray whose `h₀` lies on the flat face hits the glass there, and the
   shortcut shades at `h₀`; it traces only within 4 physical px of the face
   plane's cross-section, for the outline coverage. A ray that provably
   misses the solid is a sure miss: coverage 0, no trace. Every other ray is
   traced through the resting slab as a convex solid (golden-section and
   bisection per quadrant piece). The hit is a top hit, shaded by stages 1–11 at the
   hit point, or a wall hit below the rim, shaded with the wall's normal,
   Fresnel and, while the beam runs, its spill. Whether the ray reaches the
   wall is decided with the quadrant of the piece that contains the rim
   depth (the earlier piece on a boundary), not the entry piece's, so a ray
   entering through a seam below the rim between unequal corner radii is a
   wall hit.
4. Every backdrop sample (stage 3's taps, stage 6's reflection) projects
   its exit point back to the screen. The Fresnel cosine, the iridescence
   angle and the highlight's half-vector use the slab-local view direction.
   The seed is the hit rounded to whole pixels: tap jitter and grain at
   `scale=` 1 or below sit on whole pixels, while grain above `scale=` 1
   adds the fractional remainder back and so glides with the hit.
   Grain seeds from `gl_FragCoord`, so in an offscreen path (the alpha
   path's view crop, the close snapshot) it moves with the offscreen origin,
   as it does at rest; comparisons across such paths run with grain off.
5. Coverage (stage 10) is the outline coverage (the signed screen distance
   to the traced solid's outline) on misses, walls and face hits near the
   outline. A face hit farther out keeps the resting slab's coverage, which
   is 1 there.

The swing runs on the unadjusted clock: `animations.slowdown` does not
stretch it, as it does the ring beam. A slab with no extent along the swing
direction cannot take a swing and renders at rest.

At rest the element binds the rest program, which declares no view uniform
and omits the view fields and view-only code guarded by `MATERIAL_VIEW`. A single program with the
branch behind one uniform test cost about 13 % per material draw at rest.

## 4. What the order settles

- **Blur is upstream of everything.** `backdrop-blur` chooses the image the
  glass refracts; `roughness` prefilters that image. Neither is a pass over
  the glass. A frosted look is a refraction of a blurred backdrop, not a
  blur of a refraction.
- **The transmit chain acts on the transmitted backdrop.** It runs
  once after the averaged taps, in the order the material writes. Stages
  before `tint` are attenuated with the backdrop; the bevel can still
  transmit grain, since its path thins toward the silhouette (to zero where
  `bevel >= thickness`), so it is attenuated less than on the face. Glint,
  reflection, edge highlight, ring, aurora, sweeps and the attention light are added afterward, so
  the transmit chain does not grain or desaturate their light. Grain remains screen-seeded; it does not refract with the image.
  No bevel mask is applied to noise. Neutral stages return before conversion;
  signed white/fine grain retains the transfer helpers' signed linear branch.
- **Interior light is evaluated within the slab.** Ring and aurora use the
  perturbed normal at refracted landing points, a fixed remaining path of
  `0.2 * thickness`, and one `att ^ 0.2` factor. The ring may show through
  translucent face pixels; opaque pixels still bypass the shader.
- **Distortion and ripple never reach the window.** They perturb the normal
  before the taps, so a flat opaque terminal shows them only through its
  transparency and in the slab band outside it.
- **Opaque pixels bypass the whole shader.** Every effect is visible only
  through window transparency and in the band the slab extends past the
  window. A window with `opacity 1` and an opaque surface shows glass only
  on its bevel.
- **Noise has three chains.** A noise layer grains before
  the blur (`source`, one setting per output, grained into each backdrop
  buffer; every glass window and the
  blurred background-effect element see it), on the transmitted backdrop
  (`transmit`), or over the finished glass (`film`, including its additive light,
  on glass coverage). Blur and roughness soften source grain.
  `postprocess.frag`'s `blur { noise }` remains the window element's own grain.
  A design that changes noise must name its chain. A material writes up to four
  noise layers across the three, each with its own `scale=` and seed slot.
- **Colour order belongs to the material.** Nothing outside `Chains` may
  assume saturation, noise and tint run in a fixed order, or that all three
  run. A design that depends on an order must check the resolved chain, as
  the shell remap does ([shell-remap.md](shell-remap.md#face-effects)).


## 5. Parameter to stage, with Prism names

| Native | Prism key | Stage |
| --- | --- | --- |
| `bevel` | `glass.paneLip` (+ max pane shift) | 1, 3, 4, 6 |
| `bevel-profile` | `glass.bevelProfile` | 1, 3, 4, 6 |
| `offset-x` / `offset-y` | `glass.paneShiftX` / `glass.paneShiftY` | 1 |
| `thickness` | `glass.thickness` | 1, 3, 4, 5, 6 |
| `jelly-flex` | `glass.jellyFlex` | 1 |
| `jelly-ripple` | `glass.jellyRipple` | 2 |
| `distortion`, `scale=` | `glass.distortion`, `glass.distortionScale` | 2 |
| `ior` | `glass.ior` | 3, 4, 5, 6 |
| `backdrop-blur` | `glass.backdropBlur` | source selection before 3 |
| `roughness` | `glass.roughness` | source selection before 3; 5 scattering; 6 highlight width |
| `anisotropic-blur` | `glass.anisotropicBlur` | 3 |
| `chromatic-aberration` | `glass.chromaticAberration` | 3, 5 |
| `reflection` | `glass.reflection` | 6 |
| `edge-highlight` | `glass.edgeHighlight` | 6 |
| `iridescence` | `glass.iridescence` | 6 |
| `aurora`, `drift-hz`, `color` × 2 | `glass.aurora`, `glass.auroraDriftHz`, `glass.auroraColorA`, `glass.auroraColorB` | 5 |
| `attenuation-color` | `glass.attenuationColor` | 4, 6 |
| `attenuation-distance` | `glass.attenuationDistance` | 4, 6 |
| response `accent-tint` | `glass.accentTint` | 4, 6 |
| `light-ior` | `glass.lightIor` | 5 |
| `key-light-color`, `key-light-intensity`, `key-light-azimuth`, response `key-light-accent` | `glass.keyLight.color` (a choice of white, warm sun, lantern and familiar: three colours, and under familiar `key-light-accent 1` over the warm sun), `glass.keyLight.intensity` (written as 0 while `glass.keyLight.enabled` is off), `glass.keyLight.azimuth` | 6, 7 |
| response `attention-rate`, `attention-travel`, `attention-intensity`, `attention-softness`, `attention-width` | `glass.attention.rate`, `glass.attention.travel`, `glass.attention.intensity`, `glass.attention.softness`, `glass.attention.width` | 7 |
| `ring-gap`, `ring-width`, `ring-color`, `ring-beam-speed`, `ring-beam-noise`, `ring-beam-noise-hz`, `ring-beam-decay`, `ring-glow`, `ring-rest`, `ring-accent` | `glass.ring.gap`, `glass.ring.width`, `glass.ring.color`, `glass.ring.beamSpeed`, `glass.ring.beamNoise`, `glass.ring.beamNoiseHz`, `glass.ring.decay`, `glass.ring.glow`, `glass.ring.rest`, `glass.ring.accent` | 5 |
| `saturation` | `glass.saturation` | 3a |
| `noise`, `type=`, `scale=` | `glass.noise`, `glass.noiseType`, `glass.noiseScale` | source grain pass / 3b / 9, by the chain it is written in |
| `noise` `slot=` | (none; Prism writes slot 0) | source grain pass / 3b / 9 |
| `source`, `transmit`, `film` blocks | `glass.chain` | chain membership and order |
| response `view-tilt`, `view-tilt-settle`, `view-distance` | (none) | View branch (*Under a swing*) |

Prism does not yet expose the `view-tilt`, `view-tilt-settle` and
`view-distance` responses: it writes none of them, so Prism-managed glass
runs without a swing.

Prism's `glass.inactive.*` keys write the same native parameters into the
unfocused material definition; `glass.focusSplit` decides whether that
second definition exists.

## 6. The schema file

The structure above is also data: `resources/materials/pipeline.json`,
generated from `niri-config/src/material/pipeline.rs` and pinned by tests to
the parameters, the response block and the hook calls in each shader program.
Prism vendors it to validate its device rack.
[pipeline-schema.md](pipeline-schema.md) describes its fields, invariants and
regeneration.

## Related references

- [glass-optics.md](glass-optics.md): what stages 1 to 9 compute, including
  the compositing contract, the bevel, the accent tint of step 4 and the
  noise chains.
- [pipeline-schema.md](pipeline-schema.md): the sites, stages and
  interactions as data.
- [material-config.md](material-config.md): every parameter, its range,
  default and inheritance.
- [signals.md](signals.md): the signal inputs to steps 5 to 7 and when they
  cost redraws.
- [motion.md](motion.md): the ring beam, the jelly and the rigid tilt.
- [shell-remap.md](shell-remap.md): the surface remap of layer surfaces.
- [adding-an-optic.md](adding-an-optic.md): the hook signatures and the
  recipe for a new stage.
- [performance.md](performance.md): what each stage above costs, and when it
  runs.
