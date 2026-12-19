//! `saturation <amount>`: a colour stage of the `transmit` chain,
//! `mix(luma, color, amount)` on the encoded transmitted colour. Neutral at 1.

use crate::material::params::{ParamKind, ParamSpec};
use crate::FloatOrInt;

/// The node's scalar type.
pub type Saturation = FloatOrInt<0, 3>;

/// `saturation <amount>`, as written in a `transmit` block.
#[derive(knuffel::Decode, Debug, Clone, Copy, PartialEq)]
pub struct SaturationNode {
    #[knuffel(argument)]
    pub amount: Saturation,
}

/// Final saturation state.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ResolvedSaturation {
    /// `None` only on the stage an absent `transmit` block supplies: it
    /// inherits the global `blur` block's value while backdrop blur is
    /// effective and is the neutral 1 otherwise. A written value applies
    /// regardless of either switch. The renderer's optic applies the rule.
    pub amount: Option<f64>,
}

pub fn params() -> Vec<ParamSpec> {
    vec![ParamSpec {
        node: "saturation",
        kind: ParamKind::inherit::<Saturation>(),
        write: |v| format!("transmit {{ saturation {v}; tint; }}"),
        read: Some(|g| {
            g.chains
                .saturation()
                .and_then(|saturation| saturation.amount)
        }),
    }]
}
