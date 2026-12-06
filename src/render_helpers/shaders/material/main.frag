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

        n = distortion_normal(n, f);
        n = ripple_normal(n, f);
#ifdef MATERIAL_VIEW

        // The wall takes its normal as both normals:
        // distortion and ripple do not bend it.
        if (f.viewOn && f.wall)
            n = f.structural;
#endif

        f.perturbed = n;

        vec3 sampled = backdrop_taps_sample(f);

        // Behind hooks act once on the averaged linear backdrop.
        sampled = saturation_behind(sampled, f);
        sampled = noise_behind(sampled, f);

        vec3 transmitted = tint_colour(sampled, f, 0) * (1.0 - f.fresnel);

        vec3 within = ring_light(f);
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
