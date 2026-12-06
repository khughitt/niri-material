// The structural normal’s Schlick glint, weighted toward the signal light.
vec3 glint_light(Frag f) {
    // Fresnel edge glint, on the Schlick term computed with the
    // attenuation. Replaces the legacy
    // environment-probe specular on the chamfer; additive to the
    // slab terms. The strength constants are art-directed against the
    // legacy look and validated visually, not physically derived.
    float facing = 0.0;
    if (length(f.structural.xy) > 0.001)
        facing = max(dot(normalize(f.structural.xy),
                         normalize(mat_sig_light.xy)), 0.0);
    return vec3(f.fresnel * (0.15 + 0.85 * facing));
}
