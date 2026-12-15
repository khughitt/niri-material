# Adding an optic

Type: guide; document types 1. An optic is one stage of the glass pipeline:
its KDL node, resolved values, uniforms, GLSL, and documentation. This recipe
uses `noise` as the worked example. Where each stage runs is in
[render-pipeline.md](render-pipeline.md), what the existing optics compute and
the specular hook's `Frag` in [glass-optics.md](glass-optics.md), the stage
record in [pipeline-schema.md](pipeline-schema.md), and the parameter table in
[material-config.md](material-config.md).

## 1. Config: `niri-config/src/material/optics/<name>.rs`

Define the knuffel node, a resolved struct with `Default`, `resolve`, and the
parameter metadata. `noise` is a repeated node: up to four layers, each an
amount with `type=`, `site=` and `scale=` properties. Abridged from its file:

```rust
#[derive(knuffel::Decode, Debug, Clone, Copy, PartialEq)]
pub struct Noise {
    #[knuffel(argument)]
    pub amount: FloatOrInt<0, 1>,
    #[knuffel(property(name = "type"), str)]
    pub kind: Option<NoiseType>,
    #[knuffel(property(name = "site"), str)]
    pub site: Option<NoiseSite>,
    #[knuffel(property)]
    pub scale: Option<FloatOrInt<1, 16>>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResolvedNoiseLayer {
    pub amount: f64,
    pub kind: NoiseType,
    pub site: NoiseSite,
    pub scale: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ResolvedNoise {
    pub layers: [Option<ResolvedNoiseLayer>; NOISE_LAYERS],
}

pub fn resolve(nodes: &[Noise]) -> ResolvedNoise {
    let mut layers = [None; NOISE_LAYERS];
    for (slot, node) in layers.iter_mut().zip(nodes) {
        *slot = Some(ResolvedNoiseLayer {
            amount: node.amount.0,
            kind: node.kind.unwrap_or_default(),
            site: node.site.unwrap_or_default(),
            scale: node.scale.map_or(1., |scale| scale.0),
        });
    }
    ResolvedNoise { layers }
}

pub fn validate(nodes: &[Noise]) -> Result<(), String> {
    if nodes.len() > NOISE_LAYERS {
        return Err(format!(
            "at most {NOISE_LAYERS} noise layers, found {}",
            nodes.len()
        ));
    }
    Ok(())
}

pub fn params() -> Vec<ParamSpec> {
    vec![
        ParamSpec {
            node: "noise",
            kind: ParamKind::inherit::<FloatOrInt<0, 1>>(),
            write: |v| format!("noise {v}"),
            read: Some(|g| g.noise.layers[0].map(|layer| layer.amount)),
        },
        ParamSpec {
            node: "noise type=",
            kind: ParamKind::Enum {
                default: "white",
                variants: NoiseType::NAMES,
            },
            write: |v| format!("noise 0.5 type=\"{v}\""),
            read: None,
        },
        // "noise site=" (Enum, as type=) and "noise scale=":
        // ParamKind::float::<FloatOrInt<1, 16>>(1., "px").
    ]
}
```

A single-valued optic is simpler: `reflection` is `FloatOrInt<0, 1>`, its
resolved struct holds one `amount`, and `resolve` takes `Option<Reflection>`.

`ParamKind::float::<T>(default, unit)` and `ParamKind::inherit::<T>()` take
their range from the node field's `Bounded` type. `read` returns the resolved
scalar. `material_parameter_specs_match_the_parser` writes each scalar bound
and an out-of-range value through `write`; the `node` string is the remaining
hand-maintained fact, so spell it as the table should show it (`"noise type="`).

Add a `validate` only for a real rule (noise's caps the layer count), and call
it from `Material::validate`; noise's error gets the material's name prefixed
there.

Register the optic in niri-config:

- `src/material/optics/mod.rs`: export the module, append its name to `ORDER`, and extend
  `params()` with its specs.
- `src/material/mod.rs`: add the node to `Glass` (an optional child, or
  `children(name = ...)` into a `Vec` for a repeated node, as `noise`), the
  resolved value to `ResolvedGlass` and its default, and call `resolve` from
  `Material::resolve`.
- `src/lib.rs`: re-export its public types.

Keep parse, default, and validation-error tests beside the material tests in
`niri-config/src/material/tests.rs`.

## 2. GLSL: `src/render_helpers/shaders/material/<name>.frag`

Prefix new uniforms with `mat_<name>_`; migrated `saturation` and `noise` keep
their older names. Define one function for each hook the optic uses:

| Hook | Signature | Neutral return |
| --- | --- | --- |
| `normal` | `vec3 <name>_normal(vec3 n, Frag f)` | `n` |
| `behind` | `vec3 <name>_behind(vec3 color, Frag f)` | `color` |
| `within` | `vec3 <name>_within(Frag f)` | `vec3(0.0)` |
| `specular` | `vec3 <name>_specular(vec3 specular, Frag f)` | `specular` |
| `emissive` | `vec3 <name>_emissive(Frag f)` | `vec3(0.0)` |
| `post` | `vec3 <name>_post(vec3 color, Frag f)` | `color` |

`behind` transforms the averaged linear backdrop once, outside the tap loop,
before attenuation. `f.cosine`, `f.fresnel` and `f.att` are zero in `normal`
and `behind` hooks: `setFragOptics` sets them after the last `behind` call.
Saturation and noise encode internally to preserve their
sRGB formulas and return linear light; neutral returns before conversion.
`within` adds attenuated interior light at its refracted landing point and
therefore owns remaining-path attenuation. `emissive` is surface-only light:
it returns an unattenuated contribution.
`post` acts on the encoded glass after final encoding and before coverage;
`noise_post` applies the film-site grain layers there.

`specular` receives the accumulated specular light and the fragment's
`Frag`, and returns the new total; the fields and the call order are in
[glass-optics.md](glass-optics.md#specular-hook).

A hyphenated optic name keeps its hyphen in `NAME`, `ORDER` and the KDL node,
and becomes underscores in file, module, hook and uniform names
(`edge-highlight`: `edge_highlight.frag`, `edge_highlight_specular`,
`mat_edge_highlight`).

The file is concatenated after `common.frag`, which provides `hash12`,
`fineGrain` and the colour conversions, and `prelude.frag`, which provides
`snoise`, `snoiseFractal`, `sdRoundedBox`, the `Frag` declaration,
`mat_jelly_seed`, `mat_thickness`, and `mat_ior`. Stages read the surface
through `Frag`. Put the neutral check first. Neutral is an explicit resolved value;
omission may instead inherit a non-neutral global blur value, as `noise` and
`saturation` do while backdrop blur is effective.

## 3. Renderer: `src/render_helpers/material/optics/<name>.rs`

Implement `Optic` on a marker type:

```rust
pub struct NoiseOptic;

impl Optic for NoiseOptic {
    const NAME: &'static str = "noise";
    const GLSL: &'static str = include_str!("../../shaders/material/noise.frag");
    // One vec4 per property, one component per layer slot.
    const UNIFORMS: &'static [(&'static str, UniformType)] = &[
        ("mat_noise", UniformType::_4f),
        ("mat_noise_type", UniformType::_4f),
        ("mat_noise_site", UniformType::_4f),
        ("mat_noise_scale", UniformType::_4f),
    ];

    fn values(glass: &ResolvedGlass, ctx: &OpticFrame<'_>) -> Vec<Uniform<'static>> {
        // One Uniform per UNIFORMS entry, in the same order: each written
        // layer fills its slot; with no node written, slot 0's amount
        // inherits ctx.blur.noise while ctx.backdrop_blur is set.
    }

    // Override only when values change without a configuration change.
    // fn next_change(glass: &ResolvedGlass, ctx: &OpticFrame<'_>) -> Option<Duration>
}
```

`OpticFrame` supplies shared logical time, motion policy, animations switch,
effective backdrop-blur gate, global `blur` block, and window seed. Values and
`next_change` must use logical time only; each optic returns a logical deadline.
The registry suppresses deadlines while input is idle and maps the earliest
logical deadline to real time when active. Uniform values join the frame
fingerprint. The shared timeline holds Aurora uniforms through idle client
damage, then resumes without catch-up.
Test `values` for each input that affects it in the same file.

Finally, export the module and append `OpticEntry::of::<<name>::<Name>Optic>()`
to `OPTICS` at its render position. `ORDER` in niri-config must match; a test
pins them. Add one call per used hook to `shaders/material/main.frag`, in
`OPTICS` order.

Then add the optic's stage to `niri-config/src/material/pipeline.rs`: its
site, scope, the parameters it owns and every parameter its GLSL reads, its
response fields, and `optic(name, hook)`; add an `Interaction` if it makes
another stage inert or scales it unconditionally. The config tests refuse an
unowned parameter; the niri tests refuse a hook the program does not call and
a GLSL read the stage does not list. Regenerate the schema file with the
parameter table (section 4).

An optic with several placements has one stage per placement in `pipeline.rs`,
each with a selector on its enum parameter (`select(stage(..), "noise site=",
"film")`) and a hook per placement. Another program calls its hook in that
program's file (`noise_source` in `grain.frag`). `check_selectors` requires each
variant to select exactly one stage, all belonging to the same optic.

## 4. Documentation and proof

Regenerate the parameter table:

```sh
MATERIAL_DOCS_UPDATE=1 just test-one -p niri-config -E 'test(material_parameter_table_matches_the_docs) | test(material_pipeline_schema_matches_the_file)'
```

Add an `## Optics` subsection to `material-config.md` stating the stage,
effect, explicit neutral, and any omission/inheritance rule. Update the stage
in `render-pipeline.md` and its Prism mapping when one exists.

Run `just test`. Then prove the neutral render, the intended effect, and frame
cost with a smoke under `scripts/capture/`, built on `glass-optic-smoke-lib.sh`
as the existing `glass-*-smoke.sh` harnesses are: compare decoded pixels, and
report the command with its non-zero-on-difference exit status when the change
is reviewed.
