precision highp float;

#if defined(DEBUG_FLAGS)
uniform float tethum_tint;
#endif

uniform float tethum_alpha;
uniform float tethum_scale;

uniform vec2 tethum_size;
varying vec2 tethum_v_coords;

// End points of the segment, as fractions of the element's size.
uniform vec2 line_from;
uniform vec2 line_to;
// Width of the line in logical pixels.
uniform float line_width;
// Premultiplied.
uniform vec4 line_color;

void main() {
    // Everything in physical pixels of the element, so the edge is one screen pixel wide.
    vec2 pos = tethum_v_coords * tethum_size;
    vec2 from = line_from * tethum_size;
    vec2 along = line_to * tethum_size - from;

    // Distance to the segment: the closest point on it, clamped to its ends, which rounds them.
    float t = clamp(dot(pos - from, along) / max(dot(along, along), 0.0001), 0.0, 1.0);
    float dist = length(pos - (from + along * t));

    float half_width = line_width * tethum_scale * 0.5;
    float coverage = clamp(half_width + 0.5 - dist, 0.0, 1.0);

    vec4 color = line_color * coverage * tethum_alpha;

#if defined(DEBUG_FLAGS)
    if (tethum_tint == 1.0)
        color = vec4(0.0, 0.2, 0.0, 0.2) + color * 0.8;
#endif

    gl_FragColor = color;
}
