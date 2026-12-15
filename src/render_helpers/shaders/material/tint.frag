// Apply the slab transmittance to the tapped and processed backdrop.
vec3 tint_colour(vec3 sampled, Frag f, int slot) {
    return sampled * f.att;
}
