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
    // Screen pixels per texel is not enough on its own: snapping needs the texel grid, and the
    // coordinates are scaled by the texture size, which the shader does not know. The
    // screen-space derivative of the coordinates is UV per screen pixel, so multiplying it by
    // the pixels per texel gives UV per texel. Scaling the coordinates by its inverse lands on
    // the texture's own texel grid, where texel centers sit at half-integers.
    vec2 uv_per_texel = max(fwidth(coords) * europa_px_per_texel, vec2(1e-7));
    vec2 uv = coords / uv_per_texel;

    // Snap towards the nearest texel edge and keep the offset from it scaled by the
    // magnification: the coordinate only moves within half a screen pixel of the edge, so the
    // hardware's linear filter blends across exactly that seam and texel interiors come out
    // solid. Multiply by the texel size to get back to texture coordinates.
    vec2 edge = floor(uv + 0.5);
    vec2 blend = clamp((uv - edge) * europa_px_per_texel + 0.5, 0.0, 1.0);
    vec2 snapped = edge + blend - 0.5;

    vec2 sharp = step(vec2(1.0), europa_px_per_texel);
    return mix(uv, snapped, sharp) * uv_per_texel;
}