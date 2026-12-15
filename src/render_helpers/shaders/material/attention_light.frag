// Attention light (docs/materials/signals.md#attention-light): a soft
// light on the rim, resting where the key light strikes it and
// travelling the face edge. One Gaussian of the distance from its
// centre on that edge, so it fades along the rim and into the face
// alike and turns a corner without a seam. Across the rim it is full,
// or under `attention-width` a second Gaussian about the rim's middle
// line, never wider than a sixth of the rim, so the light touches
// neither the silhouette nor the face.
vec3 attention_light_light(Frag f) {
    if (mat_sig_attention_light == vec3(0.0) || f.faceHalf.x <= 0.0 || f.faceHalf.y <= 0.0)
        return vec3(0.0);
    float P;
    float rest = arcPosition(f, f.faceCenter + mat_key_light_dir * f.faceHalf, 0.0, P);
    vec2 centre = f.faceCenter + arcPoint(f, rest + mat_sig_attention.x * P, 0.0);
    vec2 onFace = f.p - max(f.innerDist, 0.0) * sdRoundedBoxGrad(f.p - f.faceCenter, f.faceHalf, f.faceRadii);
    vec2 d = onFace - centre;
    float sigma = mat_sig_attention.y;
    float band = 1.0;
    if (mat_sig_attention.z > 0.0) {
        float width = min(mat_sig_attention.z, max(f.innerDist - f.outerDist, 0.0) / 6.0);
        float off = 0.5 * (f.innerDist + f.outerDist);
        band = width > 0.0 ? exp(-off * off / (2.0 * width * width)) : 0.0;
    }
    return mat_sig_attention_light * exp(-dot(d, d) / (2.0 * sigma * sigma)) * band;
}
