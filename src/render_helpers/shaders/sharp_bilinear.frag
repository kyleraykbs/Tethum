// Sharp bilinear sampling for magnified content.
//
// Magnifying with nearest-neighbour makes some source pixels wider than others, and plain
// bilinear blurs the whole image. This keeps each source pixel solid and confines the
// filtering to a seam about one screen pixel wide at every pixel edge, so the pixel grid
// stays visible while the edges stop being hard steps.
//
// europa_px_per_texel is how many screen pixels one source texel covers. At 1 or below (1:1 or
// minified content) the coordinates are left alone, which lets the hardware's linear filter
// supersample minification.
uniform vec2 europa_px_per_texel;

vec2 europa_sharp_bilinear(vec2 coords) {
    // `coords * texture_size` places texel centers at half-integers. Keep each texel at its
    // center except for a one-screen-pixel transition around the edge. `uv_per_texel` is
    // recovered from the screen-space derivative and the actual pixels-per-texel draw scale.
    vec2 uv_per_texel = max(fwidth(coords) * europa_px_per_texel, vec2(1e-7));
    vec2 texel = coords / uv_per_texel;
    vec2 base = floor(texel);
    vec2 fraction = fract(texel);

    // At fractional zooms, clamp the solid interior to leave a one-pixel blend zone at each
    // edge. Below 1:1, preserve ordinary linear minification instead of sharpening it.
    vec2 zoom = europa_px_per_texel;
    vec2 region = max(vec2(0.0), vec2(0.5) - 0.5 / max(zoom, vec2(1e-4)));
    vec2 distance_from_center = fraction - 0.5;
    vec2 blend = (distance_from_center
        - clamp(distance_from_center, -region, region)) * zoom + 0.5;
    vec2 sharp = step(vec2(1.0), zoom);

    vec2 sample_texel = mix(texel, base + blend, sharp);
    return sample_texel * uv_per_texel;
}