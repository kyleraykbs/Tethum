//! Pixel-level verification of the sharp bilinear texture program.
//!
//! The test renders a two-texel source magnified through `SharpBilinearRenderElement` and reads
//! the pixels back, so it proves what the shader does to actual pixels: solid texel interiors
//! with a single screen pixel of blending at each texel edge, versus the wide blur the plain
//! linear filter produces.

use europa::render_helpers::sharp_bilinear::SharpBilinearRenderElement;
use europa::render_helpers::{render_to_texture, shaders};
use smithay::backend::allocator::Fourcc;
use smithay::backend::egl::native::EGLSurfacelessDisplay;
use smithay::backend::egl::{EGLContext, EGLDisplay};
use smithay::backend::renderer::element::{Element, Id, Kind, RenderElement, UnderlyingStorage};
use smithay::backend::renderer::gles::{GlesError, GlesFrame, GlesRenderer, GlesTexture};
use smithay::backend::renderer::utils::{CommitCounter, DamageSet, OpaqueRegions};
use smithay::backend::renderer::{
    Bind, Color32F, ExportMem, Frame, Offscreen, Renderer as _, Texture,
};
use smithay::utils::user_data::UserDataMap;
use smithay::utils::{Buffer, Physical, Point, Rectangle, Scale, Size, Transform};

const RED: [u8; 3] = [255, 0, 0];
const BLUE: [u8; 3] = [0, 0, 255];

/// Draws a source texture into the given destination rect, like a Wayland surface element does.
#[derive(Debug)]
struct TextureElement {
    id: Id,
    texture: GlesTexture,
    src: Rectangle<f64, Buffer>,
    dst: Rectangle<i32, Physical>,
}

impl Element for TextureElement {
    fn id(&self) -> &Id {
        &self.id
    }

    fn current_commit(&self) -> CommitCounter {
        CommitCounter::default()
    }

    fn src(&self) -> Rectangle<f64, Buffer> {
        self.src
    }

    fn geometry(&self, _scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.dst
    }

    fn damage_since(
        &self,
        _scale: Scale<f64>,
        _commit: Option<CommitCounter>,
    ) -> DamageSet<i32, Physical> {
        DamageSet::from_slice(&[Rectangle::from_size(self.dst.size)])
    }

    fn opaque_regions(&self, _scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        OpaqueRegions::default()
    }

    fn kind(&self) -> Kind {
        Kind::Unspecified
    }
}

impl RenderElement<GlesRenderer> for TextureElement {
    fn draw(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
        _cache: Option<&UserDataMap>,
    ) -> Result<(), GlesError> {
        frame.render_texture_from_to(
            &self.texture,
            src,
            dst,
            damage,
            opaque_regions,
            Transform::Normal,
            1.,
            None,
            &[],
        )
    }

    fn underlying_storage(&self, _renderer: &mut GlesRenderer) -> Option<UnderlyingStorage<'_>> {
        None
    }
}

fn headless_renderer() -> Option<GlesRenderer> {
    unsafe {
        let display = EGLDisplay::new(EGLSurfacelessDisplay).ok()?;
        let context = EGLContext::new(&display).ok()?;
        let mut renderer = GlesRenderer::new(context).ok()?;
        shaders::init(&mut renderer);
        Some(renderer)
    }
}

/// A two-texel-wide source: red then blue, one pixel tall.
fn source_texture(renderer: &mut GlesRenderer) -> GlesTexture {
    let size = Size::<i32, Buffer>::from((2, 1));
    let mut texture = renderer
        .create_buffer(Fourcc::Abgr8888, size)
        .expect("error creating texture");

    let mut target = renderer.bind(&mut texture).expect("error binding texture");
    let rect = Rectangle::from_size(Size::<i32, Physical>::from((2, 1)));
    let mut frame = renderer
        .render(&mut target, rect.size, Transform::Normal)
        .expect("error starting frame");
    frame
        .clear(Color32F::TRANSPARENT, &[rect])
        .expect("error clearing");
    for (x, color) in [
        (0, Color32F::new(1., 0., 0., 1.)),
        (1, Color32F::new(0., 0., 1., 1.)),
    ] {
        let dest = Rectangle::new(Point::from((x, 0)), Size::from((1, 1)));
        let damage = [Rectangle::from_size(Size::from((1, 1)))];
        frame
            .draw_solid(dest, &damage, color)
            .expect("error drawing");
    }
    let _ = frame.finish().expect("error finishing frame");

    drop(target);
    texture
}

/// Renders `element` and returns the middle row of pixels as RGB triples.
fn render_row(
    renderer: &mut GlesRenderer,
    element: impl RenderElement<GlesRenderer>,
    size: Size<i32, Physical>,
) -> Vec<[u8; 3]> {
    let (texture, _sync) = render_to_texture(
        renderer,
        size,
        Scale::from(1.),
        Transform::Normal,
        Fourcc::Abgr8888,
        std::iter::once(element),
    )
    .expect("error rendering to texture");

    let rect = Rectangle::from_size(texture.size());
    let mapping = renderer
        .copy_texture(&texture, rect, Fourcc::Abgr8888)
        .expect("error copying texture");
    let pixels = renderer
        .map_texture(&mapping)
        .expect("error mapping texture")
        .to_vec();

    let y = size.h / 2;
    (0..size.w)
        .map(|x| {
            let i = ((y * size.w + x) * 4) as usize;
            [pixels[i], pixels[i + 1], pixels[i + 2]]
        })
        .collect()
}

fn classify(pixel: [u8; 3]) -> char {
    let pure = |want: [u8; 3]| pixel.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 2);
    if pure(RED) {
        'R'
    } else if pure(BLUE) {
        'B'
    } else {
        '.'
    }
}

fn pattern(pixels: &[[u8; 3]]) -> String {
    pixels.iter().map(|p| classify(*p)).collect()
}

fn dst() -> Size<i32, Physical> {
    Size::from((7, 3))
}

fn element(
    renderer: &mut GlesRenderer,
    texture: &GlesTexture,
    dst: Size<i32, Physical>,
) -> TextureElement {
    let _ = renderer;
    TextureElement {
        id: Id::new(),
        texture: texture.clone(),
        src: Rectangle::from_size(Size::from((2., 1.))),
        dst: Rectangle::from_size(dst),
    }
}

#[test]
fn sharp_bilinear_keeps_texels_solid_with_a_one_pixel_seam() {
    let Some(mut renderer) = headless_renderer() else {
        // No EGL device in this environment; the shader is still covered by the live runs.
        return;
    };

    let texture = source_texture(&mut renderer);
    // Two texels over seven pixels: 3.5 pixels per texel, so the texel edge falls inside a pixel
    // and the seam must show up as exactly that one pixel.
    let destination = dst();
    let elem = element(&mut renderer, &texture, destination);

    let sharp = shaders::Shaders::get(&mut renderer)
        .sharp_texture
        .clone()
        .expect("sharp bilinear program must compile");
    let wrapped = SharpBilinearRenderElement::new(elem, sharp);
    let sharp_row = render_row(&mut renderer, wrapped, destination);

    let elem = element(&mut renderer, &texture, destination);
    let linear_row = render_row(&mut renderer, elem, destination);

    // Sharp: three solid red pixels, one blended pixel at the texel edge, three solid blue.
    assert_eq!(
        pattern(&sharp_row),
        "RRR.BBB",
        "sharp bilinear pattern: {sharp_row:?}"
    );

    // Plain linear filtering blends the whole magnified two-texel texture, including the
    // one-pixel source edges, rather than preserving solid texel interiors.
    assert_eq!(
        pattern(&linear_row),
        ".......",
        "plain linear pattern: {linear_row:?}"
    );
}

#[test]
fn sharp_bilinear_leaves_unmagnified_content_alone() {
    let Some(mut renderer) = headless_renderer() else {
        return;
    };

    let texture = source_texture(&mut renderer);
    let dst = Size::<i32, Physical>::from((2, 1));
    let sharp = shaders::Shaders::get(&mut renderer)
        .sharp_texture
        .clone()
        .expect("sharp bilinear program must compile");

    let wrapped =
        SharpBilinearRenderElement::new(element(&mut renderer, &texture, dst), sharp.clone());
    let sharp_row = render_row(&mut renderer, wrapped, dst);

    let plain_element = element(&mut renderer, &texture, dst);
    let plain = render_row(&mut renderer, plain_element, dst);

    assert_eq!(pattern(&sharp_row), "RB", "1:1 pattern: {sharp_row:?}");
    assert_eq!(sharp_row, plain, "1:1 sampling must match plain linear");
}
