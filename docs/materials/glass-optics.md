# Glass optics

Type: guide; document types 1. What the glass shader computes at a fragment:
the slab and its ray model, the bevel profile, Fresnel transmission, the
reflection and edge-highlight optics and the specular hook they implement,
the accent tint, noise placement and layers, and the cap on the ring's light
shift. Each rule is stated as `prelude.frag`, `main.frag`, the optic programs
under `src/render_helpers/shaders/material/` and their Rust mirrors implement
it, with the tests that guard it. The pass order is in
[render-pipeline.md](render-pipeline.md), each parameter's range and default
in [material-config.md](material-config.md), the stage table in
[pipeline-schema.md](pipeline-schema.md), and the recipe for a new optic in
[adding-an-optic.md](adding-an-optic.md).

Coordinates are element-local logical px, y down, +z toward the viewer.

## Slab and ray model

The glass is a slab behind the window. `material_frame` inflates the window
rect uniformly on every side by the larger of `bevel - max(|offset-x|,
|offset-y|)` and the corner-and-AA coverage minimum (`coverage_inflate` in
`frame.rs`, which keeps every point of the window geometry at signed distance
`<= -1/scale` inside the silhouette for `bevel > 0`, corners included, and is 0
when `bevel` is 0), rounded up to physical pixels, then slides it by the
rounded `(offset-x, offset-y)`: that is the silhouette, which stays fixed. The
face is the silhouette narrowed by the chamfer on every side; it trails the
jelly, moved by `mat_jelly_move` and resized by `mat_jelly_resize`. The chamfer
is `bevel`, limited to half the slab's smaller side less 1 px, so a window too
small for the band renders as all face. The window's corner radii are refitted
to the face box by one proportional reduction (`fitRadii`), and the
silhouette's radii are the face's plus the chamfer. Coverage falls from 1 to 0
over one physical pixel inside the silhouette.

The glass is a height field over the backdrop plane. The orthographic view
ray, refracted at a normal `n` with `1 / ior`, is `t`; it meets the backdrop
plane under local height `h` after

```text
L = h / max(-t.z, 0.25)          (rayPath)
```

- **Refraction.** Each tap moves its sample by `t.xy * L` (`tap`), with its
  own normal (perturbed by distortion and jelly ripple, then lifted by
  `liftTapNormal` to `n.z >= 0.05`, so no tap ray points upward), its own
  index (chromatic aberration) and its own height (anisotropic blur scales
  `h` per tap).
- **Attenuation.** Beer-Lambert takes `L` from the structural normal at
  `ior`: `attenuation-color` (clamped to [0.001, 1]) raised to
  `L / attenuation-distance`. Distortion moves taps but never lengthens this
  path.

On the face `L` is `thickness` and nothing moves. For any upward normal
`L <= ior * h`; the 0.25 floor binds only for aberration taps whose effective
index passes 4.

The result composes under the window: an opaque window pixel returns as it
is; otherwise `out = win + (1 - win.a) * glass * coverage`, premultiplied, and
`niri_alpha` (the window rule's opacity) multiplies once at the end.

## Bevel profile

The bevel lies between the face edge and the silhouette. Both boundaries
count, so the coordinate reaches both ends on every side however the jelly
displaces the face:

```text
w = innerDist - outerDist        local bevel width
u = innerDist / w                0 at the face edge, 1 at the silhouette, 0 on the face
h = thickness - R * f(u)         R = min(chamfer, thickness)
f(u) = 1 - (1 - u^k)^(1/k)       k = bevel-profile
```

Where `w` is under a physical pixel the fragment is rim (`u = 1`). `k = 1` is
a planar chamfer, 2 a quarter-round, larger values a squircle that stays flat
longer and rolls off harder; for `k > 1` the face joins the bevel without a
crease. With `thickness <= bevel` the glass thins to zero at the silhouette;
otherwise a wall of `thickness - R` remains.

The structural normal is `normalize(vec3(R * f'(u) * grad_u, 1))`, its slope
capped at `BEVEL_SLOPE_CAP` (20, so `n.z` is at least about 0.0499, one over the square root of 401). `grad_u` blends the face
box's exact outward gradient with the silhouette's softened one
(`softOuterGrad`: softplus for each positive part, `tanhs` for each sign, in
the log domain); the exact silhouette gradient would crease the normal where
jelly exposes the box's medial axis. On the ridge between parallel sides the
softened gradient vanishes and the face's stands in. `slabSurface` returns
the coverage, the normal, both distances, `h`, `u` and its direction.

`bevel.rs` mirrors these functions in f64. When
`the_shader_names_the_same_constants_and_formulas` fails, a constant or
formula line differs between the two: change both. `the_reference_table_holds`
pins reference values of `h`, `n.z`, `L` and displacement; the continuity
tests beside it fail if a deformed corner or a stadium's centerline creases
the normal.

## Fresnel transmission

`F` is Schlick's term from `ior` on the structural normal, with the cosine
`n.z` clamped to [0, 1]. What the surface reflects is not transmitted:

```text
glass = linearToSrgb((1 - F) * transmitted + within + specular + emissive)
```

`transmitted` is the transmit chain's result: `sampled * att` after the
default chain's saturation and noise.

`within` (ring and aurora light, already inside the glass) is not scaled by
`1 - F`; it carries its own `att ^ 0.2` factor. The default glint is
`key * F * (0.15 + 0.85 * facing)`, where `key` is the colour of the
[key light](#key-light) at its intensity and `facing` is how far the
structural normal points toward it.

## Key light

The glint and the edge highlight are reflections of one key light. Its colour
is `key-light-color` in linear light times `key-light-intensity`, uploaded as
`mat_key_light_color` (`key_light_rgb` in `frame.rs`), and both terms are
multiplied by it. Intensity 0 uploads black, so the glass reflects no key
light at all: no glint and no highlight. What else the edge shows stays: the
share `F` the glass does not transmit, and the [reflected scene](#reflection),
which iridescence still hues. Its direction is `key-light-azimuth`, the side
the light comes from in degrees clockwise from up: 0 is above, 90 the right,
315 the top left. `key_light_direction` in `frame.rs` turns the azimuth into
the vector `mat_key_light_dir` carries, scaled so its larger component is 1;
the shader normalizes it. The elevation is fixed: the glint uses only the
direction in the glass plane, and the highlight places the light 45 degrees
up.

White from the top left at intensity 1 is neutral. At those values the vector
is `(-1, -1)` and the colour `(1, 1, 1)`, the constants the shader used before
the parameters existed, so neutral glass renders bit for bit as before
(`the_key_light_direction_points_at_its_azimuth` and
`the_neutral_key_light_uploads_exact_white` in `frame.rs` pin the two values;
`a_written_neutral_key_light_renders_as_an_omitted_one` in
`src/tests/key_light.rs` renders a written neutral against an omitted one). No
signal moves the key light: `attention "rim-orbit"` adds a light of its own on
the rim, which rests where this vector, scaled by the face's half extents,
meets the face edge ([signals.md](signals.md#attention-light)). The 0.15 floor
of the glint is the same light, so the flat face's faint reflection takes the
colour and the intensity too, and the shell match follows it
([shell-remap.md](shell-remap.md#face-effects)).

A signal can colour it. The response field `key-light-accent` (0–1, off at
0) turns one window's key light toward its signal accent's hue, on the CPU
before the upload (`key_light_toward` in `frame.rs`); the shader is
unchanged:

```text
w      = min(key-light-accent * presence, 1)
key    = key-light-color * key-light-intensity
target = accent / max(accent) * max(key)
light  = key * (1 - w) + target * w
```

All colours are linear RGB. The accent gives hue and saturation only: it is
scaled to the key light's own strongest channel, so a dark accent does not dim
the glint, a dim key light stays dim and one at intensity 0 stays dark.
`presence` is the accent's crossfade, so the colour fades in and out with the
signal. At weight 0, without an accent, or with a black one, the upload is
`key` bit for bit (`the_key_light_takes_the_accents_hue_as_far_as_asked` in
`frame.rs`; `the_key_light_takes_the_accent_only_as_far_as_asked` in
`src/tests/key_light.rs` renders it). The attention light keeps its own rule:
it takes `key-light-color` without the intensity, since it marks a window that
wants attention and has a brightness of its own
([signals.md](signals.md#attention-light)), and the shell's face match keeps
the configured colour: shell surfaces carry no signal.

## Reflection

The `reflection` optic adds what the bevel reflects at its surface and pipes
from the room around it: the scene just beyond the silhouette. It samples the
composed background outward along the perturbed across-bevel direction
(`acrossDir` plus the perturbed normal's tilt less the structural one's),
`-outerDist + thickness` px away, and averages five taps along the edge tangent
from `-thickness` to `+thickness` (step `0.5 * thickness`) so a rounded corner
does not fan a sharp backdrop into spokes. Each tap goes through the same
prefilter as the refraction taps, so `roughness` softens it.

The averaged scene is weighted by `reflection * smoothstep(0, 0.1, u)` (zero on
the face) times the sum of two terms:

- **Surface reflection:** `F` (raw Schlick), untinted, since surface reflection
  happens before light enters the glass.
- **Piped edge light:** `u^2` tinted by `clamp(attenuation-color, 0.001, 1)`
  raised to `(1 - u) * chamfer / attenuation-distance`, the path back to the
  face edge. At the silhouette (`u = 1`) the path vanishes and the rim carries
  the scene's colours; inward toward the face edge (`u -> 0`) it takes on the
  slab's tint and fades into dark glass even when `ior` is low (`f0 = 1.5 %` at
  `ior` 1.28).

The Fresnel glint in `glint.frag` (`F * (0.15 + 0.85 * facing)`) stays on raw
Schlick so default glass (`reflection 0`) is unchanged and dark glass never
gains an untinted white ramp across the bevel. Neutral at 0.
`reflection_weight` in `bevel.rs` mirrors the profile, and
`the_reflection_shader_names_the_same_formulas` pins the shared lines.

## Edge highlight

The `edge-highlight` optic adds a lobe of the [key light](#key-light), in its
colour, where the bevel's normal bisects the view and a light at 45 degrees'
elevation in its direction (`H` is 22.5 degrees off vertical). The lobe is
GGX with `alpha = 0.04 + 0.46 * roughness` (`highlight_alpha`, uploaded as
`mat_edge_highlight_alpha`), divided by its peak, so the amount is the peak
added linear brightness. A `tilt` factor, `smoothstep` of the structural
normal's tilt against `H`'s, fades it in from a flat surface: a rounded face
join stays dark, while a planar facet lights uniformly and flashes when its
slope matches `H` (`R / bevel = 0.414`). It is not multiplied by `F`.
Neutral at 0.
`highlight_weight` in `bevel.rs` mirrors it, and
`the_highlight_shader_names_the_same_formulas` pins the shared lines.

## Specular hook

A specular optic defines `vec3 <name>_specular(vec3 specular, Frag f)`.
It receives the specular light accumulated so far (the glint, then each
earlier specular optic's result) and returns the new total, so the site is a
sequence: `reflection` and `edge-highlight` add to it, and `iridescence` hues
everything before it. `main.frag` calls the hooks in `OPTICS` order.
`Frag` (declared in `prelude.frag`) carries the geometry and optical inputs.
The specular stages use these fields:

| Field | Meaning |
| --- | --- |
| `p` | element-local logical px |
| `v` | element UV |
| `structural` | the slab's normal from the bevel profile |
| `perturbed` | the normal after distortion and jelly ripple |
| `cosine` | `structural.z` clamped to [0, 1] (under a swing, the view direction's cosine) |
| `fresnel` | `F`, Schlick at the structural normal |
| `across` | `u`: 0 at the face edge, 1 at the silhouette, 0 on the face |
| `acrossDir` | `normalize(grad u)`, outward across the bevel |
| `outerDist` | signed distance to the silhouette, negative inside |
| `view` | toward the viewer; declared only in the view variant, +z at rest |

A hook must return `specular` unchanged at its neutral value; it runs on
every glass fragment. The hook table for the other sites is in
[adding-an-optic.md](adding-an-optic.md).

## Accent tint

The response field `accent-tint` tints the attenuation color toward the
window's accent, on the CPU in f64, once per frame per material element
(`accent_tint` in `tint.rs`); the shader is unchanged. With
`p = thickness / attenuation-distance`, the face transmittance of the
configured color `T_c = c ^ p` and its luminance `Y`:

1. The tint chromaticity `k` is the linear accent divided by its luminance
   (`accent_chroma`), or neutral for black. During a signal crossfade `k`
   interpolates between the endpoints' values, so black to colour is
   continuous.
2. The target is `k * Y`, pulled toward the gray `Y` just far enough to put
   every channel in `[0.001 ^ p, 1]`.
3. `T = T_c + w * (target - T_c)` with `w = min(accent-tint * presence, 1)`;
   the uploaded color is `T ^ (1 / p)`, alpha unchanged.

So the face passes the untinted luminance of a neutral backdrop at every
weight, and only its hue changes. The configured color is uploaded bit for
bit when there is no accent, `w <= 0`, `p <= 0`, or `Y` is 0. The bevel's
longer path and the interior light's shorter one are not matched. Near-white
glass has little room for hue at its own luminance, so the tint is faint
there. Presence fades it in and out; a response or material swap steps it.
`tint.rs` and `src/tests/accent_tint.rs` hold its tests.

## Noise placement

A noise layer runs in the chain it is written in:

- **`source`**: a grain pass in each output's effect buffers
  (`grain.frag`, `noise_source`), over the sharp texture before the blur and
  the prefilter pyramids, so blur and roughness soften it, and every glass
  window and blurred background-effect element sees it. It is one setting per
  output: materials that write source noise must agree on its layers, or the
  config is refused naming both materials. A
  transparent texel is left alone; the result is clamped once, since it is
  stored in an 8-bit premultiplied texture. If the pass fails, the sharp
  texture stands in until the next damage.
- **`transmit`**: `noise_colour_layer`, on the averaged linear backdrop after
  the taps, where the chain places it. It encodes, adds the grain and
  returns linear light. Before `tint`, the bevel's thinner path attenuates
  it less; after `tint` it is not attenuated.
- **`film`**: `noise_colour_film`, on the encoded glass after the transmitted light,
  ring, aurora, specular light and sweeps, before coverage.

White and fine grain add in encoding, signed and unclamped; lightness moves
Oklab lightness on the clamped colour. Grain is screen-seeded and does not
refract with the image. Amount 0 is neutral in every chain.
`src/tests/noise_site.rs` checks the identities between chains: an omitted
slot equals slot 0, and on a flat face at `ior` 1 `film` differs from
`transmit` by at most one code, and, with blur off, `source` differs from
`transmit` by at most two codes on average.

## Noise layers

A material writes up to four noise layers across its chains
(`NOISE_LAYERS`); a fifth is a validation error. Each has its own amount,
`type=`, `scale=` and seed slot. A chain applies its layers in the order
written; white and fine layers commute, a lightness layer does not. The
slot, not the place in the chain, picks the pattern: slot `k` seeds with
`NOISE_SEED_k`. `transmit` and `film` share one namespace of four slots,
and their layers ride component `k` of the material program's three `vec4`
noise uniforms (amount, type, scale). `source` has a namespace of its own;
the grain pass takes its layers in list order with a fourth `vec4` carrying
each one's slot. `slot=` pins a slot; the other layers take the lowest free
ones, `transmit` before `film`. A layer at amount 0 holds its slot. Only the
absent `transmit` block's layer inherits the global `blur` block's `noise`
(while backdrop blur is effective, and when the glass writes no noise in any
chain), as white grain on slot 0, scale 1.

`scale=` is the grain cell in physical output pixels. At 1 or below each
pixel hashes on its own. Above 1 `noiseValue` reconstructs lattice values with
the cubic B-spline over the 4x4 points around the pixel and divides by the
reconstruction's own deviation, so `amount` means the same deviation at every
scale and position in a cell. Crossing 1 re-rolls the pattern once. The
slot-0 `transmit` layer at scale 1 or below, while the material's other
layers are at amount 0, runs the single-layer arithmetic verbatim.
`src/tests/noise_layers.rs` checks slot order, seeding, the deviation across
scales and that the lattice does not show.

## Filament shift cap

The ring's light lands through the light-path index
`1 + (ior - 1) * light-ior`, a fifth of `thickness` into the slab, along the
perturbed normal (`lightShift`). `ring.frag` caps the length of that shared
shift at half `ring-gap` before `filamentBand` evaluates the band. A chamfer
pixel then lands short of the core, so the chamfer shows the band's flank and
halo and never a second copy of the core. The per-channel aberration offsets
ride on top uncapped, and aurora uses the same index with no cap. Once the
shift reaches the cap, a higher `light-ior` no longer moves the ring's landing
point there; material-config.md tabulates where that happens.
`ring_cap_keeps_one_core` in `src/tests/ring_pair.rs` renders dense glass and
fails if a second core at least half the peak's brightness appears.
