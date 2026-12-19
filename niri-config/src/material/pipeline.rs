//! The pipeline schema: sites, stages, and interactions as data.
//!
//! Reference: `docs/materials/pipeline-schema.md`. The tables below are the renderer's statement of
//! what runs where; tests pin them to `all_params()`, `ORDER`, the response
//! block, the colour chains' placement table, and (in niri) the shader hook
//! calls, and `resources/materials/pipeline.json` is generated from them.

use serde::ser::SerializeMap;
use serde::{Serialize, Serializer};

use super::chains::{self, StageKind, PLACEMENTS};

/// The value that leaves a site.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Carrier {
    Texture,
    Normal,
    Linear,
    Light,
    Encoded,
}

/// Whether the order of two stages at a site changes the result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Law {
    Sequence,
    Sum,
    Product,
    Coupled,
}

/// Where a site's result lands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Coverage {
    Backdrop,
    Glass,
    Window,
}

/// Cached per backdrop damage, or evaluated per glass fragment per frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Cost {
    Cached,
    Fragment,
}

/// Where a stage's parameters can vary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    Output,
    Material,
    Window,
}

/// The shader program a hook call lives in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Program {
    Material,
    Effect,
    Postprocess,
}

/// A structural interaction between two stages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Requires,
    Attenuates,
    Shadows,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Site {
    pub id: &'static str,
    pub carrier: Carrier,
    pub law: Law,
    pub orderable: bool,
    pub coverage: Coverage,
    pub cost: Cost,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct OpticRef {
    pub name: &'static str,
    pub hook: &'static str,
    pub program: Program,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Stage {
    pub id: &'static str,
    pub site: &'static str,
    pub scope: Scope,
    /// Parameters whose control belongs here; each parameter has one owner.
    pub owns: &'static [&'static str],
    /// Every parameter this stage's code consumes; a superset of `owns`.
    pub reads: &'static [&'static str],
    /// Response-block fields this stage reads, as the KDL spells them.
    pub responses: &'static [&'static str],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub optic: Option<OpticRef>,
    pub animated: bool,
}

/// The hook of a colour stage's optic: one function a chain calls in the
/// order the material gives.
pub const COLOUR_HOOK: &str = "colour";

impl Stage {
    /// The chain placement of a colour stage, `None` for a fixed stage.
    pub fn placement(&self) -> Option<&'static chains::Placement> {
        let optic = self.optic.filter(|optic| optic.hook == COLOUR_HOOK)?;
        PLACEMENTS
            .iter()
            .find(|placement| placement.kind.name() == optic.name)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Interaction {
    pub kind: Kind,
    pub from: &'static str,
    pub on: &'static str,
    /// The mechanism, ending with the rack's decision: `[expose]`,
    /// `[alternative]`, or `[drop]`.
    pub why: &'static str,
}

/// The four global `blur` block fields, owned by the source and
/// background-effect stages and inherited by the default `transmit` chain.
pub const BLUR_FIELDS: &[&str] = &[
    "blur passes",
    "blur offset",
    "blur noise",
    "blur saturation",
];

const fn site(
    id: &'static str,
    carrier: Carrier,
    law: Law,
    coverage: Coverage,
    cost: Cost,
) -> Site {
    Site {
        id,
        carrier,
        law,
        orderable: false,
        coverage,
        cost,
    }
}

/// A site that is a colour chain: a material orders the colour stages in it.
const fn chain(site: chains::Site, carrier: Carrier, coverage: Coverage, cost: Cost) -> Site {
    Site {
        id: site.name(),
        carrier,
        law: Law::Sequence,
        orderable: true,
        coverage,
        cost,
    }
}

pub static SITES: &[Site] = &[
    chain(
        chains::Site::Source,
        Carrier::Texture,
        Coverage::Backdrop,
        Cost::Cached,
    ),
    site(
        "normal",
        Carrier::Normal,
        Law::Sequence,
        Coverage::Glass,
        Cost::Fragment,
    ),
    site(
        "taps",
        Carrier::Linear,
        Law::Coupled,
        Coverage::Glass,
        Cost::Fragment,
    ),
    chain(
        chains::Site::Transmit,
        Carrier::Linear,
        Coverage::Glass,
        Cost::Fragment,
    ),
    site(
        "within",
        Carrier::Light,
        Law::Sum,
        Coverage::Glass,
        Cost::Fragment,
    ),
    site(
        "specular",
        Carrier::Light,
        Law::Sequence,
        Coverage::Glass,
        Cost::Fragment,
    ),
    site(
        "emissive",
        Carrier::Light,
        Law::Sum,
        Coverage::Glass,
        Cost::Fragment,
    ),
    site(
        "encode",
        Carrier::Encoded,
        Law::Coupled,
        Coverage::Glass,
        Cost::Fragment,
    ),
    chain(
        chains::Site::Film,
        Carrier::Encoded,
        Coverage::Glass,
        Cost::Fragment,
    ),
    site(
        "background-effect",
        Carrier::Encoded,
        Law::Sequence,
        Coverage::Window,
        Cost::Fragment,
    ),
];

const fn stage(
    id: &'static str,
    site: &'static str,
    scope: Scope,
    owns: &'static [&'static str],
    reads: &'static [&'static str],
    responses: &'static [&'static str],
    optic: Option<OpticRef>,
    animated: bool,
) -> Stage {
    Stage {
        id,
        site,
        scope,
        owns,
        reads,
        responses,
        optic,
        animated,
    }
}

const fn optic(name: &'static str, hook: &'static str) -> Option<OpticRef> {
    Some(OpticRef {
        name,
        hook,
        program: Program::Material,
    })
}

/// A colour stage's optic. The record sits at its canonical site; the chain
/// placement table says where else it may be written.
const fn colour(kind: StageKind) -> Option<OpticRef> {
    optic(kind.name(), COLOUR_HOOK)
}

const RING_RESPONSES: &[&str] = &[
    "ring-gap",
    "ring-width",
    "ring-color",
    "ring-glow",
    "ring-rest",
    "ring-accent",
    "ring-beam-speed",
    "ring-beam-noise",
    "ring-beam-noise-hz",
    "ring-beam-decay",
    "focus",
    "accent",
    "attention",
    "ping",
    "done",
    "error",
];

/// The attention light's keys: the response that selects it, its motion and
/// look, and the accent that colours it (docs/materials/signals.md#attention-light).
const ATTENTION_RESPONSES: &[&str] = &[
    "attention",
    "attention-rate",
    "attention-travel",
    "attention-intensity",
    "attention-softness",
    "attention-width",
    "accent",
];

/// The responses that turn the key light toward the signal accent's hue: the
/// glint and the edge highlight take its colour
/// (docs/materials/glass-optics.md#key-light).
const KEY_LIGHT_RESPONSES: &[&str] = &["key-light-accent", "accent"];

/// The impulse responses: a flash boosts fringing, distortion, and the tap
/// count; a ripple raises jelly activity (the ripple normal, the ring glow).
const IMPULSE_RESPONSES: &[&str] = &["ping", "done", "error"];

/// The rigid tilt's keys: they move the slab's frame, so the slab stage reads
/// them (docs/materials/motion.md#rigid-tilt).
const VIEW_RESPONSES: &[&str] = &["view-tilt", "view-tilt-settle", "view-distance"];

/// The stages in pipeline order (`docs/materials/pipeline-schema.md#stages`): impulse-driven and
/// presence-driven stages are animated and list the responses that drive them, and every taps stage
/// reads the prefilter controls. A colour stage has one record, at its canonical site `transmit`
/// in the default chain's order; a material's chains decide where and in what order it runs.
pub static STAGES: &[Stage] = &[
    stage(
        "blur",
        "source",
        Scope::Output,
        &["blur passes", "blur offset"],
        &["blur passes", "blur offset"],
        &[],
        None,
        false,
    ),
    stage(
        "prefilter",
        "source",
        Scope::Material,
        &["backdrop-blur", "roughness"],
        &["backdrop-blur", "roughness", "ior"],
        &[],
        None,
        false,
    ),
    stage(
        "slab",
        "normal",
        Scope::Material,
        &[
            "bevel",
            "bevel-profile",
            "offset-x",
            "offset-y",
            "jelly-flex",
        ],
        &[
            "bevel",
            "bevel-profile",
            "offset-x",
            "offset-y",
            "jelly-flex",
            "thickness",
        ],
        VIEW_RESPONSES,
        None,
        true,
    ),
    stage(
        "distortion",
        "normal",
        Scope::Material,
        &["distortion", "distortion scale="],
        &["distortion", "distortion scale="],
        IMPULSE_RESPONSES,
        None,
        true,
    ),
    stage(
        "ripple",
        "normal",
        Scope::Material,
        &["jelly-ripple"],
        &["jelly-ripple"],
        IMPULSE_RESPONSES,
        None,
        true,
    ),
    stage(
        "refraction",
        "taps",
        Scope::Material,
        &["ior", "thickness"],
        &[
            "ior",
            "thickness",
            "bevel",
            "bevel-profile",
            "backdrop-blur",
            "roughness",
        ],
        &[],
        None,
        false,
    ),
    stage(
        "fringing",
        "taps",
        Scope::Material,
        &["chromatic-aberration"],
        &[
            "chromatic-aberration",
            "ior",
            "thickness",
            "bevel",
            "bevel-profile",
            "anisotropic-blur",
            "backdrop-blur",
            "roughness",
        ],
        IMPULSE_RESPONSES,
        None,
        true,
    ),
    stage(
        "directional-blur",
        "taps",
        Scope::Material,
        &["anisotropic-blur"],
        &[
            "anisotropic-blur",
            "ior",
            "thickness",
            "bevel",
            "bevel-profile",
            "chromatic-aberration",
            "backdrop-blur",
            "roughness",
        ],
        IMPULSE_RESPONSES,
        None,
        true,
    ),
    stage(
        "saturation",
        "transmit",
        Scope::Material,
        &["saturation"],
        &["saturation", "blur saturation", "backdrop-blur"],
        &[],
        colour(StageKind::Saturation),
        false,
    ),
    stage(
        "noise",
        "transmit",
        Scope::Material,
        &["noise", "noise type=", "noise scale=", "noise slot="],
        &[
            "noise",
            "noise type=",
            "noise scale=",
            "noise slot=",
            "blur noise",
            "backdrop-blur",
        ],
        &[],
        colour(StageKind::Noise),
        false,
    ),
    stage(
        "tint",
        "transmit",
        Scope::Material,
        &["attenuation-color", "attenuation-distance"],
        &[
            "attenuation-color",
            "attenuation-distance",
            "thickness",
            "ior",
            "bevel",
            "bevel-profile",
        ],
        &["accent-tint", "accent"],
        colour(StageKind::Tint),
        true,
    ),
    stage(
        "ring",
        "within",
        Scope::Material,
        &["light-ior"],
        &[
            "light-ior",
            "ior",
            "thickness",
            "bevel",
            "bevel-profile",
            "roughness",
            "chromatic-aberration",
        ],
        RING_RESPONSES,
        None,
        true,
    ),
    stage(
        "aurora",
        "within",
        Scope::Material,
        &["aurora", "aurora drift-hz", "aurora color"],
        &[
            "aurora",
            "aurora drift-hz",
            "aurora color",
            "ior",
            "light-ior",
            "thickness",
        ],
        &[],
        optic("aurora", "light"),
        true,
    ),
    stage(
        "glint",
        "specular",
        Scope::Material,
        &[
            "key-light-color",
            "key-light-intensity",
            "key-light-azimuth",
        ],
        &[
            "key-light-color",
            "key-light-intensity",
            "key-light-azimuth",
            "ior",
        ],
        KEY_LIGHT_RESPONSES,
        None,
        true,
    ),
    stage(
        "reflection",
        "specular",
        Scope::Material,
        &["reflection"],
        &[
            "reflection",
            "ior",
            "thickness",
            "bevel",
            "bevel-profile",
            "attenuation-color",
            "attenuation-distance",
            "backdrop-blur",
            "roughness",
        ],
        &["accent-tint", "accent"],
        optic("reflection", "specular"),
        true,
    ),
    stage(
        "edge-highlight",
        "specular",
        Scope::Material,
        &["edge-highlight"],
        &[
            "edge-highlight",
            "key-light-color",
            "key-light-intensity",
            "key-light-azimuth",
            "roughness",
            "bevel",
            "bevel-profile",
        ],
        KEY_LIGHT_RESPONSES,
        optic("edge-highlight", "specular"),
        true,
    ),
    stage(
        "iridescence",
        "specular",
        Scope::Material,
        &["iridescence"],
        &["iridescence"],
        &[],
        optic("iridescence", "specular"),
        false,
    ),
    stage(
        "sweeps",
        "emissive",
        Scope::Material,
        &[],
        &[],
        &["ping", "done", "error", "accent"],
        None,
        true,
    ),
    stage(
        "attention-light",
        "emissive",
        Scope::Material,
        &[],
        &["key-light-color", "key-light-azimuth"],
        ATTENTION_RESPONSES,
        None,
        true,
    ),
    stage(
        "encode",
        "encode",
        Scope::Material,
        &[],
        &[],
        &[],
        None,
        false,
    ),
    stage(
        "effect-saturation",
        "background-effect",
        Scope::Window,
        &["blur saturation"],
        &["blur saturation"],
        &[],
        None,
        false,
    ),
    stage(
        "effect-noise",
        "background-effect",
        Scope::Window,
        &["blur noise"],
        &["blur noise"],
        &[],
        None,
        false,
    ),
];

pub static INTERACTIONS: &[Interaction] = &[
    Interaction {
        kind: Kind::Attenuates,
        from: "refraction",
        on: "prefilter",
        why: "the prefilter level is roughness * clamp(ior * 2 - 2, 0, 1), so ior 1 flattens Blur while frosted backdrop still selects the blurred source [expose]",
    },
];

/// A stage as the file carries it: a colour stage adds where it may be
/// written and how many of it one material may hold, from the chain table.
#[derive(Serialize)]
struct StageRecord {
    #[serde(flatten)]
    stage: &'static Stage,
    #[serde(skip_serializing_if = "Option::is_none")]
    placements: Option<Vec<&'static str>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    instances: Option<usize>,
}

/// The default order of each chain, as optic ids keyed by site id.
struct DefaultChains;

impl Serialize for DefaultChains {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(chains::Site::ALL.len()))?;
        for site in chains::Site::ALL {
            let order: Vec<&str> = chains::default_order(site)
                .iter()
                .map(|kind| kind.name())
                .collect();
            map.serialize_entry(site.name(), &order)?;
        }
        map.end()
    }
}

#[derive(Serialize)]
struct Schema {
    version: u32,
    sites: &'static [Site],
    stages: Vec<StageRecord>,
    interactions: &'static [Interaction],
    chains: DefaultChains,
}

/// The schema's version: 2 since sites `behind` and `attenuation` became
/// `transmit`, `post` became `film`, and selectors gave way to placements.
pub const VERSION: u32 = 2;

/// The schema as `resources/materials/pipeline.json` carries it: the three
/// tables, each colour stage's placements and instance limit, and the default
/// chains, pretty-printed with a trailing newline so the file is stable
/// across regenerations.
pub fn render_schema() -> String {
    let schema = Schema {
        version: VERSION,
        sites: SITES,
        stages: STAGES
            .iter()
            .map(|stage| {
                let placement = stage.placement();
                StageRecord {
                    stage,
                    placements: placement
                        .map(|placement| placement.sites.iter().map(|site| site.name()).collect()),
                    instances: placement.map(|placement| placement.instances),
                }
            })
            .collect(),
        interactions: INTERACTIONS,
        chains: DefaultChains,
    };
    let mut out = serde_json::to_string_pretty(&schema).expect("the schema serializes");
    out.push('\n');
    out
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, HashSet};

    use super::*;
    use crate::material::optics::ORDER;
    use crate::material::params::all_params;
    use crate::material::response_fields;

    fn all_nodes() -> HashSet<&'static str> {
        let mut nodes: HashSet<&'static str> = all_params().iter().map(|spec| spec.node).collect();
        nodes.extend(BLUR_FIELDS);
        nodes
    }

    #[test]
    fn every_parameter_is_owned_by_exactly_one_stage() {
        let mut owners: HashMap<&str, Vec<&str>> = HashMap::new();
        for stage in STAGES {
            for node in stage.owns {
                owners.entry(node).or_default().push(stage.id);
            }
        }
        let nodes = all_nodes();
        for node in &nodes {
            let who = owners.get(node).cloned().unwrap_or_default();
            assert_eq!(
                who.len(),
                1,
                "{node} must be owned by exactly one stage, owned by {who:?}"
            );
        }
        for (node, who) in &owners {
            assert!(
                nodes.contains(node),
                "{who:?} own {node}, which is not a parameter"
            );
        }
    }

    #[test]
    fn reads_cover_owns_and_name_only_parameters() {
        let nodes = all_nodes();
        for stage in STAGES {
            for node in stage.owns {
                assert!(
                    stage.reads.contains(node),
                    "{} must read what it owns ({node})",
                    stage.id
                );
            }
            for node in stage.reads {
                assert!(
                    nodes.contains(node),
                    "{} reads {node}, which is not a parameter",
                    stage.id
                );
            }
        }
    }

    #[test]
    fn responses_name_response_fields() {
        let fields: HashSet<&str> = response_fields().iter().copied().collect();
        for stage in STAGES {
            for field in stage.responses {
                assert!(
                    fields.contains(field),
                    "{} reads response field {field}, which Response lacks",
                    stage.id
                );
            }
        }
    }

    #[test]
    fn response_fields_match_the_struct() {
        // Exhaustive destructuring, no `..`: a field added to `Response` fails
        // to compile here until it is added to this pattern. That is a
        // compile-time review guard: whoever extends the pattern is looking at
        // the list below and at response_fields(), and decides whether the
        // field is live. Nothing forces the lists to grow on their own.
        let parsed: Vec<crate::material::Response> =
            knuffel::parse("pipeline.kdl", "response \"t\" { }\n").unwrap();
        let crate::material::Response {
            name: _,
            accent: _,
            attention: _,
            attention_rate: _,
            attention_travel: _,
            attention_intensity: _,
            attention_softness: _,
            attention_width: _,
            ping: _,
            done: _,
            error: _,
            ring_inset: _,
            ring_gap: _,
            ring_glow: _,
            ring_rest: _,
            ring_accent: _,
            accent_tint: _,
            key_light_accent: _,
            ring_beam_speed: _,
            ring_beam_noise: _,
            ring_beam_noise_hz: _,
            ring_beam_decay: _,
            view_tilt: _,
            view_tilt_settle: _,
            view_distance: _,
            ring_width: _,
            focus: _,
            ring_color: _,
            ring_drift_hz: _,
            ring_sweep_ms: _,
        } = parsed.into_iter().next().unwrap();
        // The live fields in struct order, one decodable KDL sample each. The
        // three retired fields (ring-inset, ring-drift-hz, ring-sweep-ms) are
        // destructured above and deliberately absent here.
        let live: &[(&str, &str)] = &[
            ("accent", "accent \"ring\""),
            ("attention", "attention \"none\""),
            ("attention-rate", "attention-rate 0.5"),
            ("attention-travel", "attention-travel 0.2"),
            ("attention-intensity", "attention-intensity 2"),
            ("attention-softness", "attention-softness 64"),
            ("attention-width", "attention-width 3"),
            ("ping", "ping \"none\""),
            ("done", "done \"none\""),
            ("error", "error \"none\""),
            ("ring-gap", "ring-gap 4"),
            ("ring-glow", "ring-glow 1"),
            ("ring-rest", "ring-rest 0.5"),
            ("ring-accent", "ring-accent 1"),
            ("accent-tint", "accent-tint 0.5"),
            ("key-light-accent", "key-light-accent 0.5"),
            ("ring-beam-speed", "ring-beam-speed 600"),
            ("ring-beam-noise", "ring-beam-noise 0.2"),
            ("ring-beam-noise-hz", "ring-beam-noise-hz 2"),
            ("ring-beam-decay", "ring-beam-decay 2000"),
            ("view-tilt", "view-tilt 10"),
            ("view-tilt-settle", "view-tilt-settle 900"),
            ("view-distance", "view-distance 6"),
            ("ring-width", "ring-width 2"),
            ("focus", "focus \"ring-light\""),
            ("ring-color", "ring-color \"#ffffff\""),
        ];
        let listed: Vec<&str> = live.iter().map(|(field, _)| *field).collect();
        assert_eq!(
            response_fields(),
            listed.as_slice(),
            "response_fields() lists the live Response fields in struct order"
        );
        for (field, line) in live {
            let kdl = format!("response \"t\" {{ {line}; }}\n");
            let parsed: Result<Vec<crate::material::Response>, _> =
                knuffel::parse("pipeline.kdl", &kdl);
            assert!(
                parsed.is_ok(),
                "{field}: sample `{line}` did not decode: {:?}",
                parsed.err()
            );
        }
    }

    #[test]
    fn the_attention_light_is_an_emissive_stage_of_its_own() {
        let light = STAGES.iter().find(|s| s.id == "attention-light").unwrap();
        assert_eq!(light.site, "emissive");
        assert!(light.animated);
        assert_eq!(
            light.responses,
            [
                "attention",
                "attention-rate",
                "attention-travel",
                "attention-intensity",
                "attention-softness",
                "attention-width",
                "accent"
            ]
        );
        // Not the key light's intensity: switching that light off must not hide
        // a window that wants attention.
        assert_eq!(light.reads, ["key-light-color", "key-light-azimuth"]);
        // The glint and the edge highlight keep the key light's direction; a
        // signal reaches them only through the accent the key light may take.
        for id in ["glint", "edge-highlight"] {
            let stage = STAGES.iter().find(|s| s.id == id).unwrap();
            assert_eq!(stage.responses, ["key-light-accent", "accent"], "{id}");
            assert!(stage.animated, "{id}");
            assert!(stage.reads.contains(&"key-light-intensity"), "{id}");
        }
    }

    #[test]
    fn every_live_response_field_drives_a_stage() {
        for field in response_fields() {
            assert!(
                STAGES.iter().any(|s| s.responses.contains(field)),
                "no stage lists response field {field}"
            );
        }
    }

    #[test]
    fn stages_are_grouped_by_site_in_site_order() {
        let site_index: HashMap<&str, usize> =
            SITES.iter().enumerate().map(|(i, s)| (s.id, i)).collect();
        let mut last = 0;
        let mut last_id = "";
        for stage in STAGES {
            let index = *site_index
                .get(stage.site)
                .unwrap_or_else(|| panic!("{} names unknown site {}", stage.id, stage.site));
            assert!(
                index >= last,
                "stage {} (site {}) comes after stage {last_id}, whose site is later",
                stage.id,
                stage.site
            );
            last = index;
            last_id = stage.id;
        }
        let ids: HashSet<&str> = STAGES.iter().map(|s| s.id).collect();
        assert_eq!(ids.len(), STAGES.len(), "stage ids are unique");
        let sites: HashSet<&str> = SITES.iter().map(|s| s.id).collect();
        assert_eq!(sites.len(), SITES.len(), "site ids are unique");
    }

    #[test]
    fn optic_stages_and_the_registry_name_the_same_optics() {
        // Membership only: `ORDER` is an inventory, and a colour stage's
        // order is its chain's.
        for name in ORDER {
            assert!(
                STAGES
                    .iter()
                    .any(|s| s.optic.map(|o| o.name) == Some(*name)),
                "optic {name} has no stage"
            );
        }
        let mut seen = HashSet::new();
        for stage in STAGES {
            if let Some(optic) = stage.optic {
                assert!(
                    ORDER.contains(&optic.name),
                    "{}: optic {} is not in ORDER",
                    stage.id,
                    optic.name
                );
                assert!(
                    seen.insert(optic.name),
                    "{}: optic {} has two stages",
                    stage.id,
                    optic.name
                );
                assert_eq!(optic.program, Program::Material, "{}", stage.id);
                assert!(
                    [COLOUR_HOOK, "light", "specular"].contains(&optic.hook),
                    "{}: unknown hook {}",
                    stage.id,
                    optic.hook
                );
            }
        }
    }

    #[test]
    fn colour_stage_records_follow_the_chain_table() {
        use crate::material::chains::{default_order, Site as ChainSite, PLACEMENTS};

        // Every entry of the placement table is one colour stage record,
        // named for its optic, at the canonical site.
        for placement in PLACEMENTS {
            let name = placement.kind.name();
            let stage = STAGES
                .iter()
                .find(|s| s.id == name)
                .unwrap_or_else(|| panic!("no stage record for {name}"));
            assert_eq!(stage.site, "transmit", "{name}");
            assert_eq!(
                stage.optic,
                Some(OpticRef {
                    name,
                    hook: COLOUR_HOOK,
                    program: Program::Material,
                }),
                "{name}"
            );
            assert_eq!(stage.placement(), Some(placement), "{name}");
        }
        // And no other stage is a colour stage.
        let colour: Vec<&str> = STAGES
            .iter()
            .filter(|s| s.placement().is_some())
            .map(|s| s.id)
            .collect();
        assert_eq!(colour, ["saturation", "noise", "tint"]);
        assert_eq!(
            colour,
            default_order(ChainSite::Transmit)
                .iter()
                .map(|kind| kind.name())
                .collect::<Vec<_>>(),
            "the records sit in the default chain's order"
        );

        // The orderable sites are exactly the chains.
        let orderable: Vec<&str> = SITES.iter().filter(|s| s.orderable).map(|s| s.id).collect();
        assert_eq!(
            orderable,
            ChainSite::ALL.map(|site| site.name()),
            "orderable sites are the three chains, in pipeline order"
        );
        for site in SITES.iter().filter(|s| s.orderable) {
            assert_eq!(site.law, Law::Sequence, "{}", site.id);
        }

        // What the file carries for them.
        let value: serde_json::Value = serde_json::from_str(&render_schema()).unwrap();
        let record = |id: &str| {
            value["stages"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["id"] == id)
                .unwrap()
                .clone()
        };
        assert_eq!(
            record("noise")["placements"],
            serde_json::json!(["source", "transmit", "film"])
        );
        assert_eq!(record("noise")["instances"], 4);
        for id in ["saturation", "tint"] {
            assert_eq!(record(id)["placements"], serde_json::json!(["transmit"]));
            assert_eq!(record(id)["instances"], 1, "{id}");
        }
        for stage in STAGES.iter().filter(|s| s.placement().is_none()) {
            let record = record(stage.id);
            assert!(record.get("placements").is_none(), "{}", stage.id);
            assert!(record.get("instances").is_none(), "{}", stage.id);
        }
        assert_eq!(
            value["chains"],
            serde_json::json!({
                "source": [],
                "transmit": ["saturation", "noise", "tint"],
                "film": [],
            })
        );
        // The chains object lists the sites in pipeline order.
        let text = render_schema();
        let at = |key: &str| text.rfind(&format!("\"{key}\": [")).unwrap();
        assert!(at("source") < at("transmit") && at("transmit") < at("film"));
    }

    #[test]
    fn taps_stages_read_the_prefilter_controls() {
        // Every tap samples the prefiltered background, whose level the
        // prefilter stage's controls select.
        let prefilter = STAGES.iter().find(|s| s.id == "prefilter").unwrap();
        for stage in STAGES.iter().filter(|s| s.site == "taps") {
            for node in prefilter.owns {
                assert!(
                    stage.reads.contains(node),
                    "{}: its taps sample the prefilter, so it reads {node}",
                    stage.id
                );
            }
        }
    }

    #[test]
    fn interactions_name_two_distinct_stages() {
        let ids: HashSet<&str> = STAGES.iter().map(|s| s.id).collect();
        for edge in INTERACTIONS {
            assert!(
                ids.contains(edge.from),
                "interaction from unknown stage {}",
                edge.from
            );
            assert!(
                ids.contains(edge.on),
                "interaction on unknown stage {}",
                edge.on
            );
            assert_ne!(edge.from, edge.on, "an interaction needs two stages");
            assert!(
                edge.why.ends_with("[expose]")
                    || edge.why.ends_with("[alternative]")
                    || edge.why.ends_with("[drop]"),
                "{} -> {}: why must end with a [decision]",
                edge.from,
                edge.on
            );
        }
    }

    #[test]
    fn todays_shape() {
        assert_eq!(
            SITES.iter().map(|s| s.id).collect::<Vec<_>>(),
            [
                "source",
                "normal",
                "taps",
                "transmit",
                "within",
                "specular",
                "emissive",
                "encode",
                "film",
                "background-effect",
            ]
        );
        let at = |site: &str| -> Vec<&str> {
            STAGES
                .iter()
                .filter(|s| s.site == site)
                .map(|s| s.id)
                .collect()
        };
        // The fixed stages of the source site; the source chain's noise
        // layers are written ahead of them.
        assert_eq!(at("source"), ["blur", "prefilter"]);
        assert_eq!(at("transmit"), ["saturation", "noise", "tint"]);
        assert!(
            at("film").is_empty(),
            "film holds only what a chain puts there"
        );
        let noise = STAGES.iter().find(|s| s.id == "noise").unwrap();
        assert_eq!(
            noise.owns,
            ["noise", "noise type=", "noise scale=", "noise slot="]
        );
        let hooks: Vec<(&str, &str)> = STAGES
            .iter()
            .filter_map(|s| s.optic.map(|o| (s.id, o.hook)))
            .collect();
        assert_eq!(
            hooks,
            [
                ("saturation", "colour"),
                ("noise", "colour"),
                ("tint", "colour"),
                ("aurora", "light"),
                ("reflection", "specular"),
                ("edge-highlight", "specular"),
                ("iridescence", "specular"),
            ]
        );
        assert_eq!(INTERACTIONS.len(), 1);
        assert_eq!(
            (
                INTERACTIONS[0].kind,
                INTERACTIONS[0].from,
                INTERACTIONS[0].on
            ),
            (Kind::Attenuates, "refraction", "prefilter")
        );
        let refraction = STAGES.iter().find(|s| s.id == "refraction").unwrap();
        assert!(
            refraction.owns.contains(&"thickness"),
            "refraction owns thickness (its Depth control)"
        );
        let slab = STAGES.iter().find(|s| s.id == "slab").unwrap();
        assert!(slab.reads.contains(&"thickness") && !slab.owns.contains(&"thickness"));
        let reflection = STAGES.iter().find(|s| s.id == "reflection").unwrap();
        assert_eq!(reflection.owns, ["reflection"]);
        for node in ["attenuation-color", "attenuation-distance", "bevel"] {
            assert!(
                reflection.reads.contains(&node),
                "reflection edge light reads {node}"
            );
        }
        assert_eq!(reflection.responses, ["accent-tint", "accent"]);
        assert!(reflection.animated);
    }

    #[test]
    fn schema_renders_stably_with_a_trailing_newline() {
        let once = render_schema();
        assert_eq!(once, render_schema(), "two renders are identical");
        assert!(once.ends_with('\n'));
        let value: serde_json::Value = serde_json::from_str(&once).unwrap();
        assert_eq!(value["version"], 2);
        assert_eq!(
            value.as_object().unwrap().keys().collect::<Vec<_>>(),
            ["chains", "interactions", "sites", "stages", "version"]
        );
        assert_eq!(value["sites"][0]["id"], "source");
        assert_eq!(value["sites"][0]["orderable"], true);
        assert_eq!(value["sites"][1]["orderable"], false);
        let noise = value["stages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == "noise")
            .unwrap();
        assert_eq!(
            noise["optic"],
            serde_json::json!({"name": "noise", "hook": "colour", "program": "material"})
        );
        assert!(!once.contains("selector"), "selectors are gone");
        assert!(!once.contains("noise site="), "so is the site parameter");
        let slab = value["stages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == "slab")
            .unwrap();
        assert!(
            slab.get("optic").is_none(),
            "a stage without an optic omits the field rather than writing null"
        );
        let encode = value["stages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == "encode")
            .unwrap();
        assert!(encode.get("optic").is_none());
        assert_eq!(value["interactions"][0]["kind"], "attenuates");
    }

    #[test]
    fn material_pipeline_schema_matches_the_file() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../resources/materials/pipeline.json");
        let expected = render_schema();
        if std::env::var_os("MATERIAL_DOCS_UPDATE").is_some() {
            std::fs::write(&path, &expected).unwrap();
            return;
        }
        let actual = std::fs::read_to_string(&path).unwrap_or_default();
        assert_eq!(
            actual, expected,
            "resources/materials/pipeline.json is stale; rerun with MATERIAL_DOCS_UPDATE=1"
        );
    }
}
