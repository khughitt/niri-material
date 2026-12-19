// Per-slot seed offsets; slot 0 is the single-node original. A layer seeds
// with its slot in its namespace: the transmit and film layers of a material
// share one, the source layers of an output's grain pass have the other.
const vec2 NOISE_SEED_0 = vec2(47.0, 113.0);
const vec2 NOISE_SEED_1 = vec2(1301.0, 2659.0);
const vec2 NOISE_SEED_2 = vec2(3709.0, 977.0);
const vec2 NOISE_SEED_3 = vec2(2381.0, 3917.0);

// Uniform cubic B-spline weights of the lattice points i - 1 to i + 2 at
// position t in the cell.
vec4 noiseBspline(float t) {
    float t2 = t * t;
    float t3 = t2 * t;
    float s = 1.0 - t;
    return vec4(s * s * s, 3.0 * t3 - 6.0 * t2 + 4.0, -3.0 * t3 + 3.0 * t2 + 3.0 * t + 1.0, t3) / 6.0;
}

// One block row of six hashes at lattice row py, columns base.x - 2 to
// base.x + 3, folded into the running sum: wm weighs its middle four hashes
// and ws its four sums of three, and c is added to every column.
vec4 noiseRow(vec4 acc, vec2 base, float py, float wm, float ws, float c) {
    float h0 = hash12(vec2(base.x - 2.0, py));
    float h1 = hash12(vec2(base.x - 1.0, py));
    float h2 = hash12(vec2(base.x, py));
    float h3 = hash12(vec2(base.x + 1.0, py));
    float h4 = hash12(vec2(base.x + 2.0, py));
    float h5 = hash12(vec2(base.x + 3.0, py));
    vec4 sums = vec4(h0 + h1 + h2, h1 + h2 + h3, h2 + h3 + h4, h3 + h4 + h5);
    return acc + wm * vec4(h1, h2, h3, h4) - ws * sums + c;
}

// One layer's signed grain before its amount. White is hash12 - 0.5; fine
// and lightness use fineGrain's high-pass. At scale 1 and below, the
// original per-pixel hash. Above it, lattice values reconstructed with the
// cubic B-spline over the 4x4 points around the pixel, divided by the
// reconstruction's own deviation sqrt(w^T C w), so the grain's deviation is
// the same at every scale and every position in a cell. The weights are
// separable, so w^T C w = sum over offsets d of C(d) x(|dx|) y(|dy|), where
// x(k) sums bx_j bx_(j+k). White values are independent: x0 y0. Fine values
// share hashes and correlate up to two points apart (-1/6, -7/36, 1/24,
// 1/36, 1/72 at (1,0), (1,1), (2,0), (2,1), (2,2)); each norm coefficient is
// that correlation times the number of offsets sharing it. Hermite corners
// went flat at the lattice points and read as a grid of squares at scale 8
// (owner's look, 2026-10-07).
//
// Both types read the 6x6 block of hashes around the cell, block row j at
// lattice row base.y + j - 2, so value (x, y) is block (x + 1, y + 1). A
// fine value row v is (9 m - the s of block rows v to v + 2) k, with m the
// middle four hashes of block row v + 1 and s its sums of three; a white
// value row is m - 0.5 (white leaves the outer ring unused). Weighting value
// row v by by[v] gives each block row the weights passed to noiseRow, so
// every row folds into one vec4 as it is hashed. The material program
// inlines this path at eight call sites, and lattice values held as arrays
// set its register count for every draw, noise or not: 128 registers
// against 96 before the B-spline, +0.034 ms per material draw.
float noiseValue(vec2 fragCoord, vec2 latticeCoord, float type, float scale, vec2 offset) {
    if (scale <= 1.0)
        return type < 0.5 ? hash12(fragCoord + offset) - 0.5 : fineGrain(fragCoord + offset);
    vec2 p = latticeCoord / scale;
    vec2 base = floor(p) + offset;
    vec2 t = fract(p);
    vec4 bx = noiseBspline(t.x);
    vec4 by = noiseBspline(t.y);
    float x0 = dot(bx, bx);
    float y0 = dot(by, by);
    bool white = type < 0.5;
    float k = white ? 0.0 : 0.94280904 / 8.0;
    float wm = white ? 1.0 : 9.0 * k;
    float c = white ? -0.5 : 0.0;
    vec4 acc = vec4(0.0);
    acc = noiseRow(acc, base, base.y - 2.0, 0.0, k * by.x, 0.0);
    acc = noiseRow(acc, base, base.y - 1.0, wm * by.x, k * (by.x + by.y), c * by.x);
    acc = noiseRow(acc, base, base.y, wm * by.y, k * (by.x + by.y + by.z), c * by.y);
    acc = noiseRow(acc, base, base.y + 1.0, wm * by.z, k * (by.y + by.z + by.w), c * by.z);
    acc = noiseRow(acc, base, base.y + 2.0, wm * by.w, k * (by.z + by.w), c * by.w);
    acc = noiseRow(acc, base, base.y + 3.0, 0.0, k * by.w, 0.0);
    float norm = x0 * y0;
    if (!white) {
        float x1 = bx.x * bx.y + bx.y * bx.z + bx.z * bx.w;
        float y1 = by.x * by.y + by.y * by.z + by.z * by.w;
        float x2 = bx.x * bx.z + bx.y * bx.w;
        float y2 = by.x * by.z + by.y * by.w;
        norm = x0 * y0 - 0.33333333 * (x1 * y0 + x0 * y1) - 0.77777778 * x1 * y1
             + 0.08333333 * (x2 * y0 + x0 * y2) + 0.11111111 * (x2 * y1 + x1 * y2)
             + 0.05555556 * x2 * y2;
    }
    return dot(bx, acc) / sqrt(norm);
}

// Lightness grain on an encoded colour: Oklab L of the clamped colour moves
// by `grain`; the result is clamped and re-encoded.
vec3 noiseLightness(vec3 encoded, float grain) {
    vec3 lab = linearToOklab(srgbToLinear(clamp(encoded, 0.0, 1.0)));
    lab.x += grain;
    return linearToSrgb(clamp(oklabToLinear(lab), 0.0, 1.0));
}

// A layer's grain on an encoded colour: white and fine add in encoding
// (signed, unclamped); lightness goes through noiseLightness.
vec3 noiseApply(vec3 encoded, float grain, float type) {
    if (type < 1.5)
        return encoded + vec3(grain);
    return noiseLightness(encoded, grain);
}
