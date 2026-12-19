# Adding an optic

Type: guide; document types 1. An optic is one stage of the glass pipeline:
its KDL node, resolved values, uniforms, GLSL, and documentation. This recipe
uses `reflection`, an optic at a fixed place, as the worked example; the last
part of section 3 covers a colour stage, which a material's chains place.
Where each stage runs is in
[render-pipeline.md](render-pipeline.md), what the existing optics compute and
the specular hook's `Frag` in [glass-optics.md](glass-optics.md), the stage
record in [pipeline-schema.md](pipeline-schema.md), and the parameter table in
[material-config.md](material-config.md).

## 1. Config: `niri-config/src/material/optics/<name>.rs`

Define the node's type, a resolved struct with `Default`, `resolve`, and the
parameter metadata. From `reflection.rs`:

```rust
/// The node's scalar type; the field on `Glass` uses it.
pub type Reflection = FloatOrInt<0, 1>;

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ResolvedReflection {
    /// Gain on the Fresnel-weighted reflection; 0 is none.
    pub amount: f64,
}

pub fn resolve(node: Option<Reflection>) -> ResolvedReflection {
    ResolvedReflection {
        amount: node.map_or(ResolvedReflection::default().amount, |x| x.0),
    }
}

pub fn params() -> Vec<ParamSpec> {
    vec![ParamSpec {
        node: "reflection",
        kind: ParamKind::float::<Reflection>(ResolvedReflection::default().amount, "—"),
        write: |v| format!("reflection {v}"),
        read: Some(|g| Some(g.reflection.amount)),
    }]
}
```

A node with properties is a `knuffel::Decode` struct instead, one
`ParamSpec` per property (`aurora`, `noise`).

`ParamKind::float::<T>(default, unit)` and `ParamKind::inherit::<T>()` take
their range from the node field's `Bounded` type. `read` returns the resolved
scalar. `material_parameter_specs_match_the_parser` writes each scalar bound
and an out-of-range value through `write`, inside a `glass` block; the `node`
string is the remaining hand-maintained fact, so spell it as the table should
show it (`"noise type="`).

Add a `validate` only for a real rule, and call it from
`Material::validate`, which prefixes the material's name.

Register the optic in niri-config:

- `src/material/optics/mod.rs`: export the module, append its name to `ORDER`, and extend
  `params()` with its specs.
- `src/material/mod.rs`: add the node to `Glass` as an optional child, the
  resolved value to `ResolvedGlass` and its default, and call `resolve` from
  `Material::resolve`.
- `src/lib.rs`: re-export its public types.

Keep parse, default, and validation-error tests beside the material tests in
`niri-config/src/material/tests.rs`.

## 2. GLSL: `src/render_helpers/shaders/material/<name>.frag`

Prefix new uniforms with `mat_<name>_`. Define the function of the hook the
optic uses:

| Hook | Signature | Neutral return | Called from |
| --- | --- | --- | --- |
| `light` | `vec3 <name>_light(Frag f)` | `vec3(0.0)` | `main.frag`, added to the interior light |
| `specular` | `vec3 <name>_specular(vec3 specular, Frag f)` | `specular` | `main.frag`, in `OPTICS` order |
| `colour` | `vec3 <name>_colour(vec3 color, Frag f, int slot)` | `color` | the generated chains, in the material's order |

`light` adds attenuated interior light at its refracted landing point and
therefore owns remaining-path attenuation (`aurora_light`).
`specular` receives the accumulated specular light and the fragment's
`Frag`, and returns the new total; the fields and the call order are in
[glass-optics.md](glass-optics.md#specular-hook).
`colour` transforms a chain's carrier and returns the same kind of value:
linear light in `transmit`, encoded sRGB in `film`. In `transmit`,
`f.cosine`, `f.fresnel` and `f.att` are zero until the chain reaches
`tint`, so only `tint` and stages after it may read them.

A hyphenated optic name keeps its hyphen in `NAME`, `ORDER` and the KDL node,
and becomes underscores in file, module, hook and uniform names
(`edge-highlight`: `edge_highlight.frag`, `edge_highlight_specular`,
`mat_edge_highlight`).

The file is concatenated after `common.frag`, which provides `hash12`,
`fineGrain` and the colour conversions, and `prelude.frag`, which provides
`snoise`, `snoiseFractal`, `sdRoundedBox`, the `Frag` declaration,
`mat_jelly_seed`, `mat_thickness`, and `mat_ior`. Stages read the surface
through `Frag`. Put the neutral check first. Neutral is an explicit resolved
value; omission may instead inherit a non-neutral global blur value, as the
default chain's `noise` and `saturation` do while backdrop blur is effective.

## 3. Renderer: `src/render_helpers/material/optics/<name>.rs`

Implement `Optic` on a marker type:

```rust
pub struct ReflectionOptic;

impl Optic for ReflectionOptic {
    const NAME: &'static str = "reflection";
    const GLSL: &'static str = include_str!("../../shaders/material/reflection.frag");
    const UNIFORMS: &'static [(&'static str, UniformType)] =
        &[("mat_reflection", UniformType::_1f)];

    fn values(glass: &ResolvedGlass, _ctx: &OpticFrame<'_>) -> Vec<Uniform<'static>> {
        // One Uniform per UNIFORMS entry, in the same order.
        vec![Uniform::new("mat_reflection", glass.reflection.amount as f32)]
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
to `OPTICS`. `ORDER` in niri-config must list the same names; a test pins
them. Add the hook's call to `shaders/material/main.frag` where the stage
runs; specular hooks are called in `OPTICS` order.

Then add the optic's stage to `niri-config/src/material/pipeline.rs`: its
site, scope, the parameters it owns and every parameter its GLSL reads, its
response fields, and `optic(name, hook)`; add an `Interaction` if it makes
another stage inert or scales it unconditionally. The config tests refuse an
unowned parameter; the niri tests refuse a hook the program does not call and
a GLSL read the stage does not list. Regenerate the schema file with the
parameter table (section 4).

### A colour stage

A colour stage (`saturation`, `noise`, `tint`) is an optic whose place is
the material's choice. On top of the steps above:

- `niri-config/src/material/chains.rs`: add its kind to `StageKind` and its
  written form to `StageNode`, decode it in `ChainBlock`, carry its resolved
  value in `ColourStage`, and give it a `PLACEMENTS` entry (the chains that
  may hold it and its instance limit) and, when an absent block should run
  it, a place in `default_order`. `Chains::resolve` enforces the entry. The node is written inside a
  chain block, never directly under `glass`.
- `pipeline.rs`: one stage record with the `colour` hook at its canonical
  site; `placements` and `instances` are derived from the table.
- The optic sets `COLOUR` to its kind, so a program carries its GLSL and
  uniforms only when the material's shape uses the stage, and `values`
  uploads only then.
- `src/render_helpers/shaders/material_programs.rs`: add its `ShapeStage`
  and emit its call in `chain_transmit` and `chain_film`. `main.frag` never
  calls a colour stage.
- When the stage changes what a flat dark face shows, extend `check_chain`
  in `face.rs` ([shell-remap.md](shell-remap.md#face-effects)).

Noise in the `source` chain runs in another program: `grain.frag` calls
`noise_source`, built from the optic's shared core (`noise_core.frag`).

## 4. Documentation and proof

Regenerate the parameter table:

```sh
MATERIAL_DOCS_UPDATE=1 just test-one -p niri-config -E 'test(material_parameter_table_matches_the_docs) | test(material_pipeline_schema_matches_the_file)'
```

Add an `## Optics` subsection to `material-config.md` stating the stage,
effect, explicit neutral, and any omission/inheritance rule. Update the stage
in `render-pipeline.md` and its Prism mapping when one exists.

Run `just test-full`. Then prove the neutral render, the intended effect, and frame
cost with a smoke under `scripts/capture/`, built on `glass-optic-smoke-lib.sh`
as the existing `glass-*-smoke.sh` harnesses are: compare decoded pixels, and
report the command with its non-zero-on-difference exit status when the change
is reviewed.
