#version 100

//_DEFINES_
#extension GL_OES_standard_derivatives : enable

#if defined(EXTERNAL)
#extension GL_OES_EGL_image_external : require
#endif

precision highp float;
#if defined(EXTERNAL)
uniform samplerExternalOES tex;
#else
uniform sampler2D tex;
#endif

uniform float alpha;
varying vec2 v_coords;

#if defined(DEBUG_FLAGS)
uniform float tint;
#endif

uniform float tethum_scale;

uniform vec2 geo_size;
uniform vec4 corner_radius;
uniform mat3 input_to_geo;
uniform float clip_bleed;

// Magnified window content samples through the sharp bilinear path. At scale 1 this is the
// identity, so unzoomed content is untouched.
uniform vec2 sharp_tex_size;
uniform vec2 sharp_scale;

float tethum_one_pixel(vec2 coords);
float tethum_rounding_alpha(vec2 coords, vec2 size, vec4 corner_radius, float one_pixel);
vec2 tethum_sharp_coords(vec2 coords);
vec4 postprocess(vec4 color);

void main() {
    vec3 coords_geo = input_to_geo * vec3(v_coords, 1.0);
    vec2 rounding_coords = coords_geo.xy * geo_size;
    float rounding_px = tethum_one_pixel(rounding_coords);

    // Sample the texture.
    vec4 color = texture2D(tex, tethum_sharp_coords(v_coords));
#if defined(NO_ALPHA)
    color = vec4(color.rgb, 1.0);
#endif

    color = postprocess(color);

    // The border ring is a different element, drawn at its own rect rounded to physical pixels, so
    // a mask that stops exactly on this geometry can end up a fraction of a pixel short of the ring
    // and let the backdrop show as a one-pixel seam. `clip_bleed` lets the content run that far
    // past its geometry and under the ring, which is drawn on top of it.
    float bleed = max(clip_bleed, 0.0);
    if (coords_geo.x < -bleed / geo_size.x || 1.0 + bleed / geo_size.x < coords_geo.x
            || coords_geo.y < -bleed / geo_size.y || 1.0 + bleed / geo_size.y < coords_geo.y) {
        // Clip outside geometry.
        color = vec4(0.0);
    } else {
        // Round inside geometry. Shifting the coordinates, growing the size and growing the radius
        // by the same amount inflates the rounded rectangle outward while its corner centers stay
        // exactly where the un-inflated rectangle had them.
        color = color * tethum_rounding_alpha(
            rounding_coords + vec2(bleed),
            geo_size + vec2(bleed * 2.0),
            corner_radius + vec4(bleed),
            rounding_px);
    }

    // Apply final alpha and tint.
    color = color * alpha;

#if defined(DEBUG_FLAGS)
    if (tint == 1.0)
        color = vec4(0.0, 0.2, 0.0, 0.2) + color * 0.8;
#endif

    gl_FragColor = color;
}
