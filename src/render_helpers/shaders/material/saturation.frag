// Optic: saturation, a colour stage of the transmit chain
// (render-pipeline.md, colour chains). Neutral at 1.
uniform float mat_saturation;

vec3 saturation_colour(vec3 color, Frag f, int slot) {
    if (mat_saturation == 1.0)
        return color;
    vec3 encoded = linearToSrgb(color);
    const vec3 luma = vec3(0.2126, 0.7152, 0.0722);
    return srgbToLinear(mix(vec3(dot(encoded, luma)), encoded, mat_saturation));
}
