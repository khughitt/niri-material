void main() {
    vec2 v = niri_v_coords;
#ifdef MATERIAL_VIEW
    // During a swing the drawn quad is the footprint; v stays the resting area's UV.
    if (mat_view_on == 1)
        v = mat_view_quad.xy + niri_v_coords * mat_view_quad.zw;
#endif
    // The view trace and fragment geometry use the same pre-hit position.
    vec2 p = v * mat_area_size;
#ifdef MATERIAL_VIEW
    bool hasDecal;
    vec2 winV = viewWindowUv(v, p, hasDecal);
#endif

    // Window sample: zero outside the texture footprint. Corner clipping
    // already happened when the window elements rendered into the
    // offscreen, so the texture is final window content.
    vec4 win = vec4(0.0);
#ifdef MATERIAL_VIEW
    if (hasDecal && inRect(winV, mat_geo_rect)) {
        vec2 wv = (winV - mat_geo_rect.xy) / mat_geo_rect.zw;
#else
    if (inRect(v, mat_geo_rect)) {
        vec2 wv = (v - mat_geo_rect.xy) / mat_geo_rect.zw;
#endif
        win = texture2D(niri_tex_win, mat_win_rect.xy + wv * mat_win_rect.zw);
    }
    if (win.a == 1.0) {
        gl_FragColor = win * niri_alpha;
        return;
    }

    float coverage;
    Frag f = buildFrag(v, p, coverage);
#ifdef MATERIAL_VIEW
    // The frozen renders' probes (src/tests/view_tilt.rs): a spill gain of -1 paints wall hits
    // magenta and leaves the rest clear; -2 writes the coverage as grey, and a coverage outside
    // [0, 1], NaN included, as green. Only the test hook uploads a negative gain.
    if (f.viewOn && mat_view.w < 0.0) {
        if (mat_view.w < -1.5) {
            if (!(coverage >= 0.0 && coverage <= 1.0))
                gl_FragColor = vec4(0.0, 1.0, 0.0, 1.0);
            else
                gl_FragColor = vec4(coverage);
        } else {
            gl_FragColor = f.wall && coverage > 0.0 ? vec4(1.0, 0.0, 1.0, 1.0) : vec4(0.0);
        }
        return;
    }
#endif

    vec4 glassed = vec4(0.0);
    if (coverage > 0.0) {
        vec3 n = f.structural;

        // Distortion perturbs the normal before the ray is built (drei
        // computes its distortion normal ahead of the sample loop too).
        // Position is element-local; continuity across slabs is not
        // needed since slabs are visually separate.
        if (mat_distortion > 0.0) {
            vec3 dp = vec3(f.p, 0.0) * (mat_distortion_scale * 0.01);
            n = normalize(n + mat_distortion * vec3(
                snoiseFractal(dp), snoiseFractal(dp.zxy), snoiseFractal(dp.yxz)));
        }

        if (mat_jelly_activity > 0.0 && mat_jelly_ripple > 0.0) {
            vec3 rp = vec3(f.p, 0.0) * 0.005 + mat_jelly_seed;
            vec3 phase = vec3(mat_jelly_time, -mat_jelly_time, -mat_jelly_time) * 0.5;
            vec3 ripple = vec3(
                snoiseJelly(rp + phase),
                snoiseJelly(rp.zxy + phase),
                0.0);
            n = normalize(n + mat_jelly_activity * mat_jelly_ripple * ripple);
        }
#ifdef MATERIAL_VIEW

        // The wall takes its normal as both normals:
        // distortion and ripple do not bend it.
        if (f.viewOn && f.wall)
            n = f.structural;
#endif

        f.perturbed = n;

        // Neutral effects make every tap identical: skip the loop and
        // jitter entirely. Config validation keeps both non-negative, so
        // exact zero agrees with the gates.
        vec3 sampled;
        if (mat_anisotropic_blur == 0.0 && mat_chromatic_aberration == 0.0) {
            sampled = tap(f, mat_ior, f.height);
        } else {
            float count = clamp(mat_samples, 1.0, 8.0);
            vec3 acc = vec3(0.0);
            for (int i = 0; i < 8; ++i) {
                float fi = float(i);
                if (fi >= count)
                    break;
                float r1 = hash12(f.seed + fi * 17.0);
                float r2 = hash12(f.seed + fi * 71.0 + 3.7);
                // Apply the smear to the local height.
                float t = f.height * (1.0 + mat_anisotropic_blur * (fi + r1) / count);
                if (mat_chromatic_aberration > 0.0) {
                    // drei's per-sample per-channel ior spread
                    float spread = mat_chromatic_aberration * (fi + r2) / count;
                    acc.r += tap(f, mat_ior, t).r;
                    acc.g += tap(f, mat_ior * (1.0 + spread), t).g;
                    acc.b += tap(f, mat_ior * (1.0 + 2.0 * spread), t).b;
                } else {
                    acc += tap(f, mat_ior, t);
                }
            }
            sampled = acc / count;
        }

        // Behind hooks act once on the averaged linear backdrop.
        sampled = saturation_behind(sampled, f);
        sampled = noise_behind(sampled, f);

        vec3 transmitted = sampled * f.att * (1.0 - f.fresnel);

        // Ring beam constants: ring.rs holds the same values under the same
        // names, and a test there checks these lines.
        const float BEAM_HEAD_SIGMA = 20.0;
        const float BEAM_TAIL_START = 0.6;
        const float BEAM_TAIL_FRACTION = 0.25;
        const float BEAM_TAIL_MAX = 1200.0;
        const float BEAM_REST = 0.2;
        const float BEAM_SPILL = 0.25;
        const float BEAM_BASE = 0.7;

        vec3 within = vec3(0.0);
        bool showAccent = mat_sig_response.x == 1 && mat_sig_accent.w > 0.0;
        bool showFocus = mat_sig_response.z == 1 && mat_sig_focus.x > 0.0;
        float gap = mat_sig_ring.x;
        float width = mat_sig_ring.y;
        float ringGlow = mat_sig_ring.z;
        float ringRest = mat_sig_ring.w;
        // The ring needs a face to run under, not a chamfer: a flat slab
        // with bevel 0 carries the beam. Only the spill needs the chamfer.
        bool hasLine = f.faceHalf.x > gap && f.faceHalf.y > gap;
        if ((showAccent || showFocus) && hasLine) {
            float depth = mat_thickness * 0.2;
            float ior = 1.0 + (mat_ior - 1.0) * mat_light_ior;
            float ca = mat_chromatic_aberration * 0.1;
            vec2 shift0 = lightShift(f, ior, depth);
            float len0 = length(shift0);
            float cap = 0.5 * gap;
            vec2 base = len0 > cap ? shift0 * (cap / len0) : shift0;
            vec2 q0 = f.p + base;
            vec3 band = vec3(
                filamentBand(f, q0, gap, width, mat_scatter),
                filamentBand(f, q0 + lightShift(f, ior * (1.0 + ca), depth) - shift0,
                             gap, width, mat_scatter),
                filamentBand(f, q0 + lightShift(f, ior * (1.0 + 2.0 * ca), depth) - shift0,
                             gap, width, mat_scatter));
            float presence = mat_sig_accent.w;
            float pulse = mat_sig_response.y == 2 ? mat_sig_breath : 0.0;
            // The accent's own light on the band; at ring-accent 0 the accent
            // only tints the focus light through `color` below.
            float accentGlow = showAccent
                ? (0.15 + 0.35 * mat_sig_level) * (1.0 + pulse * mat_sig_level) * mat_sig_ring_accent
                : 0.0;
            float focusGlow = 0.0;
            float spill = 0.0;
            if (showFocus) {
                float P;
                float s = arcPosition(f, q0, gap, P);
                float head = mat_sig_focus.y;
                // Head amplitude: the fade envelope times the brightness
                // wander ring.rs folded into it. Exactly 0 once the head
                // has finished its lap, so the drain is tail-only.
                float env = mat_sig_focus.z;
                float decay = mat_sig_focus.w;
                float L = min(P * BEAM_TAIL_FRACTION, BEAM_TAIL_MAX);
                // Mirrors ring.rs `comet`. The tail lives wholly inside its
                // branch: outside it exp(-behind / sigma) overflows at rest.
                float dHead = abs(mod(head - s + 0.5 * P, P) - 0.5 * P);
                float headTerm = env * exp(-dHead * dHead / (2.0 * BEAM_HEAD_SIGMA * BEAM_HEAD_SIGMA));
                float behind = head - s;
                float tailTerm = 0.0;
                if (behind > 0.0 && behind < L) {
                    float taper = 1.0 - behind / L;
                    tailTerm = BEAM_TAIL_START * exp(-behind / L)
                             * (1.0 - exp(-behind / BEAM_HEAD_SIGMA)) * taper * taper;
                }
                float moving = decay * (headTerm + tailTerm);
                focusGlow = mat_sig_focus.x * BEAM_BASE * ringGlow * (moving + BEAM_REST * ringRest);
                // Light inside the glass leaks at its edge: on the chamfer,
                // the beam's brightness at the nearest point of the line,
                // falling off toward the silhouette along u.
                if (f.chamfer > 0.0 && f.innerDist > 0.0) {
                    spill = mat_sig_focus.x * BEAM_BASE * ringGlow * BEAM_SPILL * moving * (1.0 - f.across);
                }
#ifdef MATERIAL_VIEW
                // Guided light leaves the slab at the wall at the face-edge strength.
                if (f.wall)
                    spill = mat_sig_focus.x * BEAM_BASE * ringGlow * BEAM_SPILL * moving * mat_view.w;
#endif
            }
            float glow = (accentGlow * presence + focusGlow) * (1.0 + 2.0 * mat_jelly_activity);
            vec3 color = showAccent
                ? mix(mat_sig_ring_color, mat_sig_accent.rgb, presence)
                : mat_sig_ring_color;
            within += color * glow * band * pow(f.att, vec3(0.2));
            within += color * spill * pow(f.att, vec3(0.2));
        }

        // Within hooks, in OPTICS order (render-pipeline.md within stage).
        within += aurora_within(f);

        // Fresnel edge glint, on the Schlick term computed with the
        // attenuation. Replaces the legacy
        // environment-probe specular on the chamfer; additive to the
        // slab terms. The strength constants are art-directed against the
        // legacy look and validated visually, not physically derived.
        float facing = 0.0;
        if (length(f.structural.xy) > 0.001)
            facing = max(dot(normalize(f.structural.xy),
                             normalize(mat_sig_light.xy)), 0.0);
        vec3 specular = vec3(f.fresnel * (0.15 + 0.85 * facing));
        // Specular hooks, in OPTICS order (render-pipeline.md stage 6).
        specular = reflection_specular(specular, f);
        specular = edge_highlight_specular(specular, f);
        specular = iridescence_specular(specular, f);
        if (mat_sig_accent.w > 0.0 && mat_sig_light.z > 0.0)
            specular = mix(specular, specular * mat_sig_accent.rgb * 2.0,
                           mat_sig_light.z * mat_sig_accent.w);

        vec3 emissive = vec3(0.0);

        float diag = (f.p.x + f.p.y) / (mat_area_size.x + mat_area_size.y);
        for (int k = 0; k < 4; ++k) {
            int sel = k == 0 ? mat_sig_impulse_resp.x : k == 1 ? mat_sig_impulse_resp.y
                    : k == 2 ? mat_sig_impulse_resp.z : mat_sig_impulse_resp.w;
            if (sel != 3)
                continue;
            float env = k == 0 ? mat_sig_impulse_env.x : k == 1 ? mat_sig_impulse_env.y
                      : k == 2 ? mat_sig_impulse_env.z : mat_sig_impulse_env.w;
            float prog = k == 0 ? mat_sig_impulse_prog.x : k == 1 ? mat_sig_impulse_prog.y
                       : k == 2 ? mat_sig_impulse_prog.z : mat_sig_impulse_prog.w;
            vec3 rgb = k == 0 ? mat_sig_impulse_rgb0 : k == 1 ? mat_sig_impulse_rgb1
                     : k == 2 ? mat_sig_impulse_rgb2 : mat_sig_impulse_rgb3;
            float d = (diag - prog) / 0.06;
            emissive += rgb * env * 0.5 * exp(-d * d);
        }

        vec3 glassColor = linearToSrgb(transmitted + within + specular + emissive);
        // Post hooks, in OPTICS order (render-pipeline.md stage 9): film grain
        // over the finished, encoded glass.
        glassColor = noise_post(glassColor, f);
        glassed = vec4(glassColor, 1.0) * coverage;
    }

    // Compositing contract: opaque window pixels pass through
    // untouched; the slab contributes only through window transparency
    // and outside the window. Premultiplied throughout; window-rule
    // opacity arrives once, as niri_alpha.
    vec4 color = win + (1.0 - win.a) * glassed;
    gl_FragColor = color * niri_alpha;
}
