// Backdrop grain uses the output's compact layer list and an explicit pixel seed.
uniform vec4 mat_noise;
uniform vec4 mat_noise_type;
uniform vec4 mat_noise_scale;

vec3 noiseSourceLayer(vec3 straight, vec2 fragCoord, float amount, float type, float scale,
                      vec2 offset) {
    if (amount <= 0.0)
        return straight;
    return noiseApply(straight, noiseValue(fragCoord, fragCoord, type, scale, offset) * amount, type);
}

// Backdrop: one premultiplied texel of the effect buffer, in the effect
// program. The slots hold the agreed backdrop layers in backdrop-list order,
// independent of the material's slots. A transparent
// texel is left alone; the grain lands on the straight colour and is clamped
// once, because the result is stored in an 8-bit premultiplied texture.
vec4 noise_source(vec4 texel, vec2 fragCoord) {
    if (texel.a <= 0.0
        || (mat_noise.x <= 0.0 && mat_noise.y <= 0.0 && mat_noise.z <= 0.0 && mat_noise.w <= 0.0))
        return texel;
    vec3 straight = texel.rgb / texel.a;
    straight = noiseSourceLayer(straight, fragCoord, mat_noise.x, mat_noise_type.x, mat_noise_scale.x, NOISE_SEED_0);
    straight = noiseSourceLayer(straight, fragCoord, mat_noise.y, mat_noise_type.y, mat_noise_scale.y, NOISE_SEED_1);
    straight = noiseSourceLayer(straight, fragCoord, mat_noise.z, mat_noise_type.z, mat_noise_scale.z, NOISE_SEED_2);
    straight = noiseSourceLayer(straight, fragCoord, mat_noise.w, mat_noise_type.w, mat_noise_scale.w, NOISE_SEED_3);
    return vec4(clamp(straight, 0.0, 1.0) * texel.a, texel.a);
}
