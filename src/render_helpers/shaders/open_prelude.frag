precision highp float;

#if defined(DEBUG_FLAGS)
uniform float tethum_tint;
#endif

varying vec2 tethum_v_coords;
uniform vec2 tethum_size;

uniform mat3 tethum_input_to_geo;
uniform vec2 tethum_geo_size;

uniform sampler2D tethum_tex;
uniform mat3 tethum_geo_to_tex;

uniform float tethum_progress;
uniform float tethum_clamped_progress;
uniform float tethum_random_seed;

uniform float tethum_alpha;
uniform float tethum_scale;

