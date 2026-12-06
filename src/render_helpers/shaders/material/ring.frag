// Light guided through the slab by the focus beam and the signal accent.
uniform float mat_scatter;

const float HALF_PI = 1.57079632679490;

// The band at a landing point `q`: a Gaussian of its distance inward from
// the face edge around `gap`, plus a soft halo bleeding into the glass. The
// caller caps the shared part of the light shift at half the gap before
// landing here, so dense glass cannot carry the core out past the face.
// The per-channel aberration offsets ride on top of the capped shift, so
// the chromatic split survives the cap.
float filamentBand(Frag f, vec2 q, float gap, float width, float scatter) {
    float d = -sdRoundedBox(q - f.faceCenter, f.faceHalf, f.faceRadii);
    float coreWidth = width + 6.0 * scatter;
    float haloWidth = 9.0 + 18.0 * scatter;
    float core = (d - gap) / coreWidth;
    float halo = (d - gap - 2.0) / haloWidth;
    return (width / coreWidth) * exp(-2.0 * core * core)
         + 0.3 * (9.0 / haloWidth) * exp(-2.0 * halo * halo);
}

// Arc position along the beam line (the face box shrunk by `gap`), clockwise
// from the end of the top-left arc, and the line's perimeter. A projection:
// valid for any q, chamfer points included. Mirrors ring.rs `arc_position`.
float arcPosition(Frag f, vec2 q, float gap, out float perimeter) {
    vec2 h = f.faceHalf - vec2(gap);
    vec4 r = max(f.faceRadii - vec4(gap), vec4(0.0));     // TL, TR, BR, BL
    perimeter = 4.0 * (h.x + h.y) - (2.0 - HALF_PI) * (r.x + r.y + r.z + r.w);
    vec2 d = q - f.faceCenter;
    float top = 2.0 * h.x - r.x - r.y;
    float right = 2.0 * h.y - r.y - r.z;
    float bottom = 2.0 * h.x - r.z - r.w;
    float left = 2.0 * h.y - r.w - r.x;
    float afterTop = top + r.y * HALF_PI;
    float afterRight = afterTop + right + r.z * HALF_PI;
    float afterBottom = afterRight + bottom + r.w * HALF_PI;
    if (d.x > h.x - r.y && d.y < -h.y + r.y) {
        float a = clamp(atan(d.y + h.y - r.y, d.x - h.x + r.y), -HALF_PI, 0.0);
        return top + r.y * (a + HALF_PI);
    }
    if (d.x > h.x - r.z && d.y > h.y - r.z) {
        float a = clamp(atan(d.y - h.y + r.z, d.x - h.x + r.z), 0.0, HALF_PI);
        return afterTop + right + r.z * a;
    }
    if (d.x < -h.x + r.w && d.y > h.y - r.w) {
        float a = clamp(atan(d.y - h.y + r.w, d.x + h.x - r.w), HALF_PI, PI);
        return afterRight + bottom + r.w * (a - HALF_PI);
    }
    if (d.x < -h.x + r.x && d.y < -h.y + r.x) {
        float a = atan(d.y + h.y - r.x, d.x + h.x - r.x);
        if (a > 0.0) a -= 2.0 * PI;
        a = clamp(a, -PI, -HALF_PI);
        return afterBottom + left + r.x * (a + PI);
    }
    vec2 toEdge = h - abs(d);
    if (toEdge.y <= toEdge.x) {
        if (d.y < 0.0) return clamp(d.x + h.x - r.x, 0.0, top);
        return afterRight + clamp(h.x - r.z - d.x, 0.0, bottom);
    }
    if (d.x > 0.0) return afterTop + clamp(d.y + h.y - r.y, 0.0, right);
    // the left edge starts where the bottom-left arc ends, at y = h − r.w
    return afterBottom + clamp(h.y - r.w - d.y, 0.0, left);
}

vec3 ring_light(Frag f) {
    // Ring beam constants: ring.rs holds the same values under the same
    // names, and a test there checks these lines.
    const float BEAM_HEAD_SIGMA = 20.0;
    const float BEAM_TAIL_START = 0.6;
    const float BEAM_TAIL_FRACTION = 0.25;
    const float BEAM_TAIL_MAX = 1200.0;
    const float BEAM_REST = 0.2;
    const float BEAM_SPILL = 0.25;
    const float BEAM_BASE = 0.7;

    vec3 within = vec3(0.0);
    bool showAccent = mat_sig_response.x == 1 && mat_sig_accent.w > 0.0;
    bool showFocus = mat_sig_response.z == 1 && mat_sig_focus.x > 0.0;
    float gap = mat_sig_ring.x;
    float width = mat_sig_ring.y;
    float ringGlow = mat_sig_ring.z;
    float ringRest = mat_sig_ring.w;
    // The ring needs a face to run under, not a chamfer: a flat slab
    // with bevel 0 carries the beam. Only the spill needs the chamfer.
    bool hasLine = f.faceHalf.x > gap && f.faceHalf.y > gap;
    if ((showAccent || showFocus) && hasLine) {
        float depth = mat_thickness * 0.2;
        float ior = 1.0 + (mat_ior - 1.0) * mat_light_ior;
        float ca = mat_chromatic_aberration * 0.1;
        vec2 shift0 = lightShift(f, ior, depth);
        float len0 = length(shift0);
        float cap = 0.5 * gap;
        vec2 base = len0 > cap ? shift0 * (cap / len0) : shift0;
        vec2 q0 = f.p + base;
        vec3 band = vec3(
            filamentBand(f, q0, gap, width, mat_scatter),
            filamentBand(f, q0 + lightShift(f, ior * (1.0 + ca), depth) - shift0,
                         gap, width, mat_scatter),
            filamentBand(f, q0 + lightShift(f, ior * (1.0 + 2.0 * ca), depth) - shift0,
                         gap, width, mat_scatter));
        float presence = mat_sig_accent.w;
        float pulse = mat_sig_response.y == 2 ? mat_sig_breath : 0.0;
        // The accent's own light on the band; at ring-accent 0 the accent
        // only tints the focus light through `color` below.
        float accentGlow = showAccent
            ? (0.15 + 0.35 * mat_sig_level) * (1.0 + pulse * mat_sig_level) * mat_sig_ring_accent
            : 0.0;
        float focusGlow = 0.0;
        float spill = 0.0;
        if (showFocus) {
            float P;
            float s = arcPosition(f, q0, gap, P);
            float head = mat_sig_focus.y;
            // Head amplitude: the fade envelope times the brightness
            // wander ring.rs folded into it. Exactly 0 once the head
            // has finished its lap, so the drain is tail-only.
            float env = mat_sig_focus.z;
            float decay = mat_sig_focus.w;
            float L = min(P * BEAM_TAIL_FRACTION, BEAM_TAIL_MAX);
            // Mirrors ring.rs `comet`. The tail lives wholly inside its
            // branch: outside it exp(-behind / sigma) overflows at rest.
            float dHead = abs(mod(head - s + 0.5 * P, P) - 0.5 * P);
            float headTerm = env * exp(-dHead * dHead / (2.0 * BEAM_HEAD_SIGMA * BEAM_HEAD_SIGMA));
            float behind = head - s;
            float tailTerm = 0.0;
            if (behind > 0.0 && behind < L) {
                float taper = 1.0 - behind / L;
                tailTerm = BEAM_TAIL_START * exp(-behind / L)
                         * (1.0 - exp(-behind / BEAM_HEAD_SIGMA)) * taper * taper;
            }
            float moving = decay * (headTerm + tailTerm);
            focusGlow = mat_sig_focus.x * BEAM_BASE * ringGlow * (moving + BEAM_REST * ringRest);
            // Light inside the glass leaks at its edge: on the chamfer,
            // the beam's brightness at the nearest point of the line,
            // falling off toward the silhouette along u.
            if (f.chamfer > 0.0 && f.innerDist > 0.0) {
                spill = mat_sig_focus.x * BEAM_BASE * ringGlow * BEAM_SPILL * moving * (1.0 - f.across);
            }
#ifdef MATERIAL_VIEW
            // Guided light leaves the slab at the wall at the face-edge strength.
            if (f.wall)
                spill = mat_sig_focus.x * BEAM_BASE * ringGlow * BEAM_SPILL * moving * mat_view.w;
#endif
        }
        float glow = (accentGlow * presence + focusGlow) * (1.0 + 2.0 * mat_jelly_activity);
        vec3 color = showAccent
            ? mix(mat_sig_ring_color, mat_sig_accent.rgb, presence)
            : mat_sig_ring_color;
        within += color * glow * band * pow(f.att, vec3(0.2));
        within += color * spill * pow(f.att, vec3(0.2));
    }
    return within;
}
