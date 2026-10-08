precision highp float;

#if defined(DEBUG_FLAGS)
uniform float europa_tint;
#endif

varying vec2 europa_v_coords;
uniform vec2 europa_size;

uniform mat3 europa_input_to_geo;
uniform vec2 europa_geo_size;

uniform sampler2D europa_tex;
uniform mat3 europa_geo_to_tex;

uniform float europa_progress;
uniform float europa_clamped_progress;
uniform float europa_random_seed;

uniform float europa_alpha;
uniform float europa_scale;

