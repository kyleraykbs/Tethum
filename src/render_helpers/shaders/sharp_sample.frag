// Integer-prescale ("sharp bilinear") texture coordinates, based on TheMaister's / rsn8887's
// sharp-bilinear shaders.
//
// The source is treated as if it had been nearest-upscaled by `sharp_scale` and then re-sampled
// with the hardware bilinear filter: the middle of every texel is reproduced flat and only its
// outer band is interpolated. That keeps pixel edges hard — a magnified camera still shows the
// window's pixels — while removing the uneven texel sizes plain nearest sampling produces at
// fractional zoom.
//
// Requires the fragment shader to declare:
//   uniform vec2 sharp_tex_size;  // source texture size, in texels
//   uniform vec2 sharp_scale;     // integer prescale per texture axis, 1 disables it
vec2 tethum_sharp_coords(vec2 coords) {
    vec2 scale = max(sharp_scale, vec2(1.0));

    if (scale.x <= 1.0 && scale.y <= 1.0) {
        return coords;
    }

    vec2 texel = coords * sharp_tex_size;
    vec2 floored = floor(texel);
    vec2 fract_part = texel - floored;

    // Half-width of the interpolated band around every texel edge, in texels: 0.5 - 0.5 / scale.
    vec2 region_range = 0.5 - 0.5 / scale;
    vec2 center_dist = fract_part - vec2(0.5);
    vec2 f = (center_dist - clamp(center_dist, -region_range, region_range)) * scale + vec2(0.5);

    return (floored + f) / sharp_tex_size;
}