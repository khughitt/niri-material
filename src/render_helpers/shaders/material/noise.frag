// Material noise hooks for the transmitted backdrop and encoded glass. Four
// slots carry amount, type, site and scale. Shared grain math is in noise_core.frag.
uniform vec4 mat_noise;
uniform vec4 mat_noise_type;
uniform vec4 mat_noise_site;
uniform vec4 mat_noise_scale;

float materialNoiseValue(vec2 fragCoord, float type, float scale, vec2 offset) {
#ifdef MATERIAL_VIEW
    return noiseValue(fragCoord, fragCoord + g_seed_glide, type, scale, offset);
#else
    return noiseValue(fragCoord, fragCoord, type, scale, offset);
#endif
}

bool noiseAt(float site) {
    return (mat_noise.x > 0.0 && mat_noise_site.x == site)
        || (mat_noise.y > 0.0 && mat_noise_site.y == site)
        || (mat_noise.z > 0.0 && mat_noise_site.z == site)
        || (mat_noise.w > 0.0 && mat_noise_site.w == site);
}

// One glass layer on the running value: encoded unless isLinear, in which
// case it holds a lightness layer's clamped linear result, re-encoded here
// only because another glass layer follows.
void noiseBehindLayer(inout vec3 v, inout bool isLinear, vec2 fragCoord,
                      float amount, float type, float site, float scale, vec2 offset) {
    if (amount <= 0.0 || site != 0.0)
        return;
    if (isLinear) {
        v = linearToSrgb(v);
        isLinear = false;
    }
    float grain = materialNoiseValue(fragCoord, type, scale, offset) * amount;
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

// Glass: the averaged linear backdrop, encoded once for the glass layers,
// returned in linear light. A lone slot-0 layer at scale 1 runs the
// pre-layer body verbatim: the layered path computes the same values, but
// the driver compiles its lightness arithmetic differently, which moved one
// pixel by one code against the 4a8b2072 baseline.
vec3 noise_behind(vec3 color, vec2 fragCoord) {
    if (!noiseAt(0.0))
        return color;
    if (mat_noise_site.x == 0.0 && mat_noise_scale.x <= 1.0
        && mat_noise.y <= 0.0 && mat_noise.z <= 0.0 && mat_noise.w <= 0.0) {
        vec3 encoded = linearToSrgb(color);
        vec2 noiseSeed = fragCoord + NOISE_SEED_0;
        if (mat_noise_type.x < 0.5)
            return srgbToLinear(encoded + (hash12(noiseSeed) - 0.5) * mat_noise.x);
        float grain = fineGrain(noiseSeed) * mat_noise.x;
        if (mat_noise_type.x < 1.5)
            return srgbToLinear(encoded + vec3(grain));
        vec3 lab = linearToOklab(srgbToLinear(clamp(encoded, 0.0, 1.0)));
        lab.x += grain;
        return clamp(oklabToLinear(lab), 0.0, 1.0);
    }
    vec3 v = linearToSrgb(color);
    bool isLinear = false;
    noiseBehindLayer(v, isLinear, fragCoord, mat_noise.x, mat_noise_type.x, mat_noise_site.x, mat_noise_scale.x, NOISE_SEED_0);
    noiseBehindLayer(v, isLinear, fragCoord, mat_noise.y, mat_noise_type.y, mat_noise_site.y, mat_noise_scale.y, NOISE_SEED_1);
    noiseBehindLayer(v, isLinear, fragCoord, mat_noise.z, mat_noise_type.z, mat_noise_site.z, mat_noise_scale.z, NOISE_SEED_2);
    noiseBehindLayer(v, isLinear, fragCoord, mat_noise.w, mat_noise_type.w, mat_noise_site.w, mat_noise_scale.w, NOISE_SEED_3);
    return isLinear ? v : srgbToLinear(v);
}

vec3 noisePostLayer(vec3 encoded, vec2 fragCoord, float amount, float type, float site,
                    float scale, vec2 offset) {
    if (amount <= 0.0 || site != 2.0)
        return encoded;
    return noiseApply(encoded, materialNoiseValue(fragCoord, type, scale, offset) * amount, type);
}

// Film: the encoded glass after ring, aurora, glint and sweeps, before the
// coverage multiply.
vec3 noise_post(vec3 encoded, vec2 fragCoord) {
    encoded = noisePostLayer(encoded, fragCoord, mat_noise.x, mat_noise_type.x, mat_noise_site.x, mat_noise_scale.x, NOISE_SEED_0);
    encoded = noisePostLayer(encoded, fragCoord, mat_noise.y, mat_noise_type.y, mat_noise_site.y, mat_noise_scale.y, NOISE_SEED_1);
    encoded = noisePostLayer(encoded, fragCoord, mat_noise.z, mat_noise_type.z, mat_noise_site.z, mat_noise_scale.z, NOISE_SEED_2);
    encoded = noisePostLayer(encoded, fragCoord, mat_noise.w, mat_noise_type.w, mat_noise_site.w, mat_noise_scale.w, NOISE_SEED_3);
    return encoded;
}
