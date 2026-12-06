// The jelly residual and signal ripples perturb the normal at the same site.
vec3 ripple_normal(vec3 n, Frag f) {
    if (mat_jelly_activity > 0.0 && mat_jelly_ripple > 0.0) {
        vec3 rp = vec3(f.p, 0.0) * 0.005 + mat_jelly_seed;
        vec3 phase = vec3(mat_jelly_time, -mat_jelly_time, -mat_jelly_time) * 0.5;
        vec3 ripple = vec3(
            snoiseJelly(rp + phase),
            snoiseJelly(rp.zxy + phase),
            0.0);
        n = normalize(n + mat_jelly_activity * mat_jelly_ripple * ripple);
    }
    return n;
}
