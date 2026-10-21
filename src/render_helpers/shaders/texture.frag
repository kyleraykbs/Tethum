// Replacement for the default texture program: the same shader, but sampling through
// `europa_sharp_bilinear` so magnified content is filtered sharply instead of with
// nearest-neighbour or a plain bilinear blur.
#version 100

//_DEFINES_

#if defined(EXTERNAL)
#extension GL_OES_EGL_image_external : require
#endif
// `europa_sharp_bilinear` reads the screen-space derivative of the coordinates.
#extension GL_OES_standard_derivatives : enable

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

vec2 europa_sharp_bilinear(vec2 coords);

void main() {
    vec4 color = texture2D(tex, europa_sharp_bilinear(v_coords));

#if defined(NO_ALPHA)
    color = vec4(color.rgb, 1.0) * alpha;
#else
    color = color * alpha;
#endif

#if defined(DEBUG_FLAGS)
    if (tint == 1.0)
        color = vec4(0.0, 0.2, 0.0, 0.2) + color * 0.8;
#endif

    gl_FragColor = color;
}