// Procedural distortion bends the structural normal before the refraction taps.
uniform float mat_distortion_scale;

vec3 distortion_normal(vec3 n, Frag f) {
    // Distortion perturbs the normal before the ray is built (drei
    // computes its distortion normal ahead of the sample loop too).
    // Position is element-local; continuity across slabs is not
    // needed since slabs are visually separate.
    if (mat_distortion > 0.0) {
        vec3 dp = vec3(f.p, 0.0) * (mat_distortion_scale * 0.01);
        n = normalize(n + mat_distortion * vec3(
            snoiseFractal(dp), snoiseFractal(dp.zxy), snoiseFractal(dp.yxz)));
    }
    return n;
}
