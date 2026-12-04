
void main() {
    vec3 coords_curr_geo = tethum_input_to_curr_geo * vec3(tethum_v_coords, 1.0);
    vec3 size_curr_geo = vec3(tethum_curr_geo_size, 1.0);
    vec2 rounding_coords = coords_curr_geo.xy * size_curr_geo.xy;
    float rounding_px = tethum_one_pixel(rounding_coords);

    vec4 color = resize_color(coords_curr_geo, size_curr_geo);

    if (tethum_clip_to_geometry == 1.0) {
        if (coords_curr_geo.x < 0.0 || 1.0 < coords_curr_geo.x
                || coords_curr_geo.y < 0.0 || 1.0 < coords_curr_geo.y) {
            // Clip outside geometry.
            color = vec4(0.0);
        } else {
            // Apply corner rounding inside geometry.
            color = color * tethum_rounding_alpha(rounding_coords, size_curr_geo.xy, tethum_corner_radius, rounding_px);
        }
    }

    color = color * tethum_alpha;

#if defined(DEBUG_FLAGS)
    if (tethum_tint == 1.0)
        color = vec4(0.0, 0.2, 0.0, 0.2) + color * 0.8;
#endif

    gl_FragColor = color;
}
