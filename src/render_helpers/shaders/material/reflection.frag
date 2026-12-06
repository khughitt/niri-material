// Optic: reflection (render-pipeline.md stage 6). Neutral at amount 0.
uniform float mat_reflection;

// What a pane edge reflects and pipes from the room around it: the scene just
// beyond the silhouette, sampled outward along the perturbed across-bevel
// direction one thickness further and averaged over five taps along the edge
// (-thickness to +thickness) so a rounded corner does not fan a sharp backdrop
// into spokes. Surface reflection rides raw Schlick (untinted); piped edge
// light adds a u^2 rim profile tinted by attenuation-color over the path back
// to the face edge ((1 - u) * chamfer / attenuation-distance)
// (docs/materials/glass-optics.md#reflection). Zero on the face.
vec3 reflection_specular(vec3 specular, Frag f) {
    if (mat_reflection <= 0.0)
        return specular;
    float wr = mat_reflection * smoothstep(0.0, 0.1, f.across);
    if (wr <= 0.0)
        return specular;
    vec2 bent = f.acrossDir + f.perturbed.xy - f.structural.xy;
    float lb = length(bent);
    vec2 dir = lb > 0.0001 ? bent / lb : f.acrossDir;
    float reach = -f.outerDist + mat_thickness;
    vec2 tangent = vec2(-dir.y, dir.x);
    vec3 scene = vec3(0.0);
    for (int i = -2; i <= 2; ++i) {
        vec2 offset = dir * reach + tangent * (float(i) * 0.5 * mat_thickness);
#ifdef MATERIAL_VIEW
        vec2 q = f.v + offset / mat_area_size;
        if (f.viewOn)
            q += viewScreenShift(vec3(f.p + offset, -mat_thickness), f.center) / mat_area_size;
#else
        vec2 q = f.v + offset / mat_area_size;
#endif
        scene += srgbToLinear(sampleBackground(q));
    }
    scene /= 5.0;
    float rim = f.across * f.across;
    vec3 tint = pow(clamp(mat_attenuation_color.rgb, vec3(0.001), vec3(1.0)),
                    vec3((1.0 - f.across) * mat_chamfer / mat_attenuation_distance));
    return specular + wr * (f.fresnel + rim * tint) * scene;
}
