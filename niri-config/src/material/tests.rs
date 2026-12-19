use std::time::Duration;

use pretty_assertions::assert_eq;

use crate::*;

#[track_caller]
fn do_parse(text: &str) -> Config {
    Config::parse_mem(text)
        .map_err(miette::Report::new)
        .unwrap()
}

#[track_caller]
fn do_parse_err(text: &str) -> String {
    let err = Config::parse_mem(text).expect_err("config should have failed to parse");
    format!("{:?}", miette::Report::new(err))
}

/// Writes `files` into a fresh directory and parses the first one, so
/// `include` resolution runs against real paths. `parse_mem` cannot do
/// this: it has no directory to resolve includes against.
#[track_caller]
fn parse_files(files: &[(&str, &str)]) -> Result<Config, ConfigIncludeError> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);

    let dir = std::env::temp_dir().join(format!(
        "niri-config-material-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&dir).unwrap();

    for (name, text) in files {
        fs::write(dir.join(name), text).unwrap();
    }

    let res = Config::parse(&dir.join(files[0].0), files[0].1).config;
    let _ = fs::remove_dir_all(&dir);
    res
}

#[test]
fn every_preset_parses_alone_and_through_an_absolute_include() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../resources/materials")
        .canonicalize()
        .unwrap();
    let mut seen = Vec::new();
    for entry in fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "kdl") {
            continue;
        }
        let stem = path.file_stem().unwrap().to_str().unwrap().to_owned();
        let alone = do_parse(&fs::read_to_string(&path).unwrap());
        assert_eq!(alone.materials.len(), 1, "{stem}");
        assert_eq!(alone.materials[0].name, stem);
        // The documented use: an absolute `include` of the installed file.
        let included = parse_files(&[(
            "config.kdl",
            &format!(
                "include \"{}\"\nwindow-rule {{ match app-id=\"^x$\"; material \"{stem}\"; }}\n",
                path.display()
            ),
        )])
        .unwrap();
        assert_eq!(included.materials[0].name, stem);
        seen.push(stem);
    }
    seen.sort();
    assert!(seen.contains(&String::from("aurora")), "{seen:?}");
    assert!(seen.contains(&String::from("rainbow")), "{seen:?}");
}

#[track_caller]
fn parse_files_err(files: &[(&str, &str)]) -> String {
    let err = parse_files(files).expect_err("config should have failed to parse");
    format!("{:?}", miette::Report::new(err))
}

/// The parse error for `line` placed in the default response of an otherwise
/// empty material `tg`.
#[track_caller]
fn response_line_err(line: &str) -> String {
    parse_files_err(&[(
        "config.kdl",
        &format!(r#"material "tg" {{ glass {{}}; response "default" {{ {line} }}; }}"#),
    )])
}

#[test]
fn signal_block_and_matches_parse() {
    let parsed = parse_files(&[(
        "config.kdl",
        r##"
            signal {
                motion "reduced"
            }

            animations {
                material-signal { duration-ms 250; curve "ease-out-quad"; }
            }

            window-rule {
                match signal-source="^familiar$" signal-tag="^cats/"
                opacity 0.9
            }
            "##,
    )])
    .unwrap();

    assert_eq!(parsed.signal.motion, crate::SignalMotionPolicy::Reduced);
    assert_eq!(
        parsed.animations.material_signal.0.kind,
        crate::animations::Kind::Easing(crate::animations::EasingParams {
            duration_ms: 250,
            curve: crate::animations::Curve::EaseOutQuad,
        })
    );
    let m = &parsed.window_rules[0].matches[0];
    assert!(m.signal_source.as_ref().unwrap().0.is_match("familiar"));
    assert!(m.signal_tag.as_ref().unwrap().0.is_match("cats/ginger"));
}

#[test]
fn signal_motion_defaults_to_full() {
    let parsed = parse_files(&[("config.kdl", "")]).unwrap();
    assert_eq!(parsed.signal.motion, crate::SignalMotionPolicy::Full);
    assert_eq!(
        parsed.animations.material_signal.0.kind,
        crate::animations::Kind::Easing(crate::animations::EasingParams {
            duration_ms: 400,
            curve: crate::animations::Curve::EaseOutCubic,
        })
    );
}

#[test]
fn signal_motion_rejects_unknown_value() {
    let err = parse_files_err(&[("config.kdl", "signal { motion \"loud\"\n}")]);
    assert!(err.contains("unknown"), "{err}");
}

#[test]
fn response_blocks_resolve_with_inheritance() {
    let parsed = parse_files(&[(
        "config.kdl",
        r##"
            material "tg" {
                glass { bevel 12; offset-x 0; offset-y 0; }
                response "default" {
                    accent "ring"
                    attention "rim-orbit"
                    ping "ripple"
                    done "sweep"
                    error "flash"
                    ring-gap 6
                    ring-width 2
                }
                response "loud" {
                    attention "ring-pulse"
                }
            }
            window-rule {
                match app-id="^kitty$"
                material "tg" response="loud"
            }
            "##,
    )])
    .unwrap();

    let m = parsed.materials[0].resolve();
    let loud = m.response(Some("loud"));
    assert_eq!(loud.attention, crate::AttentionResponse::RingPulse);
    assert_eq!(loud.accent, crate::AccentResponse::Ring);
    assert_eq!(loud.done, crate::ImpulseResponse::Sweep);
    assert_eq!(loud.ring_gap, 6.);
    let r = parsed.window_rules[0].material.as_ref().unwrap();
    assert_eq!(r.name, "tg");
    assert_eq!(r.response.as_deref(), Some("loud"));
}

#[test]
fn material_without_response_block_gets_builtin_default() {
    let parsed = parse_files(&[("config.kdl", r#"material "tg" { glass {}; }"#)]).unwrap();
    let d = parsed.materials[0].resolve().response(None);
    assert_eq!(d.accent, crate::AccentResponse::Ring);
    assert_eq!(d.attention, crate::AttentionResponse::RimOrbit);
    assert_eq!(d.ping, crate::ImpulseResponse::Ripple);
    assert_eq!(d.done, crate::ImpulseResponse::Sweep);
    assert_eq!(d.error, crate::ImpulseResponse::Flash);
    assert_eq!((d.ring_gap, d.ring_width), (8., 2.6));
}

#[test]
fn focus_response_fields_parse_and_default() {
    let parsed = parse_files(&[(
        "config.kdl",
        r##"
            material "tg" {
                glass { light-ior 3; }
                response "default" {
                    focus "none"
                    ring-color "#ff8800"
                    ring-beam-speed 600
                }
                response "still" { ring-beam-speed 0; }
            }
            "##,
    )])
    .unwrap();
    let m = parsed.materials[0].resolve();
    assert_eq!(m.glass.light_ior, 3.);
    let d = m.response(None);
    assert_eq!(d.focus, crate::FocusResponse::None);
    assert_eq!(
        d.ring_color,
        Color::from_rgba8_unpremul(0xff, 0x88, 0x00, 0xff)
    );
    assert_eq!(d.ring_beam_speed, 600.);
    let still = m.response(Some("still"));
    assert_eq!(
        still.focus,
        crate::FocusResponse::None,
        "inherited from default"
    );
    assert_eq!(still.ring_beam_speed, 0.);

    let builtin = parse_files(&[("config.kdl", r#"material "tg" { glass {}; }"#)])
        .unwrap()
        .materials[0]
        .resolve();
    let b = builtin.response(None);
    assert_eq!(b.focus, crate::FocusResponse::RingLight);
    assert_eq!(
        b.ring_color,
        Color::from_rgba8_unpremul(0xcc, 0xcc, 0xff, 0xff)
    );
    assert_eq!(b.ring_beam_speed, 300.);
    assert_eq!((b.ring_gap, b.ring_width), (8., 2.6));
    assert_eq!(builtin.glass.light_ior, 6.);
}

#[test]
fn key_light_resolves_and_defaults_to_white_from_the_top_left() {
    let written = do_parse(
        r##"material "sun" { glass { key-light-color "#ffb060"; key-light-intensity 0.5; key-light-azimuth 270; }; }"##,
    );
    let glass = written.materials[0].resolve().glass;
    assert_eq!(
        glass.key_light_color,
        Color::from_rgba8_unpremul(0xff, 0xb0, 0x60, 0xff)
    );
    assert_eq!(glass.key_light_intensity, 0.5);
    assert_eq!(glass.key_light_azimuth, 270.);

    let omitted = do_parse(r#"material "plain" { glass {}; }"#);
    let glass = omitted.materials[0].resolve().glass;
    assert_eq!(
        glass.key_light_color,
        Color::from_rgba8_unpremul(0xff, 0xff, 0xff, 0xff)
    );
    assert_eq!(glass.key_light_intensity, 1.);
    assert_eq!(glass.key_light_azimuth, 315.);
}

#[test]
fn key_light_azimuth_rejects_values_outside_a_turn() {
    for value in ["-1", "361"] {
        let err = do_parse_err(&format!(
            "material \"sun\" {{ glass {{ key-light-azimuth {value}; }}; }}\n"
        ));
        assert!(err.contains("value must be between 0 and 360"), "{err}");
    }
}

#[test]
fn key_light_intensity_runs_from_off_to_three_times_the_colour() {
    for (value, want) in [("0", 0.), ("3", 3.)] {
        let parsed = do_parse(&format!(
            "material \"sun\" {{ glass {{ key-light-intensity {value}; }}; }}\n"
        ));
        assert_eq!(
            parsed.materials[0].resolve().glass.key_light_intensity,
            want
        );
    }
    for value in ["-0.1", "3.1"] {
        let err = do_parse_err(&format!(
            "material \"sun\" {{ glass {{ key-light-intensity {value}; }}; }}\n"
        ));
        assert!(err.contains("value must be between 0 and 3"), "{err}");
    }
}

#[test]
fn ring_width_must_be_positive_but_may_be_fractional() {
    let err = parse_files_err(&[(
        "config.kdl",
        r#"material "tg" { glass {}; response "default" { ring-width 0; }; }"#,
    )]);
    assert!(err.contains("ring-width must be positive"), "{err}");
    let ok = parse_files(&[(
        "config.kdl",
        r#"material "tg" { glass {}; response "default" { ring-width 0.5; }; }"#,
    )])
    .unwrap();
    assert_eq!(ok.materials[0].resolve().response(None).ring_width, 0.5);
}

#[test]
fn retired_ring_keys_are_rejected_with_their_replacements() {
    for (line, message) in [
        (
            "ring-drift-hz 15;",
            "ring-drift-hz was replaced by ring-beam-speed; see signals.md",
        ),
        (
            "ring-sweep-ms 1500;",
            "ring-sweep-ms was replaced by ring-beam-speed; see signals.md",
        ),
        (
            "ring-inset 5;",
            "ring-inset was replaced by ring-gap; see signals.md",
        ),
    ] {
        let err = response_line_err(line);
        assert!(err.contains(message), "{line}: {err}");
    }
}

#[test]
fn ring_beam_keys_default_bound_and_inherit() {
    let parsed = parse_files(&[("config.kdl", r#"material "tg" { glass {}; }"#)]).unwrap();
    let d = parsed.materials[0].resolve().response(None);
    assert_eq!((d.ring_beam_speed, d.ring_gap, d.ring_glow), (300., 8., 1.));

    let parsed = parse_files(&[(
            "config.kdl",
            r#"material "tg" { glass {}; response "default" { ring-beam-speed 0; ring-gap 12; ring-glow 1.5; }; response "still" {}; }"#,
        )])
        .unwrap();
    let m = parsed.materials[0].resolve();
    let d = m.response(None);
    assert_eq!((d.ring_beam_speed, d.ring_gap, d.ring_glow), (0., 12., 1.5));
    let still = m.response(Some("still"));
    assert_eq!(
        (still.ring_beam_speed, still.ring_gap, still.ring_glow),
        (0., 12., 1.5),
        "inherits from default"
    );

    for (line, message) in [
        ("ring-beam-speed 5001;", "value must be between 0 and 5000"),
        ("ring-gap 129;", "value must be between 0 and 128"),
        ("ring-glow 3.5;", "value must be between 0 and 3"),
    ] {
        let err = response_line_err(line);
        assert!(err.contains(message), "{line}: {err}");
    }
}

#[test]
fn ring_beam_noise_defaults_off_bounds_and_inherits() {
    let parsed = parse_files(&[("config.kdl", r#"material "tg" { glass {}; }"#)]).unwrap();
    let d = parsed.materials[0].resolve().response(None);
    assert_eq!(
        (d.ring_beam_noise, d.ring_beam_noise_hz),
        (0., 3.),
        "a steady head unless asked: the shipped look is unchanged"
    );

    let parsed = parse_files(&[(
            "config.kdl",
            r#"material "tg" { glass {}; response "default" { ring-beam-noise 0.35; ring-beam-noise-hz 4.5; }; response "still" {}; }"#,
        )])
        .unwrap();
    let m = parsed.materials[0].resolve();
    let d = m.response(None);
    assert_eq!((d.ring_beam_noise, d.ring_beam_noise_hz), (0.35, 4.5));
    assert_eq!(
        {
            let still = m.response(Some("still"));
            (still.ring_beam_noise, still.ring_beam_noise_hz)
        },
        (0.35, 4.5),
        "inherits from default"
    );

    for (line, message) in [
        ("ring-beam-noise 1.5;", "value must be between 0 and 1"),
        ("ring-beam-noise -0.1;", "value must be between 0 and 1"),
        ("ring-beam-noise-hz 31;", "value must be between 0 and 30"),
    ] {
        let err = response_line_err(line);
        assert!(err.contains(message), "{line}: {err}");
    }
}

#[test]
fn key_light_accent_defaults_off_bounds_and_inherits() {
    let parsed = parse_files(&[("config.kdl", r#"material "tg" { glass {}; }"#)]).unwrap();
    assert_eq!(
        parsed.materials[0]
            .resolve()
            .response(None)
            .key_light_accent,
        0.,
        "off unless asked: the key light keeps its configured colour"
    );

    let parsed = parse_files(&[(
            "config.kdl",
            r#"material "tg" { glass {}; response "default" { key-light-accent 0.4; }; response "still" {}; response "bare" { key-light-accent 0; }; }"#,
        )])
        .unwrap();
    let m = parsed.materials[0].resolve();
    assert_eq!(m.response(None).key_light_accent, 0.4);
    assert_eq!(
        m.response(Some("still")).key_light_accent,
        0.4,
        "inherits from default"
    );
    assert_eq!(m.response(Some("bare")).key_light_accent, 0.);

    for line in ["key-light-accent 1.5;", "key-light-accent -0.1;"] {
        let err = response_line_err(line);
        assert!(
            err.contains("value must be between 0 and 1"),
            "{line}: {err}"
        );
    }
}

#[test]
fn accent_tint_defaults_off_bounds_and_inherits() {
    let parsed = parse_files(&[("config.kdl", r#"material "tg" { glass {}; }"#)]).unwrap();
    let d = parsed.materials[0].resolve().response(None);
    assert_eq!(
        d.accent_tint, 0.,
        "off unless asked: every existing config is unchanged"
    );

    let parsed = parse_files(&[(
            "config.kdl",
            r#"material "tg" { glass {}; response "default" { accent "none"; accent-tint 0.4; }; response "still" {}; response "bare" { accent-tint 0; }; }"#,
        )])
        .unwrap();
    let m = parsed.materials[0].resolve();
    assert_eq!(m.response(None).accent_tint, 0.4);
    assert_eq!(
        m.response(Some("still")).accent_tint,
        0.4,
        "inherits from default"
    );
    assert_eq!(m.response(Some("bare")).accent_tint, 0.);
    assert_eq!(
        m.response(None).accent,
        crate::AccentResponse::None,
        "independent of the accent selector"
    );

    for line in ["accent-tint 1.5;", "accent-tint -0.1;"] {
        let err = response_line_err(line);
        assert!(
            err.contains("value must be between 0 and 1"),
            "{line}: {err}"
        );
    }
}

#[test]
fn ring_accent_defaults_to_today_bounds_and_inherits() {
    let parsed = parse_files(&[("config.kdl", r#"material "tg" { glass {}; }"#)]).unwrap();
    let d = parsed.materials[0].resolve().response(None);
    assert_eq!(
        d.ring_accent, 1.,
        "the accent band is unchanged unless asked"
    );

    let parsed = parse_files(&[(
            "config.kdl",
            r#"material "tg" { glass {}; response "default" { ring-accent 0; }; response "still" {}; }"#,
        )])
        .unwrap();
    let m = parsed.materials[0].resolve();
    assert_eq!(m.response(None).ring_accent, 0.);
    assert_eq!(
        m.response(Some("still")).ring_accent,
        0.,
        "inherits from default"
    );

    for line in ["ring-accent 3.5;", "ring-accent -1;"] {
        let err = response_line_err(line);
        assert!(
            err.contains("value must be between 0 and 3"),
            "{line}: {err}"
        );
    }
}

#[test]
fn ring_rest_defaults_to_today_bounds_and_inherits() {
    let parsed = parse_files(&[("config.kdl", r#"material "tg" { glass {}; }"#)]).unwrap();
    let d = parsed.materials[0].resolve().response(None);
    assert_eq!(
        d.ring_rest, 1.,
        "the resting ring is unchanged unless asked"
    );

    let parsed = parse_files(&[(
        "config.kdl",
        r#"material "tg" { glass {}; response "default" { ring-rest 0; }; response "still" {}; }"#,
    )])
    .unwrap();
    let m = parsed.materials[0].resolve();
    assert_eq!(m.response(None).ring_rest, 0.);
    assert_eq!(
        m.response(Some("still")).ring_rest,
        0.,
        "inherits from default"
    );

    for line in ["ring-rest 3.5;", "ring-rest -1;"] {
        let err = response_line_err(line);
        assert!(
            err.contains("value must be between 0 and 3"),
            "{line}: {err}"
        );
    }
}

#[test]
fn ring_beam_decay_defaults_off_bounds_and_inherits() {
    let parsed = parse_files(&[("config.kdl", r#"material "tg" { glass {}; }"#)]).unwrap();
    let d = parsed.materials[0].resolve().response(None);
    assert_eq!(
        d.ring_beam_decay, 0.,
        "no decay unless asked: the shipped plateau is unchanged"
    );

    let parsed = parse_files(&[(
            "config.kdl",
            r#"material "tg" { glass {}; response "default" { ring-beam-decay 1800; }; response "still" {}; }"#,
        )])
        .unwrap();
    let m = parsed.materials[0].resolve();
    assert_eq!(m.response(None).ring_beam_decay, 1800.);
    assert_eq!(
        m.response(Some("still")).ring_beam_decay,
        1800.,
        "inherits from default"
    );

    for line in ["ring-beam-decay 20001;", "ring-beam-decay -1;"] {
        let err = response_line_err(line);
        assert!(
            err.contains("value must be between 0 and 20000"),
            "{line}: {err}"
        );
    }
}

#[test]
fn view_tilt_keys_default_off_bound_and_inherit() {
    let parsed = parse_files(&[("config.kdl", r#"material "tg" { glass {}; }"#)]).unwrap();
    let d = parsed.materials[0].resolve().response(None);
    assert_eq!(
        (d.view_tilt, d.view_tilt_settle, d.view_distance),
        (0., 900., 6.),
        "no swing unless asked"
    );

    let parsed = parse_files(&[(
            "config.kdl",
            r#"material "tg" { glass {}; response "default" { view-tilt 10; view-tilt-settle 1200; view-distance 2.5; }; response "still" {}; }"#,
        )])
        .unwrap();
    let m = parsed.materials[0].resolve();
    let d = m.response(None);
    assert_eq!(
        (d.view_tilt, d.view_tilt_settle, d.view_distance),
        (10., 1200., 2.5)
    );
    let still = m.response(Some("still"));
    assert_eq!(
        (still.view_tilt, still.view_tilt_settle, still.view_distance),
        (10., 1200., 2.5),
        "inherits from default"
    );

    for (line, message) in [
        ("view-tilt 21;", "value must be between 0 and 20"),
        ("view-tilt -1;", "value must be between 0 and 20"),
        ("view-tilt-settle 50;", "value must be between 100 and 5000"),
        ("view-distance 1.4;", "value must be between 1.5 and 50"),
        ("view-distance 51;", "value must be between 1.5 and 50"),
    ] {
        let err = response_line_err(line);
        assert!(err.contains(message), "{line}: {err}");
    }
}

#[test]
fn signal_idle_after_ms_defaults_and_bounds() {
    let parsed = parse_files(&[("config.kdl", "")]).unwrap();
    assert_eq!(parsed.signal.idle_after, Duration::from_millis(30_000));

    let parsed = parse_files(&[("config.kdl", "signal { idle-after-ms 0\n}")]).unwrap();
    assert_eq!(parsed.signal.idle_after, Duration::ZERO);

    let err = parse_files_err(&[("config.kdl", "signal { idle-after-ms 3600001\n}")]);
    assert!(
        err.contains("idle-after-ms must be at most 3600000"),
        "{err}"
    );
}

#[test]
fn focus_response_rejects_out_of_range() {
    for body in [
        r#"material "tg" { glass {}; response "default" { ring-beam-speed 5001; }; }"#,
        r#"material "tg" { glass { light-ior 13; }; }"#,
        r#"material "tg" { glass { light-ior 0.5; }; }"#,
        r#"material "tg" { glass {}; response "default" { focus "glow"; }; }"#,
    ] {
        parse_files_err(&[("config.kdl", body)]);
    }
}

#[test]
fn response_block_without_default_is_an_error() {
    let err = parse_files_err(&[(
        "config.kdl",
        r#"material "tg" { glass {}; response "loud" { attention "ring-pulse"; }; }"#,
    )]);
    assert!(err.contains("missing response \"default\""), "{err}");
}

#[test]
fn duplicate_response_name_is_an_error() {
    let err = parse_files_err(&[(
        "config.kdl",
        r#"material "tg" { glass {}; response "default" {}; response "default" {}; }"#,
    )]);
    assert!(err.contains("duplicate response: default"), "{err}");
}

#[test]
fn ring_may_extend_past_the_bevel() {
    parse_files(&[(
            "config.kdl",
            r#"material "tg" { glass { bevel 4; offset-x 0; offset-y 0; }; response "default" { ring-gap 3; ring-width 2; }; }"#,
        )])
        .unwrap();
}

#[test]
fn unknown_response_reference_is_an_error() {
    let err = parse_files_err(&[(
        "config.kdl",
        r#"
            material "tg" { glass {}; }
            window-rule { material "tg" response="loud"; }
            "#,
    )]);
    assert!(err.contains("unknown response: loud"), "{err}");
}

#[test]
fn material_reference_rejects_duplicate_response_property() {
    let err = parse_files_err(&[(
        "config.kdl",
        r#"
            material "tg" { glass {}; }
            window-rule { material "tg" response="default" response="default"; }
            "#,
    )]);
    assert!(err.contains("duplicate property `response`"), "{err}");
}

#[test]
fn material_reference_rejects_malformed_nodes() {
    for (bad, needle) in [
        (r#"material "tg" "extra""#, "unexpected argument"),
        (r#"material "tg" { glass {}; }"#, "unexpected node"),
        (r#"(typed)material "tg""#, "no type name expected"),
        (r#"material (typed)"tg""#, "type name"),
        (r#"material "tg" response=(typed)"default""#, "type name"),
        (r#"material "tg" bogus="x""#, "unexpected property"),
    ] {
        let err = parse_files_err(&[(
            "config.kdl",
            &format!("material \"tg\" {{ glass {{}}; }}\nwindow-rule {{ {bad}; }}"),
        )]);
        assert!(err.contains(needle), "{bad}: {err}");
    }
}

#[test]
fn impulse_selector_follows_policy() {
    use crate::{ImpulseResponse, ResolvedResponse, SignalMotionPolicy};
    let r = ResolvedResponse::default();
    assert_eq!(
        r.impulse_selector(niri_ipc::ImpulseKind::Error, SignalMotionPolicy::Full),
        Some(ImpulseResponse::Flash as u8)
    );
    assert_eq!(
        r.impulse_selector(niri_ipc::ImpulseKind::Error, SignalMotionPolicy::Reduced),
        Some(ImpulseResponse::Sweep as u8)
    );
    assert_eq!(
        r.impulse_selector(niri_ipc::ImpulseKind::Error, SignalMotionPolicy::Off),
        None
    );
    let mut none = r;
    none.done = ImpulseResponse::None;
    assert_eq!(
        none.impulse_selector(niri_ipc::ImpulseKind::Done, SignalMotionPolicy::Full),
        None
    );
}

#[test]
fn window_rule_material_reference_resolves() {
    let parsed = do_parse(
        r##"
            material "frost" {
                glass {}
            }

            window-rule {
                match app-id="Alacritty"
                material "frost"
            }
            "##,
    );
    assert_eq!(
        parsed.window_rules[0]
            .material
            .as_ref()
            .map(|m| m.name.as_str()),
        Some("frost")
    );
}

#[test]
fn window_rule_material_reference_may_precede_definition() {
    // Definition order must not matter.
    let parsed = do_parse(
        r##"
            window-rule {
                material "frost"
            }

            material "frost" {
                glass {}
            }
            "##,
    );
    assert_eq!(parsed.materials.len(), 1);
    assert_eq!(
        parsed.window_rules[0]
            .material
            .as_ref()
            .map(|m| m.name.as_str()),
        Some("frost")
    );
}

const REMAP_GLASS: &str = r##"
        material "tg" {
            glass {
                ior 1.28
                thickness 31.2
                attenuation-color "#0D1D1E"
                attenuation-distance 12
            }
        }
    "##;

fn remap_config(body: &str) -> String {
    format!(
            "{REMAP_GLASS}\nlayer-rule {{\n    match namespace=\"^bar$\"\n    surface-remap {{\n{body}\n    }}\n}}\n"
        )
}

const REMAP_BODY: &str = r##"
        surface "#151310"
        container "#221f1c"
        outline "#4d453c"
        material "tg"
        hue-chroma 0.03
    "##;

/// `do_parse_err` with miette's line wrapping undone, so a message is
/// matched whole.
#[track_caller]
fn remap_err(text: &str) -> String {
    do_parse_err(text)
        .split_whitespace()
        .filter(|word| *word != "│")
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn parses_surface_remap() {
    let parsed = do_parse(&remap_config(REMAP_BODY));
    let remap = parsed.layer_rules[0].surface_remap.as_ref().unwrap();
    assert_eq!(
        remap.surface,
        Color::from_rgba8_unpremul(0x15, 0x13, 0x10, 0xff)
    );
    assert_eq!(
        remap.container,
        Color::from_rgba8_unpremul(0x22, 0x1f, 0x1c, 0xff)
    );
    assert_eq!(
        remap.outline,
        Color::from_rgba8_unpremul(0x4d, 0x45, 0x3c, 0xff)
    );
    assert_eq!(remap.material.name, "tg");
    assert_eq!(remap.hue_chroma.map(|x| x.0), Some(0.03));
}

#[test]
fn surface_remap_hue_chroma_defaults_to_none() {
    let body = REMAP_BODY.replace("hue-chroma 0.03", "");
    let parsed = do_parse(&remap_config(&body));
    assert_eq!(
        parsed.layer_rules[0]
            .surface_remap
            .as_ref()
            .unwrap()
            .hue_chroma,
        None
    );
}

#[test]
fn surface_remap_requires_every_color_and_the_material() {
    for (line, field) in [
        ("surface \"#151310\"", "surface"),
        ("container \"#221f1c\"", "container"),
        ("outline \"#4d453c\"", "outline"),
        ("material \"tg\"", "material"),
    ] {
        let err = remap_err(&remap_config(&REMAP_BODY.replace(line, "")));
        assert!(
            err.contains(&format!("child node `{field}` is required")),
            "{field}: {err}"
        );
    }
}

#[test]
fn surface_remap_rejects_unknown_material() {
    let err = remap_err(&remap_config(&REMAP_BODY.replace("\"tg\"", "\"nope\"")));
    assert!(err.contains("unknown material: nope"), "{err}");
}

#[test]
fn surface_remap_rejects_hue_chroma_out_of_range() {
    let err = remap_err(&remap_config(&REMAP_BODY.replace("0.03", "0.2")));
    assert!(err.contains("value must be between 0 and 0.1"), "{err}");
}

#[test]
fn surface_remap_rejects_glass_outside_the_range() {
    let config =
        remap_config(REMAP_BODY).replace("attenuation-distance 12", "attenuation-distance 20");
    let err = remap_err(&config);
    assert!(
        err.contains("surface-remap: material \"tg\" transmits"),
        "{err}"
    );
    assert!(
        err.contains("the shell match supports dark glass up to 0.01"),
        "{err}"
    );
}

#[test]
fn surface_remap_rejects_a_light_source_surface() {
    let err = remap_err(&remap_config(&REMAP_BODY.replace("#151310", "#e8e1dc")));
    assert!(
        err.contains("the remap supports a dark Noctalia scheme"),
        "{err}"
    );
}

#[test]
fn surface_remap_rejects_glass_that_lights_its_face() {
    let config = remap_config(REMAP_BODY).replace(
        "attenuation-distance 12",
        "attenuation-distance 12\n                iridescence 1",
    );
    let err = remap_err(&config);
    assert!(
        err.contains("sets iridescence, which lights the flat face"),
        "{err}"
    );
}

#[test]
fn surface_remap_rejects_a_response() {
    let err = remap_err(&remap_config(
        &REMAP_BODY.replace("material \"tg\"", "material \"tg\" response=\"default\""),
    ));
    assert!(
        err.contains("surface-remap: material \"tg\" takes no response"),
        "{err}"
    );
}

#[test]
fn two_rules_keep_their_own_complete_nodes() {
    let second = REMAP_BODY
        .replace("#151310", "#111318")
        .replace("hue-chroma 0.03", "");
    let text = format!(
            "{}\nlayer-rule {{\n    match namespace=\"^bar$\"\n    surface-remap {{\n{second}\n    }}\n}}\n",
            remap_config(REMAP_BODY)
        );
    let parsed = do_parse(&text);
    let first = parsed.layer_rules[0].surface_remap.as_ref().unwrap();
    let later = parsed.layer_rules[1].surface_remap.as_ref().unwrap();
    assert_eq!(first.hue_chroma.map(|x| x.0), Some(0.03));
    assert_eq!(later.hue_chroma, None);
    assert_eq!(
        later.surface,
        Color::from_rgba8_unpremul(0x11, 0x13, 0x18, 0xff)
    );
}

#[test]
fn window_rule_rejects_unknown_material() {
    let err = do_parse_err(
        r##"
            material "frost" {
                glass {}
            }

            window-rule {
                material "smoke"
            }
            "##,
    );
    assert!(err.contains("unknown material: smoke"), "{err}");
}

#[test]
fn material_duplicate_across_include_is_rejected() {
    // The duplicate check must see across the include boundary, which a
    // context-local name set would not.
    let err = parse_files_err(&[
        (
            "main.kdl",
            "include \"other.kdl\"\nmaterial \"frost\" { glass {}; }\n",
        ),
        ("other.kdl", "material \"frost\" { glass {}; }\n"),
    ]);
    assert!(err.contains("duplicate material: frost"), "{err}");
}

#[test]
fn material_reference_in_include_resolves_to_later_root_definition() {
    // The reference is inside the include; the definition comes after
    // the include line in the root. Only a fully deferred check accepts
    // this.
    let parsed = parse_files(&[
        (
            "main.kdl",
            "include \"other.kdl\"\nmaterial \"frost\" { glass {}; }\n",
        ),
        ("other.kdl", "window-rule { material \"frost\"; }\n"),
    ])
    .unwrap();
    assert_eq!(parsed.materials.len(), 1);
    assert_eq!(parsed.window_rules.len(), 1);
}

#[test]
fn unknown_material_in_include_names_its_file() {
    // An included reference has no usable span in the root context, so
    // the message must identify the file itself.
    let err = parse_files_err(&[
        ("main.kdl", "include \"other.kdl\"\n"),
        ("other.kdl", "window-rule { material \"smoke\"; }\n"),
    ]);
    assert!(err.contains("unknown material: smoke"), "{err}");
    assert!(err.contains("other.kdl"), "{err}");
}

#[test]
fn material_definition_in_include_satisfies_root_reference() {
    let parsed = parse_files(&[
        (
            "main.kdl",
            "window-rule { material \"frost\"; }\ninclude \"other.kdl\"\n",
        ),
        ("other.kdl", "material \"frost\" { glass {}; }\n"),
    ])
    .unwrap();
    assert_eq!(parsed.materials.len(), 1);
}

#[test]
fn material_parses_full_glass_block() {
    let parsed = do_parse(
        r##"
            material "frost" {
                glass {
                    ior 1.4
                    thickness 32
                    attenuation-color "#ff0000"
                    attenuation-distance 80
                    chromatic-aberration 0.25
                    distortion 0.5 scale=1.5
                    anisotropic-blur 0.75
                    roughness 0.08
                    jelly-flex 0.01
                    jelly-ripple 0.2
                    bevel 20
                    offset-x -8
                    offset-y 4
                }
            }
            "##,
    );

    assert_eq!(parsed.materials.len(), 1);
    assert_eq!(parsed.materials[0].name, "frost");
    assert_eq!(
        parsed.materials[0].resolve().glass,
        ResolvedGlass {
            ior: 1.4,
            thickness: 32.,
            attenuation_color: Color::from_rgba8_unpremul(255, 0, 0, 255),
            attenuation_distance: 80.,
            chromatic_aberration: 0.25,
            distortion: 0.5,
            distortion_scale: 1.5,
            anisotropic_blur: 0.75,
            roughness: 0.08,
            iridescence: ResolvedIridescence::default(),
            reflection: ResolvedReflection::default(),
            edge_highlight: ResolvedEdgeHighlight::default(),
            aurora: ResolvedAurora::default(),
            backdrop_blur: false,
            jelly_flex: 0.01,
            jelly_ripple: 0.2,
            bevel: 20.,
            bevel_profile: 1.,
            offset_x: -8.,
            offset_y: 4.,
            chains: Chains::default(),
            light_ior: 6.,
            key_light_color: Color::from_rgba8_unpremul(255, 255, 255, 255),
            key_light_intensity: 1.,
            key_light_azimuth: 315.,
        }
    );
}

#[test]
fn material_omitted_parameters_take_design_defaults() {
    let parsed = do_parse(
        r##"
            material "frost" {
                glass {}
            }
            "##,
    );

    // Every omitted parameter falls back to its documented default
    // (docs/materials/material-config.md).
    assert_eq!(
        parsed.materials[0].resolve().glass,
        ResolvedGlass::default()
    );
}

#[test]
fn backdrop_blur_defaults_to_off() {
    assert!(!ResolvedGlass::default().backdrop_blur);
}

#[test]
fn roughness_defaults_to_zero() {
    assert_eq!(ResolvedGlass::default().roughness, 0.);
}

#[test]
fn roughness_rejects_values_outside_zero_and_one() {
    for value in ["-0.01", "1.01"] {
        let err = do_parse_err(&format!(
            "material \"frost\" {{ glass {{ roughness {value}; }}; }}\n"
        ));
        assert!(err.contains("value must be between 0 and 1"), "{err}");
    }
}

#[test]
fn backdrop_blur_parses_and_resolves() {
    let parsed = do_parse(
        r##"
            material "frost" {
                glass {
                    backdrop-blur true
                }
            }
            "##,
    );
    assert!(parsed.materials[0].resolve().glass.backdrop_blur);
}

#[test]
fn saturation_resolves_through_its_optic() {
    let written = chains_of("transmit { saturation 0.85; tint; }");
    assert_eq!(
        written.saturation(),
        Some(&ResolvedSaturation { amount: Some(0.85) })
    );
    let omitted = chains_of("");
    assert_eq!(omitted.saturation(), Some(&ResolvedSaturation::default()));
    assert_eq!(ResolvedSaturation::default().amount, None);
}

#[test]
fn bevel_profile_parses_and_defaults_to_planar() {
    let written = do_parse(r##"material "edge" { glass { bevel-profile 2.5; }; }"##);
    assert_eq!(written.materials[0].resolve().glass.bevel_profile, 2.5);
    let omitted = do_parse(r##"material "edge" { glass {}; }"##);
    assert_eq!(omitted.materials[0].resolve().glass.bevel_profile, 1.);
    assert_eq!(ResolvedGlass::default().bevel_profile, 1.);
}

#[test]
fn bevel_profile_rejects_values_outside_one_and_eight() {
    for value in ["0.99", "8.01"] {
        let err = do_parse_err(&format!(
            "material \"edge\" {{ glass {{ bevel-profile {value}; }}; }}\n"
        ));
        assert!(err.contains("value must be between 1 and 8"), "{err}");
    }
}

#[test]
fn iridescence_resolves_through_its_optic() {
    let written = do_parse(r##"material "gem" { glass { iridescence 0.8; }; }"##);
    assert_eq!(
        written.materials[0].resolve().glass.iridescence,
        ResolvedIridescence { amount: 0.8 }
    );
    let omitted = do_parse(r##"material "gem" { glass {}; }"##);
    assert_eq!(
        omitted.materials[0].resolve().glass.iridescence,
        ResolvedIridescence::default()
    );
    assert_eq!(ResolvedIridescence::default().amount, 0.);
}

#[test]
fn glass_iridescence_rejects_values_outside_zero_and_one() {
    for value in ["-0.01", "1.01"] {
        let err = do_parse_err(&format!(
            "material \"gem\" {{ glass {{ iridescence {value}; }}; }}\n"
        ));
        assert!(err.contains("value must be between 0 and 1"), "{err}");
    }
}

#[test]
fn reflection_resolves_through_its_optic() {
    let written = do_parse(r##"material "edge" { glass { reflection 0.6; }; }"##);
    assert_eq!(
        written.materials[0].resolve().glass.reflection,
        ResolvedReflection { amount: 0.6 }
    );
    let omitted = do_parse(r##"material "edge" { glass {}; }"##);
    assert_eq!(omitted.materials[0].resolve().glass.reflection.amount, 0.);
}

#[test]
fn glass_reflection_rejects_values_outside_zero_and_one() {
    for value in ["-0.01", "1.01"] {
        let err = do_parse_err(&format!(
            "material \"edge\" {{ glass {{ reflection {value}; }}; }}\n"
        ));
        assert!(err.contains("value must be between 0 and 1"), "{err}");
    }
}

#[test]
fn edge_highlight_resolves_through_its_optic() {
    let written = do_parse(r##"material "edge" { glass { edge-highlight 0.5; }; }"##);
    assert_eq!(
        written.materials[0].resolve().glass.edge_highlight,
        ResolvedEdgeHighlight { amount: 0.5 }
    );
    let omitted = do_parse(r##"material "edge" { glass {}; }"##);
    assert_eq!(
        omitted.materials[0].resolve().glass.edge_highlight.amount,
        0.
    );
}

#[test]
fn glass_edge_highlight_rejects_values_outside_zero_and_one() {
    for value in ["-0.01", "1.01"] {
        let err = do_parse_err(&format!(
            "material \"edge\" {{ glass {{ edge-highlight {value}; }}; }}\n"
        ));
        assert!(err.contains("value must be between 0 and 1"), "{err}");
    }
}

#[test]
fn aurora_resolves_through_its_optic() {
    let written = do_parse(
        r##"material "sky" { glass { aurora 0.5 { drift-hz 2; color "#ff0000"; color "#0000ff"; }; }; }"##,
    );
    let aurora = written.materials[0].resolve().glass.aurora;
    assert_eq!(aurora.amount, 0.5);
    assert_eq!(aurora.drift_hz, 2.);
    assert_eq!(aurora.color_a, Color::from_rgba8_unpremul(0xff, 0, 0, 0xff));
    assert_eq!(aurora.color_b, Color::from_rgba8_unpremul(0, 0, 0xff, 0xff));

    let bare = do_parse(r##"material "sky" { glass { aurora 0.5; }; }"##);
    assert_eq!(
        bare.materials[0].resolve().glass.aurora,
        ResolvedAurora {
            amount: 0.5,
            ..Default::default()
        }
    );

    let omitted = do_parse(r##"material "sky" { glass {}; }"##);
    assert_eq!(
        omitted.materials[0].resolve().glass.aurora,
        ResolvedAurora::default()
    );
    let d = ResolvedAurora::default();
    assert_eq!(d.amount, 0.);
    assert_eq!(d.drift_hz, 4.);
    assert_eq!(
        d.color_a,
        Color::from_rgba8_unpremul(0x3d, 0xff, 0xb0, 0xff)
    );
    assert_eq!(
        d.color_b,
        Color::from_rgba8_unpremul(0x7a, 0x5c, 0xff, 0xff)
    );
}

#[test]
fn aurora_takes_zero_or_two_colors() {
    for colors in [
        r##"color "#ff0000";"##,
        r##"color "#ff0000"; color "#00ff00"; color "#0000ff";"##,
    ] {
        let err = do_parse_err(&format!(
            r##"material "sky" {{ glass {{ aurora 0.5 {{ {colors} }}; }}; }}"##
        ));
        assert!(err.contains("aurora: expected two color nodes"), "{err}");
    }
}

#[test]
fn aurora_drift_hz_is_zero_or_at_least_one() {
    let err = do_parse_err(r##"material "sky" { glass { aurora 0.5 { drift-hz 0.5; }; }; }"##);
    assert!(
        err.contains("aurora drift-hz must be 0 or at least 1"),
        "{err}"
    );
    for ok in ["0", "1", "7.5", "30"] {
        let parsed = do_parse(&format!(
            r##"material "sky" {{ glass {{ aurora 0.5 {{ drift-hz {ok}; }}; }}; }}"##
        ));
        assert_eq!(
            parsed.materials[0].resolve().glass.aurora.drift_hz,
            ok.parse::<f64>().unwrap()
        );
    }
    let err = do_parse_err(r##"material "sky" { glass { aurora 0.5 { drift-hz 31; }; }; }"##);
    assert!(err.contains("must be"), "{err}");
}

#[test]
fn glass_aurora_rejects_amounts_outside_zero_and_one() {
    for value in ["-0.01", "1.01"] {
        let err = do_parse_err(&format!(
            "material \"sky\" {{ glass {{ aurora {value}; }}; }}\n"
        ));
        assert!(err.contains("value must be between 0 and 1"), "{err}");
    }
}

/// The resolved chains of a material whose `glass` block holds `body`.
#[track_caller]
fn chains_of(body: &str) -> Chains {
    do_parse(&format!("material \"m\" {{ glass {{\n{body}\n}}; }}\n")).materials[0]
        .resolve()
        .glass
        .chains
}

/// The error of a material whose `glass` block holds `body`, unwrapped.
#[track_caller]
fn chains_err(body: &str) -> String {
    remap_err(&format!("material \"m\" {{ glass {{\n{body}\n}}; }}\n"))
}

fn noise_stage(amount: f64, kind: NoiseType, scale: f64, slot: u8) -> ColourStage {
    ColourStage::Noise(ResolvedNoiseLayer {
        amount: Some(amount),
        kind,
        scale,
        slot,
    })
}

fn saturation_stage(amount: f64) -> ColourStage {
    ColourStage::Saturation(ResolvedSaturation {
        amount: Some(amount),
    })
}

/// What an absent `transmit` block resolves to when the glass writes no
/// noise stage: both values inherit.
fn inherited_transmit() -> Vec<ColourStage> {
    vec![
        ColourStage::Saturation(ResolvedSaturation { amount: None }),
        ColourStage::Noise(ResolvedNoiseLayer {
            amount: None,
            kind: NoiseType::White,
            scale: 1.,
            slot: 0,
        }),
        ColourStage::Tint,
    ]
}

/// The slots of a chain's noise layers, in order.
fn slots(chain: &[ColourStage]) -> Vec<u8> {
    chain
        .iter()
        .filter_map(|stage| match stage {
            ColourStage::Noise(layer) => Some(layer.slot),
            _ => None,
        })
        .collect()
}

#[test]
fn colour_chains_parse_the_design_example() {
    // The glass of the design's configuration section, as written there.
    let chains = do_parse(
        r##"
        material "frost" {
            glass {
                ior 1.18
                thickness 24
                attenuation-color "#9d9d9d"
                attenuation-distance 30
                source   { noise 0.05 type="fine"; }
                transmit { saturation 0.45; noise 0.03; tint; noise 0.02 type="white" scale=2; }
                film     { noise 0.02; }
            }
        }
        "##,
    )
    .materials[0]
        .resolve()
        .glass
        .chains;
    assert_eq!(
        chains,
        Chains {
            source: vec![noise_stage(0.05, NoiseType::Fine, 1., 0)],
            transmit: vec![
                saturation_stage(0.45),
                noise_stage(0.03, NoiseType::White, 1., 0),
                ColourStage::Tint,
                noise_stage(0.02, NoiseType::White, 2., 1),
            ],
            film: vec![noise_stage(0.02, NoiseType::White, 1., 2)],
        }
    );
}

#[test]
fn colour_chains_default_when_no_block_is_written() {
    let chains = chains_of("");
    assert_eq!(chains.source, vec![]);
    assert_eq!(chains.transmit, inherited_transmit());
    assert_eq!(chains.film, vec![]);
    assert_eq!(chains, Chains::default());
    assert_eq!(chains, ResolvedGlass::default().chains);

    // Whether an inherited value takes the global blur's or the neutral one
    // is the frame's call: the chain is the same with backdrop blur off.
    assert_eq!(chains_of("backdrop-blur false"), chains);
    assert_eq!(chains_of("backdrop-blur true"), chains);
}

#[test]
fn colour_chains_written_block_is_exactly_what_it_lists() {
    // No tint and no noise: a written block inherits nothing.
    let chains = chains_of("transmit { saturation 0.5; }");
    assert_eq!(chains.transmit, vec![saturation_stage(0.5)]);

    // An empty block is written, unlike an absent one.
    assert_eq!(chains_of("transmit { }").transmit, vec![]);
    assert_ne!(chains_of("transmit { }"), chains_of(""));

    // An empty `source` or `film` writes no noise stage, so the absent
    // `transmit` keeps its inherited layer.
    for body in ["source { }", "film { }", "source { }\nfilm { }"] {
        let chains = chains_of(body);
        assert_eq!(chains.transmit, inherited_transmit(), "{body}");
        assert_eq!((chains.source.len(), chains.film.len()), (0, 0), "{body}");
    }
}

#[test]
fn colour_chains_keep_the_written_order() {
    assert_eq!(
        chains_of("transmit { tint; noise 0.1 type=\"fine\"; saturation 2; }").transmit,
        vec![
            ColourStage::Tint,
            noise_stage(0.1, NoiseType::Fine, 1., 0),
            saturation_stage(2.),
        ]
    );
    assert_eq!(
        chains_of("transmit { noise 0.1; saturation 2; noise 0.2; tint; }").transmit,
        vec![
            noise_stage(0.1, NoiseType::White, 1., 0),
            saturation_stage(2.),
            noise_stage(0.2, NoiseType::White, 1., 1),
            ColourStage::Tint,
        ]
    );
}

#[test]
fn colour_chains_written_noise_anywhere_stops_the_inherited_layer() {
    let without_noise = vec![
        ColourStage::Saturation(ResolvedSaturation { amount: None }),
        ColourStage::Tint,
    ];
    // A zero-amount layer is still a written one, and the rule does not
    // depend on backdrop blur.
    for body in [
        "source { noise 0; }",
        "film { noise 0.2; }",
        "film { noise 0.2; }\nbackdrop-blur true",
        "film { noise 0.2; }\nbackdrop-blur false",
    ] {
        assert_eq!(chains_of(body).transmit, without_noise, "{body}");
    }
    // Saturation still inherits beside a written `film`.
    assert_eq!(
        chains_of("film { noise 0.2; }").saturation(),
        Some(&ResolvedSaturation { amount: None })
    );
}

#[test]
fn colour_chains_reject_duplicate_blocks() {
    for block in ["source", "transmit", "film"] {
        let err = chains_err(&format!("{block} {{ }}\n{block} {{ }}"));
        assert!(
            err.contains(&format!("duplicate node `{block}`")),
            "{block}: {err}"
        );
    }
}

#[test]
fn colour_chains_reject_an_unknown_stage() {
    let err = chains_err("transmit { blur 3; tint; }");
    assert!(
        err.contains(
            "unknown colour stage `blur` in `transmit`; the stages are `saturation`, `noise` and \
             `tint`"
        ),
        "{err}"
    );
    let err = chains_err("film { grain 0.1; }");
    assert!(
        err.contains("unknown colour stage `grain` in `film`"),
        "{err}"
    );
    // A block takes stages only.
    let err = chains_err("transmit \"fast\" { tint; }");
    assert!(
        err.contains("`transmit` takes its stages as children, not arguments"),
        "{err}"
    );
    let err = chains_err("transmit { tint 1; }");
    assert!(err.contains("unexpected argument"), "{err}");
}

#[test]
fn colour_chains_reject_illegal_placements() {
    for (body, message) in [
        (
            "source { tint; }",
            "material m: source: tint cannot be placed here; it may sit in `transmit`",
        ),
        (
            "source { saturation 1; }",
            "material m: source: saturation cannot be placed here; it may sit in `transmit`",
        ),
        (
            "film { saturation 0.5; }",
            "material m: film: saturation cannot be placed here; it may sit in `transmit`",
        ),
        (
            "film { tint; }",
            "material m: film: tint cannot be placed here; it may sit in `transmit`",
        ),
    ] {
        let err = chains_err(body);
        assert!(err.contains(message), "{body}: {err}");
    }
}

#[test]
fn colour_chains_reject_a_single_instance_stage_written_twice() {
    for (body, message) in [
        (
            "transmit { tint; saturation 1; tint; }",
            "material m: transmit: at most 1 tint stage across `source`, `transmit` and `film`, \
             found 2",
        ),
        (
            "transmit { saturation 1; saturation 0.5; tint; }",
            "material m: transmit: at most 1 saturation stage across `source`, `transmit` and \
             `film`, found 2",
        ),
    ] {
        let err = chains_err(body);
        assert!(err.contains(message), "{body}: {err}");
    }
}

#[test]
fn colour_chains_allow_four_noise_layers_and_reject_five() {
    let four = chains_of(
        "source { noise 0.1; }\ntransmit { noise 0.1; tint; noise 0.1; }\nfilm { noise 0.1; }",
    );
    assert_eq!(
        (four.source.len(), four.transmit.len(), four.film.len()),
        (1, 3, 1)
    );
    assert_eq!(
        chains_of("transmit { noise 0.1; noise 0.1; noise 0.1; noise 0.1; tint; }")
            .noise(Site::Transmit)
            .count(),
        4
    );

    // The limit counts every chain; the message names the last chain that
    // holds one.
    let err = chains_err(
        "source { noise 0.1; }\n\
         transmit { noise 0.1; noise 0.1; tint; noise 0.1; }\n\
         film { noise 0.1; }",
    );
    assert!(
        err.contains(
            "material m: film: at most 4 noise stages across `source`, `transmit` and `film`, \
             found 5"
        ),
        "{err}"
    );
    let err = chains_err("transmit { noise 0; noise 0; noise 0; noise 0; noise 0; tint; }");
    assert!(
        err.contains("material m: transmit: at most 4 noise stages") && err.contains("found 5"),
        "{err}"
    );
}

#[test]
fn colour_chains_reject_a_slot_outside_zero_to_three() {
    // A written `null` is not an omitted slot.
    for value in ["-1", "4", "1.5", "\"a\"", "true", "null"] {
        let err = chains_err(&format!("transmit {{ noise 0.1 slot={value}; tint; }}"));
        assert!(
            err.contains("slot must be a whole number from 0 to 3"),
            "{value}: {err}"
        );
        // The definition is rejected as well, by name.
        assert!(
            err.contains("material m: transmit: a noise slot is outside 0 to 3"),
            "{value}: {err}"
        );
    }
    for slot in 0..=3 {
        assert_eq!(
            slots(&chains_of(&format!("transmit {{ noise 0.1 slot={slot}; tint; }}")).transmit),
            vec![slot]
        );
    }
    // Only an omitted slot is allocated.
    assert_eq!(
        slots(&chains_of("transmit { noise 0.1; tint; }").transmit),
        vec![0]
    );
}

#[test]
fn colour_chains_reject_a_slot_claimed_twice_in_one_namespace() {
    for (body, message) in [
        (
            "transmit { noise 0.1 slot=2; tint; }\nfilm { noise 0.1 slot=2; }",
            "material m: film: noise slot 2 is already used in `transmit`",
        ),
        (
            "transmit { noise 0.1 slot=1; tint; noise 0.2 slot=1; }",
            "material m: transmit: noise slot 1 is written twice",
        ),
        (
            "source { noise 0.1 slot=3; noise 0.2 slot=3; }",
            "material m: source: noise slot 3 is written twice",
        ),
    ] {
        let err = chains_err(body);
        assert!(err.contains(message), "{body}: {err}");
    }
}

#[test]
fn colour_chains_accept_one_slot_in_both_namespaces() {
    let chains = chains_of(
        "source { noise 0.1 slot=0; }\ntransmit { noise 0.1 slot=0; tint; }\nfilm { noise 0.1; }",
    );
    assert_eq!(slots(&chains.source), vec![0]);
    assert_eq!(slots(&chains.transmit), vec![0]);
    assert_eq!(slots(&chains.film), vec![1]);
}

#[test]
fn colour_chains_give_implicit_layers_the_lowest_free_slots_in_reading_order() {
    // An implicit layer written before explicit slot 0 takes slot 1.
    let chains = chains_of("transmit { noise 0.1; noise 0.2 slot=0; tint; }");
    assert_eq!(slots(&chains.transmit), vec![1, 0]);

    // `transmit` reads before `film`, and an explicit `film` slot is
    // reserved before any implicit `transmit` layer takes one.
    let chains = chains_of(
        "transmit { noise 0.1; tint; noise 0.1; }\nfilm { noise 0.1 slot=0; noise 0.1; }",
    );
    assert_eq!(slots(&chains.transmit), vec![1, 2]);
    assert_eq!(slots(&chains.film), vec![0, 3]);

    // `source` allocates apart from the material's own layers.
    let chains = chains_of(
        "source { noise 0.1; noise 0.1 slot=0; noise 0.1; }\ntransmit { noise 0.1; tint; }",
    );
    assert_eq!(slots(&chains.source), vec![1, 0, 2]);
    assert_eq!(slots(&chains.transmit), vec![0]);
}

#[test]
fn colour_chains_reject_the_flat_nodes_and_site_with_where_to_write_them() {
    let err = chains_err("noise 0.1");
    assert!(
        err.contains(
            "`noise` is a colour stage: write it inside a `source { }`, `transmit { }` or \
             `film { }` block"
        ),
        "{err}"
    );
    let err = chains_err("saturation 0.8");
    assert!(
        err.contains("`saturation` is a colour stage: write it inside a `transmit { }` block"),
        "{err}"
    );
    let err = chains_err("transmit { noise 0.1 site=\"film\"; tint; }");
    assert!(
        err.contains(
            "`site=` was replaced by the block a noise layer is written in (`source`, \
             `transmit` or `film`)"
        ),
        "{err}"
    );
    // The diagnostic points at the node, not at the whole material.
    let report = do_parse_err("material \"m\" { glass {\n    saturation 0.8\n}; }\n");
    assert!(report.contains("2 │     saturation 0.8"), "{report}");
}

#[test]
fn glass_noise_rejects_values_outside_zero_and_one() {
    for value in ["-0.01", "1.01"] {
        let err = chains_err(&format!("transmit {{ noise {value}; tint; }}"));
        assert!(err.contains("value must be between 0 and 1"), "{err}");
    }
}

#[test]
fn glass_saturation_rejects_values_outside_zero_and_three() {
    for value in ["-0.01", "3.01"] {
        let err = chains_err(&format!("transmit {{ saturation {value}; tint; }}"));
        assert!(err.contains("value must be between 0 and 3"), "{err}");
    }
}

#[test]
fn glass_noise_type_rejects_an_unknown_value() {
    let err = chains_err("transmit { noise 0.02 type=\"blue\"; tint; }");
    assert!(err.contains("unknown NoiseType value: blue"), "{err}");
}

#[test]
fn glass_noise_type_cannot_be_written_without_an_amount() {
    let err = chains_err("transmit { noise type=\"fine\"; tint; }");
    assert!(!err.is_empty());
}

#[test]
fn glass_noise_and_saturation_parse_as_written() {
    let chains = chains_of("transmit { saturation 0.85; noise 0.02; tint; }");
    assert_eq!(
        chains.transmit,
        vec![
            saturation_stage(0.85),
            noise_stage(0.02, NoiseType::White, 1., 0),
            ColourStage::Tint,
        ]
    );
}

#[test]
fn glass_noise_type_parses_each_value() {
    for (written, expected) in [
        ("white", NoiseType::White),
        ("fine", NoiseType::Fine),
        ("lightness", NoiseType::Lightness),
    ] {
        let chains = chains_of(&format!(
            "transmit {{ noise 0.02 type=\"{written}\"; tint; }}"
        ));
        assert_eq!(
            chains.transmit[0],
            noise_stage(0.02, expected, 1., 0),
            "{written}"
        );
    }
}

#[test]
fn an_omitted_noise_type_resolves_to_white() {
    assert_eq!(
        chains_of("film { noise 0.5; }").film,
        vec![noise_stage(0.5, NoiseType::White, 1., 0)]
    );
}

fn backdrop(amount: f64, kind: NoiseType, scale: f64, slot: u8) -> Option<BackdropLayer> {
    Some(BackdropLayer {
        amount,
        kind,
        scale,
        slot,
    })
}

/// One material, parsed alone so that two disagreeing ones can meet in
/// `backdrop_grain` without the config refusing them first.
fn material(text: &str) -> Material {
    do_parse(text).materials.remove(0)
}

/// A material named `name` whose `source` block holds `layers`.
fn source_material(name: &str, layers: &str) -> String {
    format!("material \"{name}\" {{ glass {{ source {{ {layers}; }}; }}; }}\n")
}

#[test]
fn backdrop_grain_disagreement_names_both_materials() {
    let a = material(&source_material("a", "noise 0.3 type=\"fine\""));
    let b = material(&source_material("b", "noise 0.1 type=\"fine\""));
    assert_eq!(
        crate::material::optics::noise::backdrop_grain(&[a.clone(), b]),
        Err(String::from(
            "materials \"a\" and \"b\" write different `source` noise \
             ([0.3 fine slot 0], [0.1 fine slot 0]); source grain is one setting per output"
        ))
    );
    let c = material(&source_material("c", "noise 0.3 type=\"white\""));
    assert_eq!(
        crate::material::optics::noise::backdrop_grain(&[a, c]),
        Err(String::from(
            "materials \"a\" and \"c\" write different `source` noise \
             ([0.3 fine slot 0], [0.3 white slot 0]); source grain is one setting per output"
        ))
    );
    // The decoded config refuses the pair.
    let err = remap_err(&format!(
        "{}{}",
        source_material("a", "noise 0.3 type=\"fine\""),
        source_material("b", "noise 0.1 type=\"fine\""),
    ));
    assert!(
        err.contains("write different `source` noise")
            && err.contains("source grain is one setting per output"),
        "{err}"
    );
}

#[test]
fn backdrop_grain_agreement_is_order_independent() {
    for order in [["a", "b"], ["b", "a"]] {
        let parsed = do_parse(&format!(
            "{}{}\
             material \"c\" {{ glass {{ transmit {{ noise 0.9 type=\"white\"; tint; }}; }}; }}\n\
             material \"d\" {{ glass {{ film {{ noise 0.5; }}; }}; }}\n",
            source_material(order[0], "noise 0.3 type=\"fine\""),
            source_material(order[1], "noise 0.3 type=\"fine\""),
        ));
        assert_eq!(
            parsed.backdrop_grain(),
            Some(BackdropGrain {
                layers: [backdrop(0.3, NoiseType::Fine, 1., 0), None, None, None],
            }),
            "{order:?}"
        );
    }
    // A material with no source grain takes no part.
    let parsed = do_parse("material \"c\" { glass { transmit { noise 0.9; tint; }; }; }\n");
    assert_eq!(parsed.backdrop_grain(), None);
    let parsed = do_parse("material \"c\" { glass { source { }; }; }\n");
    assert_eq!(parsed.backdrop_grain(), None);
}

#[test]
fn glass_noise_layers_parse_in_order_with_their_scale() {
    let chains = chains_of(
        "transmit {\n\
             noise 0.04 type=\"lightness\"\n\
             noise 0.03 type=\"white\" scale=4\n\
             tint\n\
         }\n\
         film { noise 0.02 type=\"fine\" scale=2.5; }",
    );
    assert_eq!(
        chains.transmit,
        vec![
            noise_stage(0.04, NoiseType::Lightness, 1., 0),
            noise_stage(0.03, NoiseType::White, 4., 1),
            ColourStage::Tint,
        ]
    );
    assert_eq!(
        chains.film,
        vec![noise_stage(0.02, NoiseType::Fine, 2.5, 2)]
    );
}

#[test]
fn glass_noise_scale_is_bounded_and_defaults_to_one() {
    for value in ["0.5", "16.01", "17"] {
        let err = chains_err(&format!("transmit {{ noise 0.3 scale={value}; tint; }}"));
        assert!(
            err.contains("value must be between 1 and 16"),
            "{value}: {err}"
        );
    }
    for (written, expected) in [("1", 1.), ("16", 16.), ("2.5", 2.5)] {
        let chains = chains_of(&format!("transmit {{ noise 0.3 scale={written}; tint; }}"));
        assert_eq!(
            chains.transmit[0],
            noise_stage(0.3, NoiseType::White, expected, 0),
            "{written}"
        );
    }
    assert_eq!(
        chains_of("transmit { noise 0.3; tint; }").transmit[0],
        noise_stage(0.3, NoiseType::White, 1., 0)
    );
}

#[test]
fn amount_zero_layers_keep_their_slots() {
    let chains = chains_of("transmit { noise 0; noise 0.3 type=\"fine\"; tint; }");
    assert_eq!(
        chains.transmit[..2],
        [
            noise_stage(0., NoiseType::White, 1., 0),
            noise_stage(0.3, NoiseType::Fine, 1., 1),
        ]
    );
}

#[test]
fn backdrop_agreement_compares_ordered_backdrop_lists() {
    let a = source_material(
        "a",
        "noise 0.3 type=\"fine\"; noise 0.1 type=\"white\" scale=4",
    );
    // The same source list beside other chains' layers agrees.
    let parsed = do_parse(&format!(
        "{a}material \"b\" {{ glass {{\n\
             film {{ noise 0.5; }}\n\
             source {{ noise 0.3 type=\"fine\"; noise 0.1 type=\"white\" scale=4; }}\n\
             transmit {{ noise 0.2; tint; }}\n\
         }}; }}\n"
    ));
    assert_eq!(
        parsed.backdrop_grain(),
        Some(BackdropGrain {
            layers: [
                backdrop(0.3, NoiseType::Fine, 1., 0),
                backdrop(0.1, NoiseType::White, 4., 1),
                None,
                None,
            ],
        })
    );
    // Length, order and scale each disagree.
    for (b, listed) in [
        ("noise 0.3 type=\"fine\"", "[0.3 fine slot 0]"),
        (
            "noise 0.1 type=\"white\" scale=4; noise 0.3 type=\"fine\"",
            "[0.1 white scale 4 slot 0, 0.3 fine slot 1]",
        ),
        (
            "noise 0.3 type=\"fine\"; noise 0.1 type=\"white\" scale=8",
            "[0.3 fine slot 0, 0.1 white scale 8 slot 1]",
        ),
    ] {
        let b = material(&source_material("b", b));
        assert_eq!(
            crate::material::optics::noise::backdrop_grain(&[material(&a), b]),
            Err(format!(
                "materials \"a\" and \"b\" write different `source` noise \
                 ([0.3 fine slot 0, 0.1 white scale 4 slot 1], {listed}); source grain is \
                 one setting per output"
            )),
            "{listed}"
        );
    }
}

#[test]
fn colour_chain_source_slots_are_part_of_the_agreement() {
    let pair = |a: &str, b: &str| {
        crate::material::optics::noise::backdrop_grain(&[
            material(&source_material("a", a)),
            material(&source_material("b", b)),
        ])
    };
    let layers = "noise 0.3 type=\"fine\" slot=3; noise 0.1 slot=1";
    assert_eq!(
        pair(layers, layers),
        Ok(Some(BackdropGrain {
            layers: [
                backdrop(0.3, NoiseType::Fine, 1., 3),
                backdrop(0.1, NoiseType::White, 1., 1),
                None,
                None,
            ],
        }))
    );
    // The same ordered grain on different explicit slots disagrees.
    assert_eq!(
        pair(layers, "noise 0.3 type=\"fine\" slot=2; noise 0.1 slot=1"),
        Err(String::from(
            "materials \"a\" and \"b\" write different `source` noise \
             ([0.3 fine slot 3, 0.1 white slot 1], [0.3 fine slot 2, 0.1 white slot 1]); \
             source grain is one setting per output"
        ))
    );
    // So do the same layers on the same slots in reverse order: the order
    // is the order they are applied in.
    assert_eq!(
        pair(layers, "noise 0.1 slot=1; noise 0.3 type=\"fine\" slot=3"),
        Err(String::from(
            "materials \"a\" and \"b\" write different `source` noise \
             ([0.3 fine slot 3, 0.1 white slot 1], [0.1 white slot 1, 0.3 fine slot 3]); \
             source grain is one setting per output"
        ))
    );
    // An implicit slot and the explicit slot it resolves to agree.
    assert!(matches!(pair("noise 0.3", "noise 0.3 slot=0"), Ok(Some(_))));
}

/// A valid material that contributes source grain.
const GRAINED: &str = "material \"good\" { glass { source { noise 0.3 type=\"fine\"; }; }; }\n";

/// Rejected definitions, each with source grain that disagrees with
/// `GRAINED`, and the diagnostic each owes: three the chain rules refuse, a
/// slot outside its range, an unknown stage and the old `site=` property,
/// which the decoder reports while leaving the rest of the block read, and a
/// rule outside the chains.
const REJECTED: [(&str, &str); 7] = [
    (
        "source { noise 0.9; }\ntransmit { noise 0.1 slot=2; tint; }\nfilm { noise 0.1 slot=2; }",
        "material bad: film: noise slot 2 is already used in `transmit`",
    ),
    (
        "source { noise 0.9; noise 0.9; }\ntransmit { noise 0.1; noise 0.1; noise 0.1; tint; }",
        "material bad: transmit: at most 4 noise stages across `source`, `transmit` and `film`, \
         found 5",
    ),
    (
        "source { noise 0.9; tint; }",
        "material bad: source: tint cannot be placed here",
    ),
    (
        "source { noise 0.9 slot=4; }",
        "slot must be a whole number from 0 to 3",
    ),
    (
        "source { noise 0.9; prune; }",
        "unknown colour stage `prune` in `source`",
    ),
    (
        "source { noise 0.9; noise 0.2 site=\"backdrop\"; }",
        "`site=` was replaced by the block a noise layer is written in",
    ),
    (
        "source { noise 0.9; }\nbevel 2\noffset-x 6",
        "offset must not exceed bevel",
    ),
];

#[test]
fn colour_chains_rejected_definitions_stay_out_of_the_post_include_checks() {
    let remap = "layer-rule {\n    match namespace=\"^bar$\"\n    surface-remap {\n        \
                 surface \"#151310\"\n        container \"#221f1c\"\n        outline \"#4d453c\"\n        \
                 material \"bad\"\n    }\n}\n";
    for (body, primary) in REJECTED {
        let bad = format!("material \"bad\" {{ glass {{\n{body}\n}}; }}\n");

        // Written directly, before and after the valid material.
        for text in [
            format!("{GRAINED}{bad}{remap}"),
            format!("{remap}{bad}{GRAINED}"),
        ] {
            let err = remap_err(&text);
            assert!(err.contains(primary), "{body}: {err}");
            // The rejected definition is neither compared for grain nor
            // checked against the remap's range.
            assert!(!err.contains("write different `source` noise"), "{err}");
            assert!(!err.contains("surface-remap:"), "{err}");
        }

        // It does not stand in for a valid material either: the two valid ones that
        // disagree are the ones named, whichever side of them it is written on.
        let other = source_material("other", "noise 0.6");
        for text in [
            format!("{GRAINED}{bad}{other}"),
            format!("{bad}{GRAINED}{other}"),
        ] {
            let err = remap_err(&text);
            assert!(err.contains(primary), "{body}: {err}");
            assert!(
                err.contains("materials \"good\" and \"other\" write different `source` noise"),
                "{body}: {err}"
            );
        }

        // Through an include.
        let err = parse_files(&[
            (
                "config.kdl",
                &format!("include \"bad.kdl\"\n{GRAINED}{remap}"),
            ),
            ("bad.kdl", &bad),
        ])
        .expect_err("the included definition is rejected");
        let err = format!("{:?}", miette::Report::new(err))
            .split_whitespace()
            .filter(|word| *word != "│")
            .collect::<Vec<_>>()
            .join(" ");
        assert!(err.contains(primary), "{body}: {err}");
        assert!(!err.contains("write different `source` noise"), "{err}");
    }

    // The valid material's grain is still compared with another valid one.
    let err = remap_err(&format!(
        "{GRAINED}{}",
        source_material("other", "noise 0.9")
    ));
    assert!(err.contains("write different `source` noise"), "{err}");
}

/// `REMAP_GLASS` with `chain` added to its `glass` block.
fn remap_chain_config(chain: &str) -> String {
    remap_config(REMAP_BODY).replace(
        "attenuation-distance 12",
        &format!("attenuation-distance 12\n{chain}"),
    )
}

#[test]
fn remap_colour_chain_rejects_tint_left_out_of_transmit() {
    for chain in ["transmit { }", "transmit { saturation 1; noise 0; }"] {
        let err = remap_err(&remap_chain_config(chain));
        assert!(
            err.contains(
                "surface-remap: material \"tg\" leaves tint out of transmit; \
                 the shell match supports glass whose transmitted light is tinted by its body"
            ),
            "{chain}: {err}"
        );
    }
}

#[test]
fn remap_colour_chain_rejects_saturation_after_tint() {
    for amount in ["0", "2", "0.99"] {
        let err = remap_err(&remap_chain_config(&format!(
            "transmit {{ tint; saturation {amount}; }}"
        )));
        assert!(
            err.contains(
                "surface-remap: material \"tg\" has saturation after tint in transmit; \
                 the shell match supports a saturation of 1 there"
            ),
            "{amount}: {err}"
        );
    }
}

#[test]
fn remap_colour_chain_rejects_active_noise_after_tint() {
    for (chain, site) in [
        ("transmit { tint; noise 0.2; }", "transmit"),
        (
            "transmit { saturation 0.5; tint; noise 0.01 type=\"lightness\"; }",
            "transmit",
        ),
        ("film { noise 0.2; }", "film"),
        (
            "transmit { noise 0.3; tint; }\nfilm { noise 0; noise 0.05; }",
            "film",
        ),
    ] {
        let err = remap_err(&remap_chain_config(chain));
        assert!(
            err.contains(&format!(
                "surface-remap: material \"tg\" has noise after tint in {site}; \
                 the shell match supports an amount of 0 there"
            )),
            "{chain}: {err}"
        );
    }
}

#[test]
fn remap_colour_chain_accepts_neutral_stages_after_tint() {
    for chain in [
        // The default order, absent and written.
        "",
        "transmit { saturation 0.5; noise 0.3; tint; }",
        // Zero grain and neutral saturation after tint do nothing.
        "transmit { tint; saturation 1; noise 0; }\nfilm { noise 0; }",
        // Saturation and noise before tint, and `source` noise, are scaled
        // by the body like the backdrop.
        "source { noise 0.4; }\ntransmit { noise 1 type=\"lightness\"; saturation 3; tint; }",
    ] {
        do_parse(&remap_chain_config(chain));
    }
}

#[test]
fn remap_colour_chain_limits_apply_to_remapped_glass_only() {
    // The same glass with no remap naming it may use any legal chain.
    for chain in [
        "transmit { }",
        "transmit { tint; saturation 0; noise 0.5; }",
        "film { noise 0.2; }",
    ] {
        let glass = REMAP_GLASS.replace(
            "attenuation-distance 12",
            &format!("attenuation-distance 12\n{chain}"),
        );
        do_parse(&glass);
    }
}

#[test]
fn an_omitted_backdrop_blur_resolves_to_the_default() {
    let parsed = do_parse(
        r##"
            material "frost" {
                glass {}
            }
            "##,
    );
    assert!(!parsed.materials[0].resolve().glass.backdrop_blur);
}

#[test]
fn backdrop_blur_rejects_a_non_boolean() {
    do_parse_err(
        r##"
            material "frost" {
                glass {
                    backdrop-blur 0.5
                }
            }
            "##,
    );
}

#[test]
fn material_rejects_out_of_range_parameter() {
    let err = do_parse_err(
        r##"
            material "frost" {
                glass {
                    ior 4.0
                }
            }
            "##,
    );
    assert!(err.contains("value must be between 1 and 3"), "{err}");
}

#[test]
fn material_accepts_bevel_and_offset() {
    let config = do_parse(
        r##"
            material "frost" {
                glass {
                    bevel 20
                    offset-x -8
                    offset-y 4
                }
            }
            "##,
    );
    let g = config.materials[0].resolve().glass;
    assert_eq!(g.bevel, 20.);
    assert_eq!(g.offset_x, -8.);
    assert_eq!(g.offset_y, 4.);
}

#[test]
fn material_defaults_bevel_and_offset() {
    let config = do_parse(
        r##"
            material "frost" {
                glass {}
            }
            "##,
    );
    let g = config.materials[0].resolve().glass;
    assert_eq!(g.bevel, 12.);
    assert_eq!(g.offset_x, 6.);
    assert_eq!(g.offset_y, 6.);
}

#[test]
fn material_rejects_removed_lip_and_shift() {
    for node in ["lip 6", "shift-x 6", "shift-y 6"] {
        let err = do_parse_err(&format!(
            "material \"frost\" {{\n    glass {{\n        {node}\n    }}\n}}\n"
        ));
        assert!(err.contains("unexpected node"), "{node}: {err}");
    }
}

#[test]
fn material_rejects_out_of_range_bevel() {
    let err = do_parse_err(
        r##"
            material "frost" {
                glass {
                    bevel 200
                }
            }
            "##,
    );
    assert!(err.contains("value must be between 0 and 128"), "{err}");
}

#[test]
fn material_rejects_offset_exceeding_bevel() {
    let err = do_parse_err(
        r##"
            material "frost" {
                glass {
                    bevel 10
                    offset-y -12
                }
            }
            "##,
    );
    assert!(err.contains("offset must not exceed bevel"), "{err}");
}

#[test]
fn material_offset_rule_applies_inside_an_include() {
    // Includes decode through the same `"material"` arm, so the check
    // must fire there rather than only on the root file.
    let err = parse_files_err(&[
        ("main.kdl", "include \"other.kdl\"\n"),
        (
            "other.kdl",
            "material \"frost\" { glass { bevel 4; offset-x 9; }; }\n",
        ),
    ]);
    assert!(err.contains("offset must not exceed bevel"), "{err}");
}

#[test]
fn material_rejects_out_of_range_fractional_parameter() {
    let err = do_parse_err(
        r##"
            material "frost" {
                glass {
                    jelly-flex 0.5
                }
            }
            "##,
    );
    assert!(err.contains("value must be between 0 and 0.02"), "{err}");
}

#[test]
fn material_rejects_zero_attenuation_distance() {
    let err = do_parse_err(
        r##"
            material "frost" {
                glass {
                    attenuation-distance 0
                }
            }
            "##,
    );
    assert!(
        err.contains("value must be greater than 0 and at most 65535"),
        "{err}"
    );
}

#[test]
fn material_rejects_removed_samples() {
    let err = do_parse_err(
        r##"
            material "frost" {
                glass {
                    samples 8
                }
            }
            "##,
    );
    assert!(err.contains("unexpected node"), "{err}");
}

#[test]
fn material_accepts_distortion_with_scale() {
    let config = do_parse(
        r##"
            material "frost" {
                glass {
                    distortion 0.5 scale=1.5
                }
            }
            "##,
    );
    let g = config.materials[0].resolve().glass;
    assert_eq!(g.distortion, 0.5);
    assert_eq!(g.distortion_scale, 1.5);
}

#[test]
fn material_distortion_scale_defaults_without_the_property() {
    let config = do_parse(
        r##"
            material "frost" {
                glass {
                    distortion 0.5
                }
            }
            "##,
    );
    let g = config.materials[0].resolve().glass;
    assert_eq!(g.distortion_scale, 0.5);
}

#[test]
fn material_rejects_removed_distortion_scale_node() {
    let err = do_parse_err(
        r##"
            material "frost" {
                glass {
                    distortion-scale 1.5
                }
            }
            "##,
    );
    assert!(err.contains("unexpected node"), "{err}");
}

#[test]
fn material_rejects_a_scale_without_an_amplitude() {
    let err = do_parse_err(
        r##"
            material "frost" {
                glass {
                    distortion scale=1.5
                }
            }
            "##,
    );
    // The amplitude is a required argument, so an orphan scale is a
    // parse error rather than an accepted no-op.
    assert!(!err.is_empty(), "{err}");
}

#[test]
fn material_rejects_duplicate_name() {
    let err = do_parse_err(
        r##"
            material "frost" {
                glass {}
            }

            material "frost" {
                glass {
                    ior 1.2
                }
            }
            "##,
    );
    assert!(err.contains("duplicate material: frost"), "{err}");
}

#[test]
fn material_allows_distinct_names() {
    let parsed = do_parse(
        r##"
            material "frost" {
                glass {}
            }

            material "clear" {
                glass {}
            }
            "##,
    );
    assert_eq!(parsed.materials.len(), 2);
    assert_eq!(parsed.materials[1].name, "clear");
}

#[test]
fn material_rejects_missing_type_block() {
    let err = do_parse_err(r##"material "frost" {}"##);
    assert!(err.contains("glass"), "{err}");
}

#[test]
fn material_rejects_two_type_blocks() {
    let err = do_parse_err(
        r##"
            material "frost" {
                glass {}
                glass {}
            }
            "##,
    );
    assert!(
        err.contains("duplicate node `glass`, single node expected"),
        "{err}"
    );
}

#[test]
fn material_signals_retained_case_fixtures_validate() {
    use std::time::Duration;

    use crate::material::{AttentionResponse, FocusResponse, ImpulseResponse};
    use crate::signal::SignalMotionPolicy;
    use crate::PresetSize;

    const KITTY_OPTS: &str = "\"--config\" \"NONE\" \"-o\" \"cursor_blink_interval=0\" \
                              \"-o\" \"cursor_stop_blinking_after=0\" \"-o\" \"background_opacity=0.6\"";

    let build_config = |idle_ms: u32, extra: &[&str]| {
        let mut signal_body = format!("idle-after-ms {idle_ms};");
        let mut out = format!(
            "material \"tg\" {{ glass {{}}; response \"default\" {{ ring-beam-speed 0; }}; }}\n\
             window-rule {{ match app-id=\"^kitty$\"; material \"tg\"; }}\n\
             spawn-at-startup \"swaybg\" \"-i\" \"/tmp/checker.png\"\n\
             spawn-at-startup \"kitty\" {KITTY_OPTS} \"--hold\" \"true\"\n"
        );
        for line in extra {
            if let Some(rest) = line.strip_prefix("signal") {
                let inner = rest
                    .trim()
                    .trim_start_matches('{')
                    .trim_end_matches('}')
                    .trim();
                signal_body.push(' ');
                signal_body.push_str(inner);
            } else {
                out.push_str(line);
                out.push('\n');
            }
        }
        out.push_str(&format!("signal {{ {signal_body} }}\n"));
        out
    };

    let no_material_kdl = format!(
        "spawn-at-startup \"swaybg\" \"-i\" \"/tmp/checker.png\"\n\
         spawn-at-startup \"kitty\" {KITTY_OPTS} \"--hold\" \"true\"\n\
         layout {{ focus-ring {{ off; }}; }}\n"
    );

    let fixtures: [(&str, String); 13] = [
        ("base", build_config(0, &[])),
        ("motion-off", build_config(0, &["signal { motion \"off\"; }"])),
        (
            "reduced",
            build_config(0, &["signal { motion \"reduced\"; }"]),
        ),
        ("slowdown", build_config(0, &["animations { slowdown 3; }"])),
        (
            "narrow",
            build_config(
                0,
                &["layout { gaps 0; default-column-width { proportion 0.1; }; }"],
            ),
        ),
        (
            "attention-none",
            build_config(
                0,
                &[
                    "material \"tg2\" { glass {}; response \"default\" { attention \"none\"; ring-beam-speed 0; }; }",
                    "window-rule { match app-id=\"^kitty$\"; material \"tg2\"; }",
                ],
            ),
        ),
        (
            "impulse-none",
            build_config(
                0,
                &[
                    "material \"tg2\" { glass {}; response \"default\" { ping \"none\"; done \"none\"; error \"none\"; ring-beam-speed 0; }; }",
                    "window-rule { match app-id=\"^kitty$\"; material \"tg2\"; }",
                ],
            ),
        ),
        (
            "beam",
            build_config(
                0,
                &[
                    "material \"tg2\" { glass {}; response \"default\" { ring-beam-speed 1200; ring-gap 8; }; }",
                    "window-rule { match app-id=\"^kitty$\"; material \"tg2\"; }",
                ],
            ),
        ),
        (
            "beam-anim-off",
            build_config(
                0,
                &[
                    "material \"tg2\" { glass {}; response \"default\" { ring-beam-speed 1200; ring-gap 8; }; }",
                    "window-rule { match app-id=\"^kitty$\"; material \"tg2\"; }",
                    "animations { off; }",
                ],
            ),
        ),
        (
            "beam-reduced",
            build_config(
                0,
                &[
                    "material \"tg2\" { glass {}; response \"default\" { ring-beam-speed 1200; ring-gap 8; }; }",
                    "window-rule { match app-id=\"^kitty$\"; material \"tg2\"; }",
                    "signal { motion \"reduced\"; }",
                ],
            ),
        ),
        (
            "focus-none",
            build_config(
                0,
                &[
                    "material \"tg2\" { glass {}; response \"default\" { focus \"none\"; ring-beam-speed 1200; ring-gap 8; }; }",
                    "window-rule { match app-id=\"^kitty$\"; material \"tg2\"; }",
                    "layout { focus-ring { off; }; }",
                ],
            ),
        ),
        ("no-material", no_material_kdl),
        ("idle-5s", build_config(5000, &[])),
    ];

    let parsed: std::collections::HashMap<&str, Config> = fixtures
        .iter()
        .map(|(name, kdl)| (*name, do_parse(kdl)))
        .collect();

    let resolved = |cfg: &Config, mat_name: &str| {
        cfg.materials
            .iter()
            .find(|m| m.name == mat_name)
            .unwrap_or_else(|| panic!("missing material {mat_name}"))
            .resolve()
    };

    assert_eq!(parsed["base"].signal.idle_after, Duration::ZERO);
    assert_eq!(parsed["base"].signal.motion, SignalMotionPolicy::Full);
    assert_eq!(
        resolved(&parsed["base"], "tg")
            .response(None)
            .ring_beam_speed,
        0.0
    );

    assert_eq!(parsed["motion-off"].signal.idle_after, Duration::ZERO);
    assert_eq!(parsed["motion-off"].signal.motion, SignalMotionPolicy::Off);

    assert_eq!(parsed["reduced"].signal.idle_after, Duration::ZERO);
    assert_eq!(parsed["reduced"].signal.motion, SignalMotionPolicy::Reduced);

    assert_eq!(parsed["slowdown"].animations.slowdown, 3.0);
    assert_eq!(parsed["slowdown"].signal.idle_after, Duration::ZERO);

    assert_eq!(parsed["narrow"].layout.gaps, 0.0);
    assert_eq!(
        parsed["narrow"].layout.default_column_width,
        Some(PresetSize::Proportion(0.1))
    );

    let attn = resolved(&parsed["attention-none"], "tg2").response(None);
    assert_eq!(attn.attention, AttentionResponse::None);
    assert_eq!(attn.ring_beam_speed, 0.0);

    let imp = resolved(&parsed["impulse-none"], "tg2").response(None);
    assert_eq!(imp.ping, ImpulseResponse::None);
    assert_eq!(imp.done, ImpulseResponse::None);
    assert_eq!(imp.error, ImpulseResponse::None);
    assert_eq!(imp.ring_beam_speed, 0.0);

    let beam = resolved(&parsed["beam"], "tg2").response(None);
    assert_eq!(beam.ring_beam_speed, 1200.0);
    assert_eq!(beam.ring_gap, 8.0);
    assert!(!parsed["beam"].animations.off);
    assert_eq!(parsed["beam"].signal.motion, SignalMotionPolicy::Full);

    assert!(parsed["beam-anim-off"].animations.off);
    assert_eq!(
        resolved(&parsed["beam-anim-off"], "tg2")
            .response(None)
            .ring_beam_speed,
        1200.0
    );

    assert_eq!(
        parsed["beam-reduced"].signal.motion,
        SignalMotionPolicy::Reduced
    );
    assert_eq!(
        resolved(&parsed["beam-reduced"], "tg2")
            .response(None)
            .ring_beam_speed,
        1200.0
    );

    let focus_none = resolved(&parsed["focus-none"], "tg2").response(None);
    assert_eq!(focus_none.focus, FocusResponse::None);
    assert_eq!(focus_none.ring_beam_speed, 1200.0);
    assert!(parsed["focus-none"].layout.focus_ring.off);

    assert!(parsed["no-material"].materials.is_empty());
    assert!(parsed["no-material"].layout.focus_ring.off);

    assert_eq!(
        parsed["idle-5s"].signal.idle_after,
        Duration::from_millis(5000)
    );
    assert_eq!(parsed["idle-5s"].signal.motion, SignalMotionPolicy::Full);
}

#[test]
fn attention_rate_is_zero_or_a_rate_a_clock_can_hold() {
    // A rate just above 0 gives a swing of years, past what a deadline can carry.
    for rate in ["0.001", "1e-19"] {
        let err = parse_files_err(&[(
            "config.kdl",
            &format!(
                r#"material "tg" {{ glass {{}}; response "default" {{}}; response "slow" {{ attention-rate {rate}; }}; }}"#
            ),
        )]);
        assert!(
            err.contains("attention-rate must be 0 or at least 0.01"),
            "{rate}: {err}"
        );
    }
    for rate in ["0", "0.01", "4"] {
        parse_files(&[(
            "config.kdl",
            &format!(
                r#"material "tg" {{ glass {{}}; response "default" {{ attention-rate {rate}; }}; }}"#
            ),
        )])
        .unwrap();
    }
}

#[test]
fn attention_light_keys_default_bound_and_inherit() {
    let parsed = parse_files(&[("config.kdl", r#"material "tg" { glass {}; }"#)]).unwrap();
    let d = parsed.materials[0].resolve().response(None);
    assert_eq!(
        (
            d.attention_rate,
            d.attention_travel,
            d.attention_intensity,
            d.attention_softness,
            d.attention_width
        ),
        (1., 0.25, 1., 24., 3.)
    );

    let parsed = parse_files(&[(
        "config.kdl",
        r#"material "tg" { glass {}; response "default" { attention-rate 0.5; attention-travel 0.1; attention-intensity 2; attention-softness 96; }; response "still" { attention-rate 0; }; }"#,
    )])
    .unwrap();
    let m = parsed.materials[0].resolve();
    let d = m.response(None);
    assert_eq!(
        (
            d.attention_rate,
            d.attention_travel,
            d.attention_intensity,
            d.attention_softness
        ),
        (0.5, 0.1, 2., 96.)
    );
    let still = m.response(Some("still"));
    assert_eq!(still.attention_rate, 0.);
    assert_eq!(still.attention_softness, 96., "inherits from default");
    let parsed = parse_files(&[(
        "config.kdl",
        r#"material "tg" { glass {}; response "default" { attention-width 3; }; response "wide" { attention-width 0; }; }"#,
    )])
    .unwrap();
    let m = parsed.materials[0].resolve();
    assert_eq!(m.response(None).attention_width, 3.);
    assert_eq!(m.response(Some("wide")).attention_width, 0.);

    for (line, range) in [
        ("attention-rate 4.5;", "0 and 4"),
        ("attention-rate -1;", "0 and 4"),
        ("attention-travel 1.5;", "0 and 1"),
        ("attention-intensity 3.5;", "0 and 3"),
        ("attention-softness 0;", "1 and 512"),
        ("attention-softness 513;", "1 and 512"),
        ("attention-width -1;", "0 and 64"),
        ("attention-width 65;", "0 and 64"),
    ] {
        let err = response_line_err(line);
        assert!(
            err.contains(&format!("value must be between {range}")),
            "{line}: {err}"
        );
    }
}
