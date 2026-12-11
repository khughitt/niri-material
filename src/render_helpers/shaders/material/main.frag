void main() {
    vec2 v = niri_v_coords;
#ifdef MATERIAL_VIEW
    // During a swing the drawn quad is the footprint; v stays the resting area's UV.
    if (mat_view_on == 1)
        v = mat_view_quad.xy + niri_v_coords * mat_view_quad.zw;
#endif
    vec2 p = v * mat_area_size;
#ifdef MATERIAL_VIEW

    // The rigid tilt (docs/materials/motion.md#tilted-slab-trace): the slab-local ray and its
    // window-plane hit. The decal is sampled there, and the glass is shaded at the hit; every shift
    // is exactly zero at the identity, and the seed stays on the pixel lattice.
    vec2 winV = v;
    bool hasDecal = true;
    vec2 seed = gl_FragCoord.xy;
    if (mat_view_on == 1) {
        g_view_on = true;
        float frameChamfer;
        slabFrame(frameChamfer);
        g_chamfer = frameChamfer;
        g_rise = min(frameChamfer, mat_thickness);
        viewBegin(p);
        winV = v + g_h0_shift / mat_area_size;
        hasDecal = g_decal_ok;
    }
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
    vec3 surfaceNormal;
    float slabDist;
    float innerDist;
    float slabChamfer;
    float surfaceHeight;
    float bevelAcross;
    vec2 acrossDir;
#ifdef MATERIAL_VIEW
    if (g_view_on) {
        vec2 hitShift = viewHit();
        p = p + hitShift;
        v = v + hitShift / mat_area_size;
        vec2 fb = vec2(dot(mat_view_seed.xy, hitShift), dot(mat_view_seed.zw, hitShift));
        vec2 whole = floor(fb + 0.5);
        seed = gl_FragCoord.xy + whole;
        g_seed_glide = fb - whole;
    }
#endif
    slabSurface(p, coverage, surfaceNormal, slabDist, innerDist, slabChamfer,
                surfaceHeight, bevelAcross, acrossDir);
#ifdef MATERIAL_VIEW
    // The outline coverage and the wall. A face hit far from the outline keeps
    // the coverage slabSurface gave it, which is 1 there.
    if (g_view_on && (!g_face_hit || g_face_near))
        coverage = g_view_coverage;
    if (g_view_on && !g_face_hit) {
        if (g_wall) {
            vec2 gOut = softOuterGrad(p - g_center, g_half, g_outer_r);
            if (gOut == vec2(0.0))
                gOut = sdRoundedBoxGrad(p - g_center, g_half, g_outer_r);
            surfaceNormal = vec3(gOut, 0.0);
            surfaceHeight = g_hit_z + mat_thickness;
            bevelAcross = 1.0;
            acrossDir = gOut;
            slabDist = 0.0;
        }
    }
    // The frozen renders' probes (src/tests/view_tilt.rs): a spill gain of -1 paints wall hits
    // magenta and leaves the rest clear; -2 writes the coverage as grey, and a coverage outside
    // [0, 1], NaN included, as green. Only the test hook uploads a negative gain.
    if (g_view_on && mat_view.w < 0.0) {
        if (mat_view.w < -1.5) {
            if (!(coverage >= 0.0 && coverage <= 1.0))
                gl_FragColor = vec4(0.0, 1.0, 0.0, 1.0);
            else
                gl_FragColor = vec4(coverage);
        } else {
            gl_FragColor = g_wall && coverage > 0.0 ? vec4(1.0, 0.0, 1.0, 1.0) : vec4(0.0);
        }
        return;
    }
#endif

    vec4 glassed = vec4(0.0);
    if (coverage > 0.0) {
        vec3 n = surfaceNormal;

        // Distortion perturbs the normal before the ray is built (drei
        // computes its distortion normal ahead of the sample loop too).
        // Position is element-local; continuity across slabs is not
        // needed since slabs are visually separate.
        if (mat_distortion > 0.0) {
            vec3 dp = vec3(p, 0.0) * (mat_distortion_scale * 0.01);
            n = normalize(n + mat_distortion * vec3(
                snoiseFractal(dp), snoiseFractal(dp.zxy), snoiseFractal(dp.yxz)));
        }

        if (mat_jelly_activity > 0.0 && mat_jelly_ripple > 0.0) {
            vec3 rp = vec3(p, 0.0) * 0.005 + mat_jelly_seed;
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
        if (g_view_on && g_wall)
            n = surfaceNormal;
#endif

        // Neutral effects make every tap identical: skip the loop and
        // jitter entirely. Config validation keeps both non-negative, so
        // exact zero agrees with the gates.
        vec3 sampled;
        if (mat_anisotropic_blur == 0.0 && mat_chromatic_aberration == 0.0) {
            sampled = tap(v, n, mat_ior, surfaceHeight);
        } else {
            float count = clamp(mat_samples, 1.0, 8.0);
            vec3 acc = vec3(0.0);
            for (int i = 0; i < 8; ++i) {
                float fi = float(i);
                if (fi >= count)
                    break;
#ifdef MATERIAL_VIEW
                float r1 = hash12(seed + fi * 17.0);
                float r2 = hash12(seed + fi * 71.0 + 3.7);
#else
                float r1 = hash12(gl_FragCoord.xy + fi * 17.0);
                float r2 = hash12(gl_FragCoord.xy + fi * 71.0 + 3.7);
#endif
                // Today's smear rule applied to the local height.
                float t = surfaceHeight * (1.0 + mat_anisotropic_blur * (fi + r1) / count);
                if (mat_chromatic_aberration > 0.0) {
                    // drei's per-sample per-channel ior spread
                    float spread = mat_chromatic_aberration * (fi + r2) / count;
                    acc.r += tap(v, n, mat_ior, t).r;
                    acc.g += tap(v, n, mat_ior * (1.0 + spread), t).g;
                    acc.b += tap(v, n, mat_ior * (1.0 + 2.0 * spread), t).b;
                } else {
                    acc += tap(v, n, mat_ior, t);
                }
            }
            sampled = acc / count;
        }

        // Behind hooks act once on the averaged linear backdrop.
#ifdef MATERIAL_VIEW
        sampled = saturation_behind(sampled, seed);
        sampled = noise_behind(sampled, seed);
#else
        sampled = saturation_behind(sampled, gl_FragCoord.xy);
        sampled = noise_behind(sampled, gl_FragCoord.xy);
#endif

        // Beer-Lambert along the structural ray to the backdrop plane
        // (docs/materials/glass-optics.md#slab-and-ray-model): the face path is the thickness
        // exactly; on the bevel the glass thins. Distortion moves taps but does not lengthen it.
        float surfaceCosine = clamp(surfaceNormal.z, 0.0, 1.0);
#ifdef MATERIAL_VIEW
        if (g_view_on)
            surfaceCosine = clamp(dot(g_view, surfaceNormal), 0.0, 1.0);
#endif
        vec3 structuralRay = refract(vec3(0.0, 0.0, -1.0), surfaceNormal, 1.0 / mat_ior);
#ifdef MATERIAL_VIEW
        if (g_view_on)
            structuralRay = refract(g_ray, surfaceNormal, 1.0 / mat_ior);
#endif
        float opticalDistance = rayPath(structuralRay, surfaceHeight);
        vec3 att = pow(clamp(mat_attenuation_color.rgb, vec3(0.001), vec3(1.0)),
                       vec3(opticalDistance / mat_attenuation_distance));
        // Schlick from the configured IOR on the structural normal. What the surface reflects is
        // not transmitted (docs/materials/glass-optics.md#fresnel-transmission).
        float f0 = (mat_ior - 1.0) / (mat_ior + 1.0);
        f0 = f0 * f0;
        float fresnel = f0 + (1.0 - f0) * pow(1.0 - surfaceCosine, 5.0);
        vec3 transmitted = sampled * att * (1.0 - fresnel);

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
        bool hasLine = g_face_half.x > gap && g_face_half.y > gap;
        if ((showAccent || showFocus) && hasLine) {
            float depth = mat_thickness * 0.2;
            float ior = 1.0 + (mat_ior - 1.0) * mat_light_ior;
            float ca = mat_chromatic_aberration * 0.1;
            vec2 shift0 = lightShift(n, ior, depth);
            float len0 = length(shift0);
            float cap = 0.5 * gap;
            vec2 base = len0 > cap ? shift0 * (cap / len0) : shift0;
            vec2 q0 = p + base;
            vec3 band = vec3(
                filamentBand(q0, gap, width, mat_scatter),
                filamentBand(q0 + lightShift(n, ior * (1.0 + ca), depth) - shift0,
                             gap, width, mat_scatter),
                filamentBand(q0 + lightShift(n, ior * (1.0 + 2.0 * ca), depth) - shift0,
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
                float s = arcPosition(q0, gap, P);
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
                if (slabChamfer > 0.0 && innerDist > 0.0) {
                    spill = mat_sig_focus.x * BEAM_BASE * ringGlow * BEAM_SPILL * moving * (1.0 - bevelAcross);
                }
#ifdef MATERIAL_VIEW
                // Guided light leaves the slab at the wall at the face-edge strength.
                if (g_wall)
                    spill = mat_sig_focus.x * BEAM_BASE * ringGlow * BEAM_SPILL * moving * mat_view.w;
#endif
            }
            float glow = (accentGlow * presence + focusGlow) * (1.0 + 2.0 * mat_jelly_activity);
            vec3 color = showAccent
                ? mix(mat_sig_ring_color, mat_sig_accent.rgb, presence)
                : mat_sig_ring_color;
            within += color * glow * band * pow(att, vec3(0.2));
            within += color * spill * pow(att, vec3(0.2));
        }

        // Within hooks, in OPTICS order (render-pipeline.md within stage).
        within += aurora_within(p, n, att, innerDist);

        // Fresnel edge glint, on the Schlick term computed with the
        // attenuation: the key light's reflection, in its colour and
        // weighted toward its direction (docs/materials/glass-optics.md#key-light).
        // Replaces the legacy
        // environment-probe specular on the chamfer; additive to the
        // slab terms. The strength constants are art-directed against the
        // legacy look and validated visually, not physically derived.
        float facing = 0.0;
        if (length(surfaceNormal.xy) > 0.001)
            facing = max(dot(normalize(surfaceNormal.xy),
                             normalize(mat_key_light_dir)), 0.0);
        vec3 specular = mat_key_light_color * (fresnel * (0.15 + 0.85 * facing));
#ifdef MATERIAL_VIEW
        Surface surf = Surface(p, v, surfaceNormal, n, surfaceCosine, fresnel, bevelAcross, acrossDir, slabDist, g_view);
#else
        Surface surf = Surface(p, v, surfaceNormal, n, surfaceCosine, fresnel, bevelAcross, acrossDir, slabDist);
#endif
        // Specular hooks, in OPTICS order (render-pipeline.md stage 6).
        specular = reflection_specular(specular, surf);
        specular = edge_highlight_specular(specular, surf);
        specular = iridescence_specular(specular, surf);

        vec3 emissive = vec3(0.0);

        float diag = (p.x + p.y) / (mat_area_size.x + mat_area_size.y);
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

        // Attention light (docs/materials/signals.md#attention-light): a soft
        // light on the rim, resting where the key light strikes it and
        // travelling the face edge. One Gaussian of the distance from its
        // centre on that edge, so it fades along the rim and into the face
        // alike and turns a corner without a seam. Across the rim it is full,
        // or under `attention-width` a second Gaussian about the rim's middle
        // line, never wider than a sixth of the rim, so the light touches
        // neither the silhouette nor the face.
        if (mat_sig_attention_light != vec3(0.0) && g_face_half.x > 0.0 && g_face_half.y > 0.0) {
            float P;
            float rest = arcPosition(g_face_center + mat_key_light_dir * g_face_half, 0.0, P);
            vec2 centre = g_face_center + arcPoint(rest + mat_sig_attention.x * P, 0.0);
            vec2 onFace = p - max(innerDist, 0.0) * sdRoundedBoxGrad(p - g_face_center, g_face_half, g_face_r);
            vec2 d = onFace - centre;
            float sigma = mat_sig_attention.y;
            float band = 1.0;
            if (mat_sig_attention.z > 0.0) {
                float width = min(mat_sig_attention.z, max(innerDist - slabDist, 0.0) / 6.0);
                float off = 0.5 * (innerDist + slabDist);
                band = width > 0.0 ? exp(-off * off / (2.0 * width * width)) : 0.0;
            }
            emissive += mat_sig_attention_light * exp(-dot(d, d) / (2.0 * sigma * sigma)) * band;
        }

        vec3 glassColor = linearToSrgb(transmitted + within + specular + emissive);
        // Post hooks, in OPTICS order (render-pipeline.md stage 9): film grain
        // over the finished, encoded glass.
#ifdef MATERIAL_VIEW
        glassColor = noise_post(glassColor, seed);
#else
        glassColor = noise_post(glassColor, gl_FragCoord.xy);
#endif
        glassed = vec4(glassColor, 1.0) * coverage;
    }

    // Compositing contract: opaque window pixels pass through
    // untouched; the slab contributes only through window transparency
    // and outside the window. Premultiplied throughout; window-rule
    // opacity arrives once, as niri_alpha.
    vec4 color = win + (1.0 - win.a) * glassed;
    gl_FragColor = color * niri_alpha;
}
