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

        // The transmit chain: the material's colour stages, once, on the
        // averaged linear backdrop, in the order its `transmit` block gives.
        // The chain also computes the structural cosine, Fresnel and
        // Beer-Lambert transmittance (setFragOptics): just before tint, or
        // last when the chain has no tint, so that in the default order they
        // do not cross the noise stage's register-pressure peak. The Fresnel
        // term is read in a statement of its own: the chain call writes it,
        // and GLSL leaves the order in which a product's operands are
        // evaluated undefined.
        vec3 transmitted = chain_transmit(sampled, f);
        transmitted *= 1.0 - f.fresnel;

        vec3 within = ring_light(f);
        within += aurora_light(f);

        vec3 specular = glint_light(f);
        // Specular hooks, in this fixed order (render-pipeline.md stage 6).
        specular = reflection_specular(specular, f);
        specular = edge_highlight_specular(specular, f);
        specular = iridescence_specular(specular, f);

        vec3 emissive = sweeps_light(f);
        emissive += attention_light_light(f);

        vec3 glassColor = linearToSrgb(transmitted + within + specular + emissive);
        // The film chain: the material's `film` stages over the finished,
        // encoded glass.
        glassColor = chain_film(glassColor, f);
        glassed = vec4(glassColor, 1.0) * coverage;
    }

    // Compositing contract: opaque window pixels pass through
    // untouched; the slab contributes only through window transparency
    // and outside the window. Premultiplied throughout; window-rule
    // opacity arrives once, as niri_alpha.
    vec4 color = win + (1.0 - win.a) * glassed;
    gl_FragColor = color * niri_alpha;
}
