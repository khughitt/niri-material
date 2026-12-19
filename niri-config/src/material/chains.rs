//! Colour chains: the ordered colour stages of a glass definition, the blocks
//! they are written in, and the one table of what may sit where
//! (`docs/materials/material-config.md`, colour chains).
//!
//! A `source`, `transmit` or `film` block lists its stages in the order they
//! apply. A written block is exactly what it lists; an absent block is that
//! chain's default. `Chains::resolve` is the single place a glass definition's
//! chains are validated and resolved.

use knuffel::errors::DecodeError;

use super::optics::noise::{Noise, NoiseSlot, NoiseType, ResolvedNoiseLayer, NOISE_LAYERS};
use super::optics::saturation::{ResolvedSaturation, SaturationNode};
use super::Glass;

/// The three points a colour stage may act at, in pipeline order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Site {
    /// The sharp backdrop texture before blur, one setting per output.
    Source,
    /// The linear transmitted colour after the taps.
    Transmit,
    /// The encoded glass over all light.
    Film,
}

impl Site {
    pub const ALL: [Site; 3] = [Site::Source, Site::Transmit, Site::Film];

    pub const fn name(self) -> &'static str {
        match self {
            Site::Source => "source",
            Site::Transmit => "transmit",
            Site::Film => "film",
        }
    }
}

/// The colour stages that exist.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StageKind {
    Saturation,
    Noise,
    Tint,
}

impl StageKind {
    pub const fn name(self) -> &'static str {
        match self {
            StageKind::Saturation => "saturation",
            StageKind::Noise => "noise",
            StageKind::Tint => "tint",
        }
    }
}

/// Where one colour stage may sit and how many of it a material may hold
/// across its three chains.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placement {
    pub kind: StageKind,
    pub sites: &'static [Site],
    pub instances: usize,
}

/// The placement table. An entry means code and evidence exist for it.
pub const PLACEMENTS: &[Placement] = &[
    Placement {
        kind: StageKind::Saturation,
        sites: &[Site::Transmit],
        instances: 1,
    },
    Placement {
        kind: StageKind::Noise,
        sites: &[Site::Source, Site::Transmit, Site::Film],
        instances: NOISE_LAYERS,
    },
    Placement {
        kind: StageKind::Tint,
        sites: &[Site::Transmit],
        instances: 1,
    },
];

/// The stages an absent block stands for.
pub const fn default_order(site: Site) -> &'static [StageKind] {
    match site {
        Site::Transmit => &[StageKind::Saturation, StageKind::Noise, StageKind::Tint],
        Site::Source | Site::Film => &[],
    }
}

/// The seed namespaces: `source` layers grain the output's shared buffer, so
/// their slots are apart from the material's own `transmit` and `film` layers.
const SEED_NAMESPACES: [&[Site]; 2] = [&[Site::Source], &[Site::Transmit, Site::Film]];

/// One stage as written in a chain block.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum StageNode {
    Saturation(SaturationNode),
    Noise(Noise),
    Tint,
}

impl StageNode {
    pub const fn kind(&self) -> StageKind {
        match self {
            StageNode::Saturation(_) => StageKind::Saturation,
            StageNode::Noise(_) => StageKind::Noise,
            StageNode::Tint => StageKind::Tint,
        }
    }
}

/// A written `source`, `transmit` or `film` block: its stages in order. A
/// block with no stage is still a written block.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ChainBlock {
    pub stages: Vec<StageNode>,
    /// The decoder reported something in the block and read on, so `stages`
    /// is not what was written. `Chains::resolve` rejects the definition.
    pub refused: bool,
}

#[derive(knuffel::Decode)]
struct TintNode {}

impl<S: knuffel::traits::ErrorSpan> knuffel::Decode<S> for ChainBlock {
    fn decode_node(
        node: &knuffel::ast::SpannedNode<S>,
        ctx: &mut knuffel::decode::Context<S>,
    ) -> Result<Self, DecodeError<S>> {
        let chain = node.node_name.escape_default().to_string();
        let mut refused = false;
        if let Some(type_name) = &node.type_name {
            refused = true;
            ctx.emit_error(DecodeError::unexpected(
                type_name,
                "type name",
                "no type name expected for this node",
            ));
        }
        for arg in &node.arguments {
            refused = true;
            ctx.emit_error(DecodeError::unexpected(
                &arg.literal,
                "argument",
                format!("`{chain}` takes its stages as children, not arguments"),
            ));
        }
        for key in node.properties.keys() {
            refused = true;
            ctx.emit_error(DecodeError::unexpected(
                key,
                "property",
                format!("unexpected property `{}`", key.escape_default()),
            ));
        }

        let mut stages = Vec::new();
        for child in node.children() {
            match &**child.node_name {
                "saturation" => {
                    stages.push(StageNode::Saturation(SaturationNode::decode_node(
                        child, ctx,
                    )?));
                }
                "noise" => {
                    let site = child.properties.keys().find(|key| &****key == "site");
                    if let Some(key) = site {
                        refused = true;
                        ctx.emit_error(DecodeError::unexpected(
                            key,
                            "property",
                            "`site=` was replaced by the block a noise layer is written in \
                             (`source`, `transmit` or `film`)",
                        ));
                        continue;
                    }
                    stages.push(StageNode::Noise(Noise::decode_node(child, ctx)?));
                }
                "tint" => {
                    TintNode::decode_node(child, ctx)?;
                    stages.push(StageNode::Tint);
                }
                other => {
                    refused = true;
                    ctx.emit_error(DecodeError::unexpected(
                        &child.node_name,
                        "node",
                        format!(
                            "unknown colour stage `{}` in `{chain}`; \
                             the stages are `saturation`, `noise` and `tint`",
                            other.escape_default()
                        ),
                    ));
                }
            }
        }
        Ok(Self { stages, refused })
    }
}

/// A `noise` or `saturation` node written directly under `glass`, the form
/// before chain blocks. It decodes to nothing and reports where the stage is
/// written now.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct FlatStage;

impl<S: knuffel::traits::ErrorSpan> knuffel::Decode<S> for FlatStage {
    fn decode_node(
        node: &knuffel::ast::SpannedNode<S>,
        ctx: &mut knuffel::decode::Context<S>,
    ) -> Result<Self, DecodeError<S>> {
        let message = match &**node.node_name {
            "saturation" => String::from(
                "`saturation` is a colour stage: write it inside a `transmit { }` block",
            ),
            name => format!(
                "`{}` is a colour stage: write it inside a `source {{ }}`, `transmit {{ }}` \
                 or `film {{ }}` block",
                name.escape_default()
            ),
        };
        ctx.emit_error(DecodeError::unexpected(&node.node_name, "node", message));
        Ok(Self)
    }
}

/// One colour stage with every parameter resolved.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ColourStage {
    Saturation(ResolvedSaturation),
    Noise(ResolvedNoiseLayer),
    Tint,
}

impl ColourStage {
    pub const fn kind(&self) -> StageKind {
        match self {
            ColourStage::Saturation(_) => StageKind::Saturation,
            ColourStage::Noise(_) => StageKind::Noise,
            ColourStage::Tint => StageKind::Tint,
        }
    }
}

/// A material's resolved colour chains: the single source of colour-stage order.
#[derive(Debug, Clone, PartialEq)]
pub struct Chains {
    pub source: Vec<ColourStage>,
    pub transmit: Vec<ColourStage>,
    pub film: Vec<ColourStage>,
}

impl Default for Chains {
    /// The chains of a glass that writes no block.
    fn default() -> Self {
        Self::resolve(&Glass::default()).expect("the default chains are legal")
    }
}

impl Chains {
    pub fn get(&self, site: Site) -> &[ColourStage] {
        match site {
            Site::Source => &self.source,
            Site::Transmit => &self.transmit,
            Site::Film => &self.film,
        }
    }

    fn get_mut(&mut self, site: Site) -> &mut Vec<ColourStage> {
        match site {
            Site::Source => &mut self.source,
            Site::Transmit => &mut self.transmit,
            Site::Film => &mut self.film,
        }
    }

    /// The noise layers of one chain, in order.
    pub fn noise(&self, site: Site) -> impl Iterator<Item = &ResolvedNoiseLayer> {
        self.get(site).iter().filter_map(|stage| match stage {
            ColourStage::Noise(layer) => Some(layer),
            _ => None,
        })
    }

    /// The saturation stage of the transmit chain, when it has one.
    pub fn saturation(&self) -> Option<&ResolvedSaturation> {
        self.transmit.iter().find_map(|stage| match stage {
            ColourStage::Saturation(saturation) => Some(saturation),
            _ => None,
        })
    }

    /// Validates and resolves the chain blocks of `glass`. The message of a
    /// rejected definition names the chain and the stage; the caller adds the
    /// material.
    pub fn resolve(glass: &Glass) -> Result<Chains, String> {
        resolve_with(glass, PLACEMENTS)
    }
}

fn written(glass: &Glass, site: Site) -> Option<&ChainBlock> {
    match site {
        Site::Source => glass.source.as_ref(),
        Site::Transmit => glass.transmit.as_ref(),
        Site::Film => glass.film.as_ref(),
    }
}

fn site_list(sites: &[Site]) -> String {
    let names: Vec<_> = sites
        .iter()
        .map(|site| format!("`{}`", site.name()))
        .collect();
    match names.as_slice() {
        [one] => one.clone(),
        [init @ .., last] => format!("{} or {last}", init.join(", ")),
        [] => String::new(),
    }
}

/// One stage of a chain before slots are assigned: a written node, or a
/// stage the absent block's default supplies.
#[derive(Clone, Copy)]
enum Pending<'a> {
    Written(&'a StageNode),
    Default(StageKind),
}

impl Pending<'_> {
    fn kind(&self) -> StageKind {
        match self {
            Pending::Written(node) => node.kind(),
            Pending::Default(kind) => *kind,
        }
    }

    fn explicit_slot(&self) -> Option<u8> {
        match self {
            Pending::Written(StageNode::Noise(noise)) => noise.slot.0.map(|slot| slot.0),
            _ => None,
        }
    }
}

fn resolve_with(glass: &Glass, table: &[Placement]) -> Result<Chains, String> {
    let placement = |kind: StageKind| {
        table
            .iter()
            .find(|placement| placement.kind == kind)
            .expect("every stage kind has a placement entry")
    };

    // A block the decoder reported on and read on from is not what was
    // written: the definition is rejected here too, so the checks that run on
    // accepted materials leave it out.
    for site in Site::ALL {
        if written(glass, site).is_some_and(|block| block.refused) {
            return Err(format!("{}: the block was not read whole", site.name()));
        }
    }

    for site in Site::ALL {
        let Some(block) = written(glass, site) else {
            continue;
        };
        for stage in &block.stages {
            let allowed = placement(stage.kind()).sites;
            if !allowed.contains(&site) {
                return Err(format!(
                    "{}: {} cannot be placed here; it may sit in {}",
                    site.name(),
                    stage.kind().name(),
                    site_list(allowed),
                ));
            }
        }
    }

    // Today's rule: noise inherits only when the glass writes no noise stage
    // anywhere, a zero-amount one included.
    let noise_written = Site::ALL
        .iter()
        .filter_map(|site| written(glass, *site))
        .flat_map(|block| &block.stages)
        .any(|stage| stage.kind() == StageKind::Noise);

    let pending = |site: Site| -> Vec<Pending<'_>> {
        match written(glass, site) {
            Some(block) => block.stages.iter().map(Pending::Written).collect(),
            None => default_order(site)
                .iter()
                .filter(|kind| !(noise_written && **kind == StageKind::Noise))
                .map(|kind| Pending::Default(*kind))
                .collect(),
        }
    };
    let chains = Site::ALL.map(|site| (site, pending(site)));

    // A single-instance stage is never supplied twice: once written and once
    // by an absent block's default. No precedence is inferred.
    for entry in table.iter().filter(|entry| entry.instances == 1) {
        let written_in = chains.iter().find(|(_, stages)| {
            stages
                .iter()
                .any(|s| matches!(s, Pending::Written(_)) && s.kind() == entry.kind)
        });
        let default_in = chains.iter().find(|(_, stages)| {
            stages
                .iter()
                .any(|s| matches!(s, Pending::Default(_)) && s.kind() == entry.kind)
        });
        if let (Some((written_site, _)), Some((default_site, _))) = (written_in, default_in) {
            return Err(format!(
                "{}: {} is written here and also supplied by the default `{}`; \
                 write a `{}` block",
                written_site.name(),
                entry.kind.name(),
                default_site.name(),
                default_site.name(),
            ));
        }
    }

    for entry in table {
        let count = chains
            .iter()
            .flat_map(|(_, stages)| stages)
            .filter(|stage| stage.kind() == entry.kind)
            .count();
        if count > entry.instances {
            let site = chains
                .iter()
                .rev()
                .find(|(_, stages)| stages.iter().any(|s| s.kind() == entry.kind))
                .map(|(site, _)| site.name())
                .expect("a counted stage sits in a chain");
            return Err(format!(
                "{site}: at most {} {} stage{} across `source`, `transmit` and `film`, found {count}",
                entry.instances,
                entry.kind.name(),
                if entry.instances == 1 { "" } else { "s" },
            ));
        }
    }

    // A slot the decoder refused rejects the definition here too, so the
    // checks that run on accepted materials leave it out.
    for (site, stages) in &chains {
        let refused = |stage: &Pending| {
            stage
                .explicit_slot()
                .is_some_and(|slot| slot > NoiseSlot::MAX)
        };
        if stages.iter().any(refused) {
            return Err(format!(
                "{}: a noise slot is outside 0 to {}",
                site.name(),
                NoiseSlot::MAX
            ));
        }
    }

    // Seed slots per namespace: explicit ones first, then the lowest free
    // slots in reading order.
    let mut slots: Vec<Vec<Option<u8>>> = chains
        .iter()
        .map(|(_, stages)| stages.iter().map(|stage| stage.explicit_slot()).collect())
        .collect();
    for namespace in SEED_NAMESPACES {
        let mut taken: [Option<Site>; NOISE_LAYERS] = [None; NOISE_LAYERS];
        for (site, stages) in &chains {
            if !namespace.contains(site) {
                continue;
            }
            for slot in stages.iter().filter_map(|stage| stage.explicit_slot()) {
                if let Some(first) = taken[usize::from(slot)] {
                    return Err(if first == *site {
                        format!("{}: noise slot {slot} is written twice", site.name())
                    } else {
                        format!(
                            "{}: noise slot {slot} is already used in `{}`",
                            site.name(),
                            first.name()
                        )
                    });
                }
                taken[usize::from(slot)] = Some(*site);
            }
        }
        for (index, (site, stages)) in chains.iter().enumerate() {
            if !namespace.contains(site) {
                continue;
            }
            for (position, stage) in stages.iter().enumerate() {
                if stage.kind() != StageKind::Noise || slots[index][position].is_some() {
                    continue;
                }
                let free = taken
                    .iter()
                    .position(|slot| slot.is_none())
                    .expect("the instance limit leaves a free slot");
                taken[free] = Some(*site);
                slots[index][position] = Some(free as u8);
            }
        }
    }

    let mut resolved = Chains {
        source: Vec::new(),
        transmit: Vec::new(),
        film: Vec::new(),
    };
    for (index, (site, stages)) in chains.iter().enumerate() {
        let out = resolved.get_mut(*site);
        for (position, stage) in stages.iter().enumerate() {
            out.push(match stage {
                Pending::Written(StageNode::Saturation(node)) => {
                    ColourStage::Saturation(ResolvedSaturation {
                        amount: Some(node.amount.0),
                    })
                }
                Pending::Written(StageNode::Noise(node)) => {
                    ColourStage::Noise(ResolvedNoiseLayer {
                        amount: Some(node.amount.0),
                        kind: node.kind.unwrap_or_default(),
                        scale: node.scale.map_or(1., |scale| scale.0),
                        slot: slots[index][position].expect("every noise layer has a slot"),
                    })
                }
                Pending::Written(StageNode::Tint) | Pending::Default(StageKind::Tint) => {
                    ColourStage::Tint
                }
                Pending::Default(StageKind::Saturation) => {
                    ColourStage::Saturation(ResolvedSaturation { amount: None })
                }
                Pending::Default(StageKind::Noise) => ColourStage::Noise(ResolvedNoiseLayer {
                    amount: None,
                    kind: NoiseType::White,
                    scale: 1.,
                    slot: slots[index][position].expect("every noise layer has a slot"),
                }),
            });
        }
    }
    Ok(resolved)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn glass(text: &str) -> Glass {
        let mut nodes: Vec<Glass> =
            knuffel::parse("chains.kdl", &format!("glass {{\n{text}\n}}\n"))
                .map_err(miette::Report::new)
                .unwrap();
        nodes.remove(0)
    }

    /// A table in which saturation may also sit in `film`, as it will once
    /// that placement has its evidence.
    const WITH_FILM_SATURATION: &[Placement] = &[
        Placement {
            kind: StageKind::Saturation,
            sites: &[Site::Transmit, Site::Film],
            instances: 1,
        },
        PLACEMENTS[1],
        PLACEMENTS[2],
    ];

    #[test]
    fn colour_chains_reject_a_singleton_the_default_also_supplies() {
        let err =
            resolve_with(&glass("film { saturation 0.5; }"), WITH_FILM_SATURATION).unwrap_err();
        assert_eq!(
            err,
            "film: saturation is written here and also supplied by the default `transmit`; \
             write a `transmit` block"
        );

        // Writing the block the message names resolves it.
        let chains = resolve_with(
            &glass("transmit { tint; }\nfilm { saturation 0.5; }"),
            WITH_FILM_SATURATION,
        )
        .unwrap();
        assert_eq!(chains.transmit, vec![ColourStage::Tint]);
        assert_eq!(
            chains.film,
            vec![ColourStage::Saturation(ResolvedSaturation {
                amount: Some(0.5)
            })]
        );
    }

    #[test]
    fn colour_chains_placement_table_covers_every_kind_once() {
        for kind in [StageKind::Saturation, StageKind::Noise, StageKind::Tint] {
            assert_eq!(
                PLACEMENTS.iter().filter(|entry| entry.kind == kind).count(),
                1,
                "{kind:?}"
            );
        }
        for site in Site::ALL {
            for kind in default_order(site) {
                let entry = PLACEMENTS.iter().find(|entry| entry.kind == *kind).unwrap();
                assert!(entry.sites.contains(&site), "{kind:?} in {site:?}");
            }
        }
    }
}
