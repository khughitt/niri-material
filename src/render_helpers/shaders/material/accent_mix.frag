// Apply the signal accent to the complete specular sum.
vec3 accent_mix_specular(vec3 specular, Frag f) {
    if (mat_sig_accent.w > 0.0 && mat_sig_light.z > 0.0)
        specular = mix(specular, specular * mat_sig_accent.rgb * 2.0,
                       mat_sig_light.z * mat_sig_accent.w);
    return specular;
}
