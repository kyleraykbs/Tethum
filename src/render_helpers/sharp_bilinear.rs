//! Sharp bilinear filtering for magnified surface content.
//!
//! Zooming the camera magnifies window surfaces. Sampling those with nearest-neighbour makes
//! source pixels come out unevenly sized, and the linear filter blurs them; the
//! `europa_sharp_bilinear` shader instead keeps texel interiors solid and confines the
//! filtering to a one-screen-pixel seam at each texel edge.
//!
//! The shader needs to know how many screen pixels one texel covers, which only the draw call
//! knows (it depends on the camera zoom, the buffer scale and the element's own transform), so
//! this wrapper sets the texture program override with that uniform for its inner element.

use smithay::backend::renderer::element::{Element, Id, Kind, RenderElement, UnderlyingStorage};
use smithay::backend::renderer::gles::{
    GlesError, GlesFrame, GlesRenderer, GlesTexProgram, Uniform,
};
use smithay::backend::renderer::utils::{CommitCounter, DamageSet, OpaqueRegions};
use smithay::utils::user_data::UserDataMap;
use smithay::utils::{Buffer, Physical, Rectangle, Scale, Transform};

use crate::backend::tty::{TtyFrame, TtyRenderer, TtyRendererError};
use crate::render_helpers::renderer::AsGlesFrame as _;

/// The uniform the sharp bilinear shaders read.
const PX_PER_TEXEL: &str = "europa_px_per_texel";

/// Screen pixels one source texel covers, in the texture's own axis order.
///
/// `src` is in buffer texels and `dst` in physical pixels. A quarter-turn buffer transform
/// swaps the on-screen axes relative to the texture's, so the destination size is put through
/// the transform to pair each texture axis with the screen axis it lands on.
pub fn px_per_texel(
    src: Rectangle<f64, Buffer>,
    dst: Rectangle<i32, Physical>,
    transform: Transform,
) -> (f32, f32) {
    if src.size.w <= 0. || src.size.h <= 0. || dst.size.w <= 0 || dst.size.h <= 0 {
        return (0., 0.);
    }

    let dst = transform.transform_size(dst.size).to_f64();
    let px = (dst.w / src.size.w, dst.h / src.size.h);

    (px.0 as f32, px.1 as f32)
}

/// Draws its inner element with the sharp bilinear texture program.
#[derive(Debug)]
pub struct SharpBilinearRenderElement<E> {
    inner: E,
    program: GlesTexProgram,
}

impl<E: Element> SharpBilinearRenderElement<E> {
    pub fn new(inner: E, program: GlesTexProgram) -> Self {
        Self { inner, program }
    }

    fn uniforms(
        &self,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
    ) -> Vec<Uniform<'static>> {
        vec![Uniform::new(
            PX_PER_TEXEL,
            px_per_texel(src, dst, self.inner.transform()),
        )]
    }
}

impl<E: Element> Element for SharpBilinearRenderElement<E> {
    fn id(&self) -> &Id {
        self.inner.id()
    }

    fn current_commit(&self) -> CommitCounter {
        self.inner.current_commit()
    }

    fn src(&self) -> Rectangle<f64, Buffer> {
        self.inner.src()
    }

    fn transform(&self) -> Transform {
        self.inner.transform()
    }

    fn geometry(&self, scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.inner.geometry(scale)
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

    fn is_framebuffer_effect(&self) -> bool {
        self.inner.is_framebuffer_effect()
    }
}

impl<E: RenderElement<GlesRenderer>> RenderElement<GlesRenderer> for SharpBilinearRenderElement<E> {
    fn draw(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
        cache: Option<&UserDataMap>,
    ) -> Result<(), GlesError> {
        frame.override_default_tex_program(self.program.clone(), self.uniforms(src, dst));
        let res = self
            .inner
            .draw(frame, src, dst, damage, opaque_regions, cache);
        frame.clear_tex_program_override();

        res
    }

    fn underlying_storage(&self, renderer: &mut GlesRenderer) -> Option<UnderlyingStorage<'_>> {
        self.inner.underlying_storage(renderer)
    }
}

impl<'render, E: RenderElement<TtyRenderer<'render>>> RenderElement<TtyRenderer<'render>>
    for SharpBilinearRenderElement<E>
{
    fn draw(
        &self,
        frame: &mut TtyFrame<'render, '_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
        cache: Option<&UserDataMap>,
    ) -> Result<(), TtyRendererError<'render>> {
        frame
            .as_gles_frame()
            .override_default_tex_program(self.program.clone(), self.uniforms(src, dst));
        let res = self
            .inner
            .draw(frame, src, dst, damage, opaque_regions, cache);
        frame.as_gles_frame().clear_tex_program_override();

        res
    }

    fn underlying_storage(
        &self,
        renderer: &mut TtyRenderer<'render>,
    ) -> Option<UnderlyingStorage<'_>> {
        self.inner.underlying_storage(renderer)
    }
}

#[cfg(test)]
mod tests {
    use smithay::utils::Size;

    use super::*;

    fn src(w: f64, h: f64) -> Rectangle<f64, Buffer> {
        Rectangle::from_size(Size::from((w, h)))
    }

    fn dst(w: i32, h: i32) -> Rectangle<i32, Physical> {
        Rectangle::from_size(Size::from((w, h)))
    }

    #[test]
    fn texels_pair_with_the_screen_axis_they_land_on() {
        // Zoomed 2x: each texel covers two screen pixels in both axes.
        assert_eq!(
            px_per_texel(src(100., 50.), dst(200, 100), Transform::Normal),
            (2., 2.)
        );

        // A quarter turn puts the texture's x axis on the screen's y axis.
        assert_eq!(
            px_per_texel(src(100., 50.), dst(100, 200), Transform::_90),
            (2., 2.)
        );

        // A flip does not swap the axes.
        assert_eq!(
            px_per_texel(src(100., 50.), dst(200, 100), Transform::Flipped),
            (2., 2.)
        );
    }

    #[test]
    fn minification_and_empty_rects_report_no_magnification() {
        assert_eq!(
            px_per_texel(src(100., 50.), dst(50, 25), Transform::Normal),
            (0.5, 0.5)
        );
        assert_eq!(
            px_per_texel(src(0., 50.), dst(50, 25), Transform::Normal),
            (0., 0.),
            "an empty source must not divide by zero"
        );
    }
}
