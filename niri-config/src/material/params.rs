//! Parameter metadata: the facts the docs table and the parser share.
//!
//! The table they render: `docs/materials/material-config.md`.

use super::{Milli, Positive, ResolvedGlass};
use crate::appearance::Color;
use crate::FloatOrInt;

/// The parse-time bounds of a scalar parameter type, as the type declares
/// them. The docs table and the parser test read these so a range can only
/// be written once, on the type.
pub trait Bounded {
    const MIN: f64;
    const MAX: f64;
    /// Whether `MIN` itself is rejected (`Positive`).
    const MIN_EXCLUSIVE: bool = false;
}

impl<const MIN: i32, const MAX: i32> Bounded for FloatOrInt<MIN, MAX> {
    const MIN: f64 = MIN as f64;
    const MAX: f64 = MAX as f64;
}

impl<const MIN_MILLI: i32, const MAX_MILLI: i32> Bounded for Milli<MIN_MILLI, MAX_MILLI> {
    const MIN: f64 = MIN_MILLI as f64 / 1000.;
    const MAX: f64 = MAX_MILLI as f64 / 1000.;
}

impl<const MAX: i32> Bounded for Positive<MAX> {
    const MIN: f64 = 0.;
    const MAX: f64 = MAX as f64;
    const MIN_EXCLUSIVE: bool = true;
}

/// What kind of value a parameter takes, with its default and bounds taken
/// from the resolved type and the bound type rather than typed by hand.
#[derive(Debug, Clone, PartialEq)]
pub enum ParamKind {
    Float {
        default: f64,
        min: f64,
        max: f64,
        min_exclusive: bool,
        unit: &'static str,
    },
    /// A float whose omitted value inherits (noise and saturation).
    FloatOrInherit {
        min: f64,
        max: f64,
    },
    Color {
        default: Color,
    },
    Bool {
        default: bool,
    },
    Enum {
        default: &'static str,
        variants: &'static [&'static str],
    },
    /// A whole number whose omitted value is chosen automatically
    /// (`noise slot=`: the lowest free seed slot).
    IntegerOrAuto {
        min: u8,
        max: u8,
    },
}

impl ParamKind {
    pub fn float<B: Bounded>(default: f64, unit: &'static str) -> Self {
        Self::Float {
            default,
            min: B::MIN,
            max: B::MAX,
            min_exclusive: B::MIN_EXCLUSIVE,
            unit,
        }
    }

    pub fn inherit<B: Bounded>() -> Self {
        Self::FloatOrInherit {
            min: B::MIN,
            max: B::MAX,
        }
    }
}

/// One parameter as the docs table and the parser test see it.
pub struct ParamSpec {
    /// The node as the table names it: `"noise"`, `"noise type="`,
    /// `"distortion scale="`. Words are rendered in separate backticks.
    pub node: &'static str,
    pub kind: ParamKind,
    /// The KDL line inside `glass { }` that sets this parameter to a value.
    pub write: fn(&str) -> String,
    /// The resolved value, for `Float`, `FloatOrInherit` and `IntegerOrAuto`
    /// kinds.
    pub read: Option<fn(&ResolvedGlass) -> Option<f64>>,
}

/// A number as the table prints it: integers without a decimal point, a
/// typographic minus.
fn num(v: f64) -> String {
    let s = if v.fract() == 0. {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    };
    s.replace('-', "\u{2212}")
}

fn range(min: f64, max: f64, min_exclusive: bool) -> String {
    if min_exclusive {
        format!("> {} through {}", num(min), num(max))
    } else {
        format!("{}–{}", num(min), num(max))
    }
}

fn color_hex(color: &Color) -> String {
    let [r, g, b, _] = color.to_array_unpremul();
    let channel = |c: f32| (c * 255.).round() as u8;
    format!("#{:02x}{:02x}{:02x}", channel(r), channel(g), channel(b))
}

/// Renders the Markdown parameter table `material-config.md` carries.
pub fn render_param_table(specs: &[ParamSpec]) -> String {
    let mut out = String::from(
        "| Parameter | Type | Default | Range | Unit |\n| --- | --- | --- | --- | --- |\n",
    );
    for spec in specs {
        let node = spec
            .node
            .split(' ')
            .map(|word| format!("`{word}`"))
            .collect::<Vec<_>>()
            .join(" ");
        let (ty, default, range, unit) = match &spec.kind {
            ParamKind::Float {
                default,
                min,
                max,
                min_exclusive,
                unit,
            } => (
                String::from("float"),
                num(*default),
                self::range(*min, *max, *min_exclusive),
                String::from(*unit),
            ),
            ParamKind::FloatOrInherit { min, max } => (
                String::from("float"),
                String::from("inherit"),
                self::range(*min, *max, false),
                String::from("—"),
            ),
            ParamKind::Color { default } => (
                String::from("color"),
                format!("`{}`", color_hex(default)),
                String::from("any color"),
                String::from("—"),
            ),
            ParamKind::Bool { default } => (
                String::from("bool"),
                default.to_string(),
                String::from("true / false"),
                String::from("—"),
            ),
            ParamKind::Enum { default, variants } => (
                variants
                    .iter()
                    .map(|v| format!("`{v}`"))
                    .collect::<Vec<_>>()
                    .join(" / "),
                format!("`{default}`"),
                String::from("—"),
                String::from("—"),
            ),
            ParamKind::IntegerOrAuto { min, max } => (
                String::from("integer"),
                String::from("automatic"),
                self::range(f64::from(*min), f64::from(*max), false),
                String::from("—"),
            ),
        };
        out.push_str(&format!(
            "| {node} | {ty} | {default} | {range} | {unit} |\n"
        ));
    }
    out
}

/// The core specs followed by every optic's, in render order: the whole
/// docs table.
pub fn all_params() -> Vec<ParamSpec> {
    let mut specs = super::core_params();
    specs.extend(super::optics::params());
    specs
}

#[cfg(test)]
#[allow(clippy::assertions_on_constants)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::material::{Glass, Material, Milli, Positive};
    use crate::FloatOrInt;

    #[test]
    fn bounds_follow_the_type_parameters() {
        assert_eq!(<FloatOrInt<1, 3> as Bounded>::MIN, 1.);
        assert_eq!(<FloatOrInt<1, 3> as Bounded>::MAX, 3.);
        assert!(!<FloatOrInt<1, 3> as Bounded>::MIN_EXCLUSIVE);
        assert_eq!(<Milli<0, 20> as Bounded>::MAX, 0.02);
        assert_eq!(<Positive<65535> as Bounded>::MIN, 0.);
        assert!(<Positive<65535> as Bounded>::MIN_EXCLUSIVE);
    }

    #[test]
    fn the_table_renders_one_row_per_spec_in_order() {
        let specs = [
            ParamSpec {
                node: "ior",
                kind: ParamKind::float::<FloatOrInt<1, 3>>(1.5, "—"),
                write: |v| format!("ior {v}"),
                read: Some(|g| Some(g.ior)),
            },
            ParamSpec {
                node: "offset-x",
                kind: ParamKind::float::<FloatOrInt<-64, 64>>(6., "logical px"),
                write: |v| format!("offset-x {v}"),
                read: Some(|g| Some(g.offset_x)),
            },
            ParamSpec {
                node: "attenuation-distance",
                kind: ParamKind::float::<Positive<65535>>(60., "logical px"),
                write: |v| format!("attenuation-distance {v}"),
                read: Some(|g| Some(g.attenuation_distance)),
            },
            ParamSpec {
                node: "noise type=",
                kind: ParamKind::Enum {
                    default: "white",
                    variants: &["white", "fine", "lightness"],
                },
                write: |v| format!("noise 0.5 type=\"{v}\""),
                read: None,
            },
            ParamSpec {
                node: "noise slot=",
                kind: ParamKind::IntegerOrAuto { min: 0, max: 3 },
                write: |v| format!("noise 0.5 slot={v}"),
                read: None,
            },
        ];
        let table = render_param_table(&specs);
        let expected = "\
| Parameter | Type | Default | Range | Unit |
| --- | --- | --- | --- | --- |
| `ior` | float | 1.5 | 1–3 | — |
| `offset-x` | float | 6 | −64–64 | logical px |
| `attenuation-distance` | float | 60 | > 0 through 65535 | logical px |
| `noise` `type=` | `white` / `fine` / `lightness` | `white` | — | — |
| `noise` `slot=` | integer | automatic | 0–3 | — |
";
        assert_eq!(table, expected);
    }

    #[test]
    fn material_parameter_table_matches_the_docs() {
        let path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../docs/materials/material-config.md");
        let doc = std::fs::read_to_string(&path).unwrap();
        let begin = "<!-- params:begin -->";
        let end = "<!-- params:end -->";
        let a = doc.find(begin).expect("begin marker") + begin.len();
        let b = doc.find(end).expect("end marker");
        let expected = format!("\n{}\n", render_param_table(&all_params()));
        if std::env::var_os("MATERIAL_DOCS_UPDATE").is_some() {
            std::fs::write(&path, format!("{}{}{}", &doc[..a], expected, &doc[b..])).unwrap();
            return;
        }
        assert_eq!(
            &doc[a..b],
            expected,
            "material-config.md parameter table is stale; rerun with MATERIAL_DOCS_UPDATE=1"
        );
    }

    #[test]
    fn material_parameter_specs_match_the_parser() {
        /// Decodes one `glass { <line> }` node and resolves it. Scalar
        /// bounds only: `Material::validate` is not run.
        fn glass_with(line: &str) -> Result<crate::material::ResolvedGlass, String> {
            let body = if line.is_empty() {
                String::new()
            } else {
                format!("{line};")
            };
            let mut nodes: Vec<Glass> =
                knuffel::parse("spec.kdl", &format!("glass {{ {body} }}\n"))
                    .map_err(|err| format!("{:?}", miette::Report::new(err)))?;
            let material = Material {
                name: String::from("t"),
                glass: nodes.remove(0),
                responses: Vec::new(),
            };
            Ok(material.resolve().glass)
        }

        let neutral = glass_with("").unwrap();
        for spec in all_params() {
            let node = spec.node;
            let write = spec.write;
            let (bounds, default) = match spec.kind {
                ParamKind::Float {
                    default,
                    min,
                    max,
                    min_exclusive,
                    ..
                } => (Some((min, max, min_exclusive)), Some(default)),
                ParamKind::FloatOrInherit { min, max } => (Some((min, max, false)), None),
                ParamKind::Enum { variants, .. } => {
                    for variant in variants {
                        glass_with(&write(variant))
                            .unwrap_or_else(|e| panic!("{node} {variant}: {e}"));
                    }
                    assert!(glass_with(&write("nope")).is_err(), "{node} accepted nope");
                    (None, None)
                }
                ParamKind::Bool { .. } => {
                    for v in ["true", "false"] {
                        glass_with(&write(v)).unwrap_or_else(|e| panic!("{node} {v}: {e}"));
                    }
                    (None, None)
                }
                ParamKind::Color { .. } => {
                    glass_with(&write("#123456")).unwrap_or_else(|e| panic!("{node}: {e}"));
                    (None, None)
                }
                ParamKind::IntegerOrAuto { min, max } => {
                    let read = spec.read.expect("an integer spec reads back");
                    for v in [min, max] {
                        let glass = glass_with(&write(&v.to_string()))
                            .unwrap_or_else(|e| panic!("{node} {v}: {e}"));
                        assert_eq!(read(&glass), Some(f64::from(v)), "{node} {v}");
                    }
                    let above = (u32::from(max) + 1).to_string();
                    let below = (i32::from(min) - 1).to_string();
                    let between = format!("{min}.5");
                    for v in [above.as_str(), below.as_str(), between.as_str()] {
                        let err = glass_with(&write(v))
                            .err()
                            .unwrap_or_else(|| panic!("{node} accepted {v}"));
                        assert!(err.contains("must be a whole number"), "{node} {v}: {err}");
                    }
                    // Omitted, the value is allocated: the lowest free one.
                    assert_eq!(read(&neutral), Some(f64::from(min)), "{node} omitted");
                    (None, None)
                }
            };
            let Some((min, max, min_exclusive)) = bounds else {
                continue;
            };
            let read = spec
                .read
                .unwrap_or_else(|| panic!("{node}: float spec without read"));
            for v in [min, max] {
                if v == min && min_exclusive {
                    continue;
                }
                let glass = glass_with(&write(&v.to_string()))
                    .unwrap_or_else(|e| panic!("{node} {v}: {e}"));
                assert_eq!(read(&glass), Some(v), "{node} {v} did not read back");
            }
            let below = if min_exclusive { min } else { min - 0.001 };
            for v in [max + 0.001, below] {
                let err = glass_with(&write(&v.to_string()))
                    .err()
                    .unwrap_or_else(|| panic!("{node} accepted {v}"));
                assert!(err.contains("must be"), "{node} {v}: {err}");
            }
            assert_eq!(read(&neutral), default, "{node} omitted default");
        }
    }
}
