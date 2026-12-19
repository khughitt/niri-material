// Source grain uses the output's agreed layer list and an explicit pixel seed.
// Component k is the k-th layer applied; its seed slot rides mat_noise_slot.
uniform vec4 mat_noise;
uniform vec4 mat_noise_type;
uniform vec4 mat_noise_scale;
uniform vec4 mat_noise_slot;

// The seed offset of a slot.
vec2 noiseSeedOffset(float slot) {
    if (slot < 0.5)
        return NOISE_SEED_0;
    if (slot < 1.5)
        return NOISE_SEED_1;
    if (slot < 2.5)
        return NOISE_SEED_2;
    return NOISE_SEED_3;
}

vec3 noiseSourceLayer(vec3 straight, vec2 fragCoord, float amount, float type, float scale,
                      vec2 offset) {
    if (amount <= 0.0)
        return straight;
    return noiseApply(straight, noiseValue(fragCoord, fragCoord, type, scale, offset) * amount, type);
}

// Source: one premultiplied texel of the effect buffer, in the effect
// program. The components hold the agreed source layers in the order they
// apply, each with its own seed slot, apart from the material's. A transparent
// texel is left alone; the grain lands on the straight colour and is clamped
// once, because the result is stored in an 8-bit premultiplied texture.
vec4 noise_source(vec4 texel, vec2 fragCoord) {
    if (texel.a <= 0.0
        || (mat_noise.x <= 0.0 && mat_noise.y <= 0.0 && mat_noise.z <= 0.0 && mat_noise.w <= 0.0))
        return texel;
    vec3 straight = texel.rgb / texel.a;
    straight = noiseSourceLayer(straight, fragCoord, mat_noise.x, mat_noise_type.x, mat_noise_scale.x, noiseSeedOffset(mat_noise_slot.x));
    straight = noiseSourceLayer(straight, fragCoord, mat_noise.y, mat_noise_type.y, mat_noise_scale.y, noiseSeedOffset(mat_noise_slot.y));
    straight = noiseSourceLayer(straight, fragCoord, mat_noise.z, mat_noise_type.z, mat_noise_scale.z, noiseSeedOffset(mat_noise_slot.z));
    straight = noiseSourceLayer(straight, fragCoord, mat_noise.w, mat_noise_type.w, mat_noise_scale.w, noiseSeedOffset(mat_noise_slot.w));
    return vec4(clamp(straight, 0.0, 1.0) * texel.a, texel.a);
}
