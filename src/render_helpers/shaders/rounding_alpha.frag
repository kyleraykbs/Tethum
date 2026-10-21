// One screen pixel measured in the units of `coords`.
//
// The camera zoom is applied *after* these programs run: the monitor wraps render elements in a
// rescale, so nothing here can be told how many screen pixels a logical unit is worth. A scale
// uniform would carry the layout scale only and be off by the zoom factor, which widened the
// anti-aliasing band by exactly that factor and is what made corners and borders go soft when
// zoomed in. The screen-space derivatives of the interpolated coordinates know the real density.
//
// Must be called from uniform control flow: derivatives inside a divergent branch are undefined.
float europa_one_pixel(vec2 coords) {
    return max(length(vec2(dFdx(coords.x), dFdy(coords.y))), 1e-6);
}

float europa_rounding_alpha(vec2 coords, vec2 size, vec4 corner_radius, float one_pixel) {
    vec2 center;
    float radius;

    if (coords.x < corner_radius.x && coords.y < corner_radius.x) {
        radius = corner_radius.x;
        center = vec2(radius, radius);
    } else if (size.x - corner_radius.y < coords.x && coords.y < corner_radius.y) {
        radius = corner_radius.y;
        center = vec2(size.x - radius, radius);
    } else if (size.x - corner_radius.z < coords.x && size.y - corner_radius.z < coords.y) {
        radius = corner_radius.z;
        center = vec2(size.x - radius, size.y - radius);
    } else if (coords.x < corner_radius.w && size.y - corner_radius.w < coords.y) {
        radius = corner_radius.w;
        center = vec2(radius, size.y - radius);
    } else {
        return 1.0;
    }

    float dist = distance(coords, center);

    // Manual smoothstep() over one pixel, between radius - one_pixel / 2 and radius + one_pixel / 2.
    float t = clamp((dist - radius) / one_pixel + 0.5, 0.0, 1.0);
    return 1.0 - t * t * (3.0 - 2.0 * t);
}
