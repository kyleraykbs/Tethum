uniform float noise;
uniform float saturation;
uniform vec4 bg_color;
uniform sampler2D grain_tex;
uniform vec2 effect_tex_size;
uniform float effect_opacity;

vec3 saturate(vec3 color, float sat) {
    const vec3 w = vec3(0.2126, 0.7152, 0.0722);
    return mix(vec3(dot(color, w)), color, sat);
}

vec4 postprocess(vec4 color) {
    if (saturation != 1.0) {
        color.rgb = saturate(color.rgb, saturation);
    }

    if (noise > 0.0) {
        // The grain is attached to the effect texture, not the screen: it scales with the window
        // and camera zoom, like the frosted surface it represents. The source is re-sampled with
        // a sub-pixel refraction offset from the grain's normal channels.
        vec3 grain = texture2D(grain_tex, v_coords * effect_tex_size * (1.0 / 512.0)).rgb - 0.5;
        vec2 texel = 1.0 / effect_tex_size;
        vec2 warped = clamp(v_coords + grain.xy * texel * (noise * 24.0), vec2(0.0), vec2(1.0));
        color = texture2D(tex, warped);
        color.rgb += grain.b * noise;
    }

    color *= clamp(effect_opacity, 0.0, 1.0);

    // Mix bg_color behind the texture (both premultiplied alpha).
    color = color + bg_color * (1.0 - color.a);

    return color;
}
