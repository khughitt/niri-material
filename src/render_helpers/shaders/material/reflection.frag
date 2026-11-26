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
vec3 reflection_specular(vec3 specular, Surface s) {
    if (mat_reflection <= 0.0)
        return specular;
    float wr = mat_reflection * smoothstep(0.0, 0.1, s.across);
    if (wr <= 0.0)
        return specular;
    vec2 bent = s.acrossDir + s.perturbed.xy - s.structural.xy;
    float lb = length(bent);
    vec2 dir = lb > 0.0001 ? bent / lb : s.acrossDir;
    float reach = -s.outerDist + mat_thickness;
    vec2 tangent = vec2(-dir.y, dir.x);
    vec3 scene = vec3(0.0);
    for (int i = -2; i <= 2; ++i) {
        vec2 offset = dir * reach + tangent * (float(i) * 0.5 * mat_thickness);
#ifdef MATERIAL_VIEW
        vec2 q = s.v + offset / mat_area_size;
        if (g_view_on)
            q += viewScreenShift(vec3(s.p + offset, -mat_thickness)) / mat_area_size;
#else
        vec2 q = s.v + offset / mat_area_size;
#endif
        scene += srgbToLinear(sampleBackground(q));
    }
    scene /= 5.0;
    float rim = s.across * s.across;
    vec3 tint = pow(clamp(mat_attenuation_color.rgb, vec3(0.001), vec3(1.0)),
                    vec3((1.0 - s.across) * mat_chamfer / mat_attenuation_distance));
    return specular + wr * (s.fresnel + rim * tint) * scene;
}
