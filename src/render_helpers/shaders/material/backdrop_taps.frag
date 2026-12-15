// Average the refraction taps, including directional smear and channel spread.
uniform float mat_anisotropic_blur;

// One refraction tap: bend the orthographic ray at the lifted normal, follow
// it to the backdrop plane under height h, and sample the composed background
// there. Offsets are logical px mapped through the element-UV frame; the
// element and the background buffers share the y-down orientation.
vec3 tap(Frag f, float ior, float h) {
    vec3 refr = refract(vec3(0.0, 0.0, -1.0), liftTapNormal(f.perturbed), 1.0 / ior);
#ifdef MATERIAL_VIEW
    if (f.viewOn)
        refr = refract(f.ray, liftTapNormal(f.perturbed), 1.0 / ior);
#endif
    vec2 vv = f.v + (refr.xy * rayPath(refr, h)) / mat_area_size;
#ifdef MATERIAL_VIEW
    // Under a tilt the exit point on the back plane goes through toScreen.
    if (f.viewOn)
        vv += viewScreenShift(vec3(f.v * mat_area_size + refr.xy * rayPath(refr, h), -mat_thickness), f.center)
            / mat_area_size;
#endif
    return srgbToLinear(sampleBackground(vv));
}

vec3 backdrop_taps_sample(Frag f) {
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
    return sampled;
}
