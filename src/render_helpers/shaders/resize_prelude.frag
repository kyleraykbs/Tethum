#extension GL_OES_standard_derivatives : enable

precision highp float;

#if defined(DEBUG_FLAGS)
uniform float europa_tint;
#endif

varying vec2 europa_v_coords;
uniform vec2 europa_size;

uniform mat3 europa_input_to_curr_geo;
uniform mat3 europa_curr_geo_to_prev_geo;
uniform mat3 europa_curr_geo_to_next_geo;
uniform vec2 europa_curr_geo_size;

uniform sampler2D europa_tex_prev;
uniform mat3 europa_geo_to_tex_prev;

uniform sampler2D europa_tex_next;
uniform mat3 europa_geo_to_tex_next;

uniform float europa_progress;
uniform float europa_clamped_progress;

uniform vec4 europa_corner_radius;
uniform float europa_clip_to_geometry;

uniform float europa_alpha;
uniform float europa_scale;

float europa_one_pixel(vec2 coords);
float europa_rounding_alpha(vec2 coords, vec2 size, vec4 corner_radius, float one_pixel);
