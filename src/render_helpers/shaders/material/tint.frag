// Optic: tint, a colour stage of the transmit chain. Applies the slab
// transmittance to the tapped and processed backdrop; the chain computes it
// (setFragOptics) just before this call.
vec3 tint_colour(vec3 sampled, Frag f, int slot) {
    return sampled * f.att;
}
