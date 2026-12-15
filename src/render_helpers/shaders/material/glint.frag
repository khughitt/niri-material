// The structural normal's Schlick glint, in the key light's colour and weighted
// toward its direction.
vec3 glint_light(Frag f) {
    // Fresnel edge glint, on the Schlick term computed with the
    // attenuation: the key light's reflection, in its colour and
    // weighted toward its direction (docs/materials/glass-optics.md#key-light).
    // Replaces the legacy
    // environment-probe specular on the chamfer; additive to the
    // slab terms. The strength constants are art-directed against the
    // legacy look and validated visually, not physically derived.
    float facing = 0.0;
    if (length(f.structural.xy) > 0.001)
        facing = max(dot(normalize(f.structural.xy),
                         normalize(mat_key_light_dir)), 0.0);
    return mat_key_light_color * (f.fresnel * (0.15 + 0.85 * facing));
}
