//! `noise <amount> type=<type> scale=<px> slot=<n>`, a colour stage with up to four layers per
//! material: grain on the shared backdrop (`source`), the transmitted colour (`transmit`) or
//! the encoded glass (`film`), by the chain block it is written in. Neutral at amount 0.

use std::str::FromStr;

use knuffel::errors::DecodeError;

use crate::material::chains::{Chains, ColourStage, Site};
use crate::material::params::{ParamKind, ParamSpec};
use crate::FloatOrInt;

/// The grain pattern `noise` renders with. `White` is the original per-pixel
/// uniform hash; `Fine` is its high-pass, bell-shaped form; `Lightness`
/// applies `Fine` to Oklab lightness so chroma and hue hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum NoiseType {
    #[default]
    White = 0,
    Fine = 1,
    Lightness = 2,
}

impl NoiseType {
    pub const NAMES: &'static [&'static str] = &["white", "fine", "lightness"];
}

impl FromStr for NoiseType {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        match s {
            "white" => Ok(Self::White),
            "fine" => Ok(Self::Fine),
            "lightness" => Ok(Self::Lightness),
            _ => Err(format!("unknown NoiseType value: {s}")),
        }
    }
}

/// How many `noise` layers one material may write across its chains, and the
/// number of seed slots in each namespace
/// (`docs/materials/glass-optics.md#noise-layers`).
pub const NOISE_LAYERS: usize = 4;

/// A layer's seed slot, 0 to `NOISE_LAYERS - 1`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct NoiseSlot(pub u8);

impl NoiseSlot {
    pub const MAX: u8 = NOISE_LAYERS as u8 - 1;
    /// What a slot the decoder refused decodes to. `Chains::resolve` rejects
    /// a definition holding one.
    pub const REFUSED: u8 = u8::MAX;
}

impl<S: knuffel::traits::ErrorSpan> knuffel::DecodeScalar<S> for NoiseSlot {
    fn type_check(
        type_name: &Option<knuffel::span::Spanned<knuffel::ast::TypeName, S>>,
        ctx: &mut knuffel::decode::Context<S>,
    ) {
        if let Some(type_name) = &type_name {
            ctx.emit_error(DecodeError::unexpected(
                type_name,
                "type name",
                "no type name expected for this node",
            ));
        }
    }

    fn raw_decode(
        val: &knuffel::span::Spanned<knuffel::ast::Literal, S>,
        ctx: &mut knuffel::decode::Context<S>,
    ) -> Result<Self, DecodeError<S>> {
        let slot = match &**val {
            knuffel::ast::Literal::Int(value) => i32::try_from(value)
                .ok()
                .and_then(|v| u8::try_from(v).ok())
                .filter(|v| *v <= Self::MAX),
            _ => None,
        };
        match slot {
            Some(slot) => Ok(Self(slot)),
            None => {
                ctx.emit_error(DecodeError::conversion(
                    val,
                    format!("slot must be a whole number from 0 to {}", Self::MAX),
                ));
                Ok(Self(Self::REFUSED))
            }
        }
    }
}

/// A layer's written `slot=`, or none where the property is omitted. Its own
/// type because an optional property decodes a written `null` as omitted,
/// and only an omitted slot is allocated.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SlotPin(pub Option<NoiseSlot>);

impl<S: knuffel::traits::ErrorSpan> knuffel::DecodeScalar<S> for SlotPin {
    fn type_check(
        type_name: &Option<knuffel::span::Spanned<knuffel::ast::TypeName, S>>,
        ctx: &mut knuffel::decode::Context<S>,
    ) {
        NoiseSlot::type_check(type_name, ctx);
    }

    fn raw_decode(
        val: &knuffel::span::Spanned<knuffel::ast::Literal, S>,
        ctx: &mut knuffel::decode::Context<S>,
    ) -> Result<Self, DecodeError<S>> {
        NoiseSlot::raw_decode(val, ctx).map(|slot| Self(Some(slot)))
    }
}

/// `noise <amount> type=<type> scale=<px> slot=<n>`, one layer of a chain block.
///
/// The type and scale do nothing while the amount is zero, so they ride the
/// node they depend on, as `distortion` carries `scale=`. An omitted type is
/// `white` and an omitted scale 1. An omitted slot takes the lowest seed slot
/// no explicit layer of its namespace claims.
#[derive(knuffel::Decode, Debug, Clone, Copy, PartialEq)]
pub struct Noise {
    #[knuffel(argument)]
    pub amount: FloatOrInt<0, 1>,
    #[knuffel(property(name = "type"), str)]
    pub kind: Option<NoiseType>,
    /// Grain cell size in physical output pixels; 1 is per-pixel grain.
    #[knuffel(property)]
    pub scale: Option<FloatOrInt<1, 16>>,
    #[knuffel(property, default)]
    pub slot: SlotPin,
}

/// One noise layer of a chain, every property resolved.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResolvedNoiseLayer {
    /// `None` only on the layer an absent `transmit` block supplies when the
    /// glass writes no noise stage: it inherits the global `blur` block's
    /// amount while backdrop blur is effective and is 0 otherwise. The
    /// renderer's optic applies the rule. A written layer never inherits.
    pub amount: Option<f64>,
    pub kind: NoiseType,
    pub scale: f64,
    /// The seed slot within the layer's namespace (`source`, or `transmit`
    /// and `film` together).
    pub slot: u8,
}

/// One `source` layer as the output's grain pass applies it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BackdropLayer {
    pub amount: f64,
    pub kind: NoiseType,
    pub scale: f64,
    /// The seed slot, independent of the layer's place in the list.
    pub slot: u8,
}

/// The grain an output's effect buffer applies: the `source` chain's layers,
/// in order with their seed slots, that every material writing one agrees on.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BackdropGrain {
    pub layers: [Option<BackdropLayer>; NOISE_LAYERS],
}

impl BackdropGrain {
    fn of(chains: &Chains) -> Option<Self> {
        let mut layers = [None; NOISE_LAYERS];
        for (place, layer) in layers.iter_mut().zip(chains.noise(Site::Source)) {
            *place = Some(BackdropLayer {
                amount: layer
                    .amount
                    .expect("a source layer is written, so it has an amount"),
                kind: layer.kind,
                scale: layer.scale,
                slot: layer.slot,
            });
        }
        layers[0].is_some().then_some(Self { layers })
    }
}

impl std::fmt::Display for BackdropGrain {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[")?;
        for (i, layer) in self.layers.iter().flatten().enumerate() {
            if i > 0 {
                f.write_str(", ")?;
            }
            write!(
                f,
                "{} {}",
                layer.amount,
                NoiseType::NAMES[layer.kind as usize]
            )?;
            if layer.scale != 1. {
                write!(f, " scale {}", layer.scale)?;
            }
            write!(f, " slot {}", layer.slot)?;
        }
        f.write_str("]")
    }
}

/// The source grain the material table agrees on: `None` when no material
/// writes a `source` layer, the agreed list otherwise, and an error naming the
/// first two materials that disagree. Grain is applied to the output's shared
/// backdrop buffers, so there is one setting per output and no per-material
/// value to fall back on. A material whose definition was rejected, for its
/// chains or anything else, takes no part: its own error is already reported.
pub fn backdrop_grain(
    materials: &[crate::material::Material],
) -> Result<Option<BackdropGrain>, String> {
    let mut agreed: Option<(&str, BackdropGrain)> = None;
    for material in materials {
        if material.validate().is_err() {
            continue;
        }
        let Ok(chains) = Chains::resolve(&material.glass) else {
            continue;
        };
        let Some(grain) = BackdropGrain::of(&chains) else {
            continue;
        };
        match agreed {
            None => agreed = Some((&material.name, grain)),
            Some((first, g)) if g != grain => {
                return Err(format!(
                    "materials \"{first}\" and \"{}\" write different `source` noise \
                     ({g}, {grain}); source grain is one setting per output",
                    material.name,
                ));
            }
            Some(_) => {}
        }
    }
    Ok(agreed.map(|(_, grain)| grain))
}

/// The first transmit-chain noise layer, the one the parameter table reads.
fn first_transmit_layer(chains: &Chains) -> Option<&ResolvedNoiseLayer> {
    chains.transmit.iter().find_map(|stage| match stage {
        ColourStage::Noise(layer) => Some(layer),
        _ => None,
    })
}

pub fn params() -> Vec<ParamSpec> {
    vec![
        ParamSpec {
            node: "noise",
            kind: ParamKind::inherit::<FloatOrInt<0, 1>>(),
            write: |v| format!("transmit {{ saturation 1; noise {v}; tint; }}"),
            read: Some(|g| first_transmit_layer(&g.chains).and_then(|layer| layer.amount)),
        },
        ParamSpec {
            node: "noise type=",
            kind: ParamKind::Enum {
                default: "white",
                variants: NoiseType::NAMES,
            },
            write: |v| format!("transmit {{ saturation 1; noise 0.5 type=\"{v}\"; tint; }}"),
            read: None,
        },
        ParamSpec {
            node: "noise scale=",
            kind: ParamKind::float::<FloatOrInt<1, 16>>(1., "px"),
            write: |v| format!("transmit {{ saturation 1; noise 0.5 scale={v}; tint; }}"),
            read: Some(|g| Some(first_transmit_layer(&g.chains).map_or(1., |layer| layer.scale))),
        },
        ParamSpec {
            node: "noise slot=",
            kind: ParamKind::IntegerOrAuto {
                min: 0,
                max: NoiseSlot::MAX,
            },
            write: |v| format!("transmit {{ saturation 1; noise 0.5 slot={v}; tint; }}"),
            read: Some(|g| first_transmit_layer(&g.chains).map(|layer| f64::from(layer.slot))),
        },
    ]
}
