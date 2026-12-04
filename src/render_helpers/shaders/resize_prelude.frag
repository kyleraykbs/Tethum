#extension GL_OES_standard_derivatives : enable

precision highp float;

#if defined(DEBUG_FLAGS)
uniform float tethum_tint;
#endif

varying vec2 tethum_v_coords;
uniform vec2 tethum_size;

uniform mat3 tethum_input_to_curr_geo;
uniform mat3 tethum_curr_geo_to_prev_geo;
uniform mat3 tethum_curr_geo_to_next_geo;
uniform vec2 tethum_curr_geo_size;

uniform sampler2D tethum_tex_prev;
uniform mat3 tethum_geo_to_tex_prev;

uniform sampler2D tethum_tex_next;
uniform mat3 tethum_geo_to_tex_next;

uniform float tethum_progress;
uniform float tethum_clamped_progress;

uniform vec4 tethum_corner_radius;
uniform float tethum_clip_to_geometry;

uniform float tethum_alpha;
uniform float tethum_scale;

float tethum_one_pixel(vec2 coords);
float tethum_rounding_alpha(vec2 coords, vec2 size, vec4 corner_radius, float one_pixel);
