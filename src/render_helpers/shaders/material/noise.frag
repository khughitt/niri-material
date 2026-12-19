// Material noise for the transmit and film chains. Slot k's amount, type and
// scale ride component k of the three vectors; a slot no layer of the
// material uses stays at amount 0. The generated chain functions
// (shaders/material_programs.rs) call these with one layer's components and
// its slot's seed offset. Shared grain math is in noise_core.frag.
uniform vec4 mat_noise;
uniform vec4 mat_noise_type;
uniform vec4 mat_noise_scale;
// The largest amount among the material's `source` layers, which the output's
// grain pass renders: here it only keeps the slot-0 layer off its lone path.
uniform float mat_noise_source;

float materialNoiseValue(Frag f, float type, float scale, vec2 offset) {
#ifdef MATERIAL_VIEW
    return noiseValue(f.seed, f.seed + f.seedGlide, type, scale, offset);
#else
    return noiseValue(f.seed, f.seed, type, scale, offset);
#endif
}

// One transmit layer on the running value of a run of adjacent layers:
// encoded unless isLinear, in which case it holds a lightness layer's clamped
// linear result, re-encoded here only because another layer follows.
void noise_colour_layer(inout vec3 v, inout bool isLinear, Frag f,
                        float amount, float type, float scale, vec2 offset) {
    if (amount <= 0.0)
        return;
    if (isLinear) {
        v = linearToSrgb(v);
        isLinear = false;
    }
    float grain = materialNoiseValue(f, type, scale, offset) * amount;
    if (type < 1.5) {
        v = v + vec3(grain);
        return;
    }
    // Retain lightness grain's gamut clamp, keeping its linear result.
    vec3 lab = linearToOklab(srgbToLinear(clamp(v, 0.0, 1.0)));
    lab.x += grain;
    v = clamp(oklabToLinear(lab), 0.0, 1.0);
    isLinear = true;
}

// The slot-0 layer alone at scale 1, on the linear transmitted colour,
// returned in linear light: the pre-layer body verbatim. The layered path
// computes the same values, but the driver compiles its lightness arithmetic
// differently, which moved one pixel by one code against the 4a8b2072
// baseline. The chain picks this path when no other layer of the material is
// active, in any chain: a build before chain blocks carried the backdrop
// layers in this program's vectors, so one of them active chose the layered
// path too.
vec3 noise_colour_lone(vec3 color, Frag f, float amount, float type, vec2 offset) {
    vec3 encoded = linearToSrgb(color);
    vec2 noiseSeed = f.seed + offset;
    if (type < 0.5)
        return srgbToLinear(encoded + (hash12(noiseSeed) - 0.5) * amount);
    float grain = fineGrain(noiseSeed) * amount;
    if (type < 1.5)
        return srgbToLinear(encoded + vec3(grain));
    vec3 lab = linearToOklab(srgbToLinear(clamp(encoded, 0.0, 1.0)));
    lab.x += grain;
    return clamp(oklabToLinear(lab), 0.0, 1.0);
}

// One film layer: the encoded glass after ring, aurora, glint and sweeps,
// before the coverage multiply.
vec3 noise_colour_film(vec3 encoded, Frag f, float amount, float type, float scale,
                       vec2 offset) {
    if (amount <= 0.0)
        return encoded;
    return noiseApply(encoded, materialNoiseValue(f, type, scale, offset) * amount, type);
}
