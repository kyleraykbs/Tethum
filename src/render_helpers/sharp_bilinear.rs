use smithay::backend::renderer::element::surface::{
    WaylandSurfaceRenderElement, WaylandSurfaceTexture,
};
use smithay::backend::renderer::element::{Element, Id, Kind, RenderElement, UnderlyingStorage};
use smithay::backend::renderer::gles::{GlesError, GlesFrame, GlesRenderer, GlesTexProgram, Uniform};
use smithay::backend::renderer::utils::{CommitCounter, DamageSet, OpaqueRegions};
use smithay::backend::renderer::Texture as _;
use smithay::utils::user_data::UserDataMap;
use smithay::utils::{Buffer, Physical, Rectangle, Scale, Size, Transform};

use super::renderer::{AsGlesFrame as _, TethumRenderer};
use super::shaders::Shaders;
use crate::backend::tty::{TtyFrame, TtyRenderer, TtyRendererError};

/// Renders a Wayland surface with sharp bilinear sampling.
///
/// Used for window content while a camera is magnified. At scale 1 the shader is the identity, so
/// the element behaves exactly like the surface it wraps; it is only constructed when the camera is
/// zoomed in, which keeps direct scanout of client buffers untouched at zoom 1.
#[derive(Debug)]
pub struct SharpBilinearRenderElement<R: TethumRenderer> {
    inner: WaylandSurfaceRenderElement<R>,
    tex_size: Option<Size<i32, Buffer>>,
}

impl<R: TethumRenderer> SharpBilinearRenderElement<R> {
    pub fn new(inner: WaylandSurfaceRenderElement<R>) -> Self {
        let tex_size = texture_size(&inner);
        Self { inner, tex_size }
    }

    fn uniforms(&self, src: Rectangle<f64, Buffer>, dst: Rectangle<i32, Physical>) -> Option<Vec<Uniform<'static>>> {
        let tex_size = self.tex_size?;
        let scale = prescale(src.size, dst.size, self.inner.transform());
        if scale[0] <= 1. && scale[1] <= 1. {
            return None;
        }

        Some(vec![
            Uniform::new("sharp_tex_size", (tex_size.w as f32, tex_size.h as f32)),
            Uniform::new("sharp_scale", (scale[0], scale[1])),
        ])
    }
}

/// Texture size of a surface element, in texels. `None` for single-pixel buffers, which are drawn
/// as a solid color and have no texel grid to snap to.
pub fn texture_size<R: TethumRenderer>(
    elem: &WaylandSurfaceRenderElement<R>,
) -> Option<Size<i32, Buffer>> {
    match elem.texture() {
        WaylandSurfaceTexture::Texture(texture) => Some(texture.size()),
        WaylandSurfaceTexture::SolidColor(_) => None,
    }
}

/// Integer prescale per texture axis for drawing a `src`-texel rect into `dst` physical pixels.
///
/// This is the "2-3x supersample": the destination magnification selects the prescale, so a source
/// texel is reproduced with a flat middle and an edge band of about one destination pixel, at any
/// zoom. For magnification between 1 and 2 the prescale stays at 2 rather than dropping to plain
/// bilinear, which is what removes nearest sampling's uneven texel sizes.
pub fn prescale(src: Size<f64, Buffer>, dst: Size<i32, Physical>, transform: Transform) -> [f32; 2] {
    // `v_coords` is in texture space, so the magnification of a texture axis is the destination
    // extent along whichever screen axis the transform maps it to.
    let swap = matches!(
        transform,
        Transform::_90 | Transform::_270 | Transform::Flipped90 | Transform::Flipped270
    );
    let (dst_w, dst_h) = if swap {
        (dst.h as f64, dst.w as f64)
    } else {
        (dst.w as f64, dst.h as f64)
    };

    [dst_w / src.w, dst_h / src.h].map(|mag| {
        if mag > 1. {
            (mag.floor() as f32).max(2.)
        } else {
            1.
        }
    })
}

impl<R: TethumRenderer> Element for SharpBilinearRenderElement<R> {
    fn id(&self) -> &Id {
        self.inner.id()
    }

    fn current_commit(&self) -> CommitCounter {
        self.inner.current_commit()
    }

    fn geometry(&self, scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.inner.geometry(scale)
    }

    fn transform(&self) -> Transform {
        self.inner.transform()
    }

    fn src(&self) -> Rectangle<f64, Buffer> {
        self.inner.src()
    }

    fn damage_since(
        &self,
        scale: Scale<f64>,
        commit: Option<CommitCounter>,
    ) -> DamageSet<i32, Physical> {
        self.inner.damage_since(scale, commit)
    }

    fn opaque_regions(&self, scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        self.inner.opaque_regions(scale)
    }

    fn alpha(&self) -> f32 {
        self.inner.alpha()
    }

    fn kind(&self) -> Kind {
        self.inner.kind()
    }
}

fn draw_with_program<F>(
    program: Option<GlesTexProgram>,
    uniforms: Option<Vec<Uniform<'static>>>,
    frame: &mut GlesFrame<'_, '_>,
    draw: F,
) -> Result<(), GlesError>
where
    F: FnOnce(&mut GlesFrame<'_, '_>) -> Result<(), GlesError>,
{
    let (Some(program), Some(uniforms)) = (program, uniforms) else {
        return draw(frame);
    };

    frame.override_default_tex_program(program, uniforms);
    let res = draw(frame);
    frame.clear_tex_program_override();
    res
}

impl RenderElement<GlesRenderer> for SharpBilinearRenderElement<GlesRenderer> {
    fn draw(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
        cache: Option<&UserDataMap>,
    ) -> Result<(), GlesError> {
        let program = Shaders::get_from_frame(frame).sharp_bilinear.clone();
        let uniforms = self.uniforms(src, dst);

        draw_with_program(program, uniforms, frame, |frame| {
            RenderElement::<GlesRenderer>::draw(
                &self.inner,
                frame,
                src,
                dst,
                damage,
                opaque_regions,
                cache,
            )
        })
    }

    fn underlying_storage(&self, _renderer: &mut GlesRenderer) -> Option<UnderlyingStorage<'_>> {
        // The shader resamples the texture; scanning the client buffer out directly would show it
        // unzoomed. Only reachable while a camera is magnified.
        None
    }
}

impl<'render> RenderElement<TtyRenderer<'render>> for SharpBilinearRenderElement<TtyRenderer<'render>> {
    fn draw(
        &self,
        frame: &mut TtyFrame<'render, '_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
        cache: Option<&UserDataMap>,
    ) -> Result<(), TtyRendererError<'render>> {
        let program = Shaders::get_from_frame(frame.as_gles_frame()).sharp_bilinear.clone();
        let uniforms = self.uniforms(src, dst);

        if let (Some(program), Some(uniforms)) = (program, uniforms) {
            frame
                .as_gles_frame()
                .override_default_tex_program(program, uniforms);
        }

        let res = RenderElement::draw(&self.inner, frame, src, dst, damage, opaque_regions, cache);
        frame.as_gles_frame().clear_tex_program_override();
        res
    }

    fn underlying_storage(
        &self,
        _renderer: &mut TtyRenderer<'render>,
    ) -> Option<UnderlyingStorage<'_>> {
        None
    }
}
#[cfg(test)]
mod tests {
    use super::prescale;
    use smithay::utils::{Buffer, Physical, Size, Transform};

    fn mag(src: (f64, f64), dst: (i32, i32), transform: Transform) -> [f32; 2] {
        prescale(
            Size::<f64, Buffer>::from(src),
            Size::<i32, Physical>::from(dst),
            transform,
        )
    }

    #[test]
    fn prescale_follows_the_integer_magnification() {
        // 4 texels drawn 26 pixels wide: 6.5x, floored to 6.
        assert_eq!(mag((4., 1.), (26, 1), Transform::Normal), [6., 1.]);
        assert_eq!(mag((1., 1.), (4, 4), Transform::Normal), [4., 4.]);
    }

    #[test]
    fn prescale_never_drops_below_two_while_magnifying() {
        // Between 1x and 2x nearest sampling still looks wrong; 2 is the smallest useful prescale.
        assert_eq!(mag((10., 10.), (15, 15), Transform::Normal), [2., 2.]);
    }

    #[test]
    fn minified_and_unscaled_content_is_untouched() {
        assert_eq!(mag((10., 10.), (10, 10), Transform::Normal), [1., 1.]);
        assert_eq!(mag((10., 10.), (5, 5), Transform::Normal), [1., 1.]);
    }

    #[test]
    fn prescale_is_per_axis_for_anisotropic_scales() {
        // Only the magnified axis snaps; the minified one stays a plain linear sample.
        assert_eq!(mag((10., 10.), (5, 20), Transform::Normal), [1., 2.]);
    }

    #[test]
    fn rotated_textures_use_the_matching_screen_axis() {
        // Rotated output: texture x is magnified along the destination's y axis.
        assert_eq!(mag((10., 10.), (20, 40), Transform::_90), [4., 2.]);
        assert_eq!(mag((10., 10.), (20, 40), Transform::Normal), [2., 4.]);
    }
}
