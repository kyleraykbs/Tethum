//! Pixel-level checks on the rounded corners of window borders.
//!
//! Two properties are easy to break and hard to see in a screenshot, so they are measured here:
//!
//! * Anti-aliasing is one *screen* pixel wide no matter the camera zoom. The monitor applies the
//!   zoom by wrapping render elements in a rescale, so an element is drawn magnified while the
//!   scale it was built with stays the layout scale. Anti-aliasing that reads such a scale uniform
//!   spreads its band by the zoom factor.
//! * The border ring covers at least a pixel of the window content, so the two elements disagreeing
//!   by a fraction of a pixel (each is rounded to physical pixels at draw time, independently) does
//!   not open a seam that shows the backdrop through.
//!
//! Requires a GL context; skips when one cannot be created.

use europa::render_helpers::border::BorderRenderElement;
use europa::render_helpers::shaders::Shaders;
use europa::render_helpers::{render_and_download, resources, shaders};
use europa_config::{Color, CornerRadius, GradientInterpolation};
use smithay::backend::allocator::Fourcc;
use smithay::backend::egl::native::EGLSurfacelessDisplay;
use smithay::backend::egl::{EGLContext, EGLDisplay};
use smithay::backend::renderer::element::utils::RescaleRenderElement;
use smithay::backend::renderer::element::RenderElement;
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::backend::renderer::{Color32F, ExportMem as _};
use smithay::utils::{Logical, Physical, Point, Rectangle, Scale, Size, Transform};

const SIDE: f64 = 100.;
const RADIUS: f32 = 16.;
const BORDER: f32 = 4.;

fn headless_renderer() -> Option<GlesRenderer> {
    // Without a subscriber the GL shader logs (which explain a compile failure) are dropped, and a
    // failed program just draws nothing.
    let _ = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::ERROR)
        .try_init();

    unsafe {
        let display = EGLDisplay::new(EGLSurfacelessDisplay).ok()?;
        let context = EGLContext::new(&display).ok()?;
        let mut renderer = GlesRenderer::new(context).ok()?;
        // Same order the backends use: shader elements need Resources, the programs need Shaders.
        resources::init(&mut renderer);
        shaders::init(&mut renderer);
        Some(renderer)
    }
}

fn element(size: Size<f64, Logical>, radius: f32, border_width: f32) -> BorderRenderElement {
    let color = Color::from_color32f(Color32F::new(1., 1., 1., 1.));
    BorderRenderElement::new(
        size,
        Rectangle::from_size(size),
        GradientInterpolation::default(),
        color,
        color,
        0.,
        Rectangle::from_size(size),
        border_width,
        CornerRadius::from(radius),
        1.,
        1.,
    )
}

/// Renders `elements` into a transparent texture and returns the alpha channel.
fn render_alpha(
    renderer: &mut GlesRenderer,
    size: Size<i32, Physical>,
    elements: impl Iterator<Item = impl RenderElement<GlesRenderer>>,
) -> Vec<u8> {
    let mapping = render_and_download(
        renderer,
        size,
        Scale::from(1.),
        Transform::Normal,
        Fourcc::Abgr8888,
        elements,
    )
    .expect("error rendering to texture");

    renderer
        .map_texture(&mapping)
        .expect("error mapping texture")
        .to_vec()
}

fn alpha_at(pixels: &[u8], size: Size<i32, Physical>, x: i32, y: i32) -> u8 {
    pixels[((y * size.w + x) * 4 + 3) as usize]
}

fn programs_compiled(renderer: &mut GlesRenderer) -> bool {
    let shaders = Shaders::get(renderer);
    shaders.border.is_some() && shaders.clipped_surface.is_some() && shaders.shadow.is_some()
}

/// The width of the partial-alpha band of the corner arcs, in screen pixels.
fn corner_band(renderer: &mut GlesRenderer, zoom: f64) -> f64 {
    let size =
        Size::<i32, Physical>::from(((SIDE * zoom).round() as i32, (SIDE * zoom).round() as i32));
    // The zoom stands in for the camera zoom; see `Monitor::render_free_windows`.
    let pixels = if zoom == 1. {
        render_alpha(
            renderer,
            size,
            std::iter::once(element(Size::from((SIDE, SIDE)), RADIUS, 0.)),
        )
    } else {
        render_alpha(
            renderer,
            size,
            std::iter::once(RescaleRenderElement::from_element(
                element(Size::from((SIDE, SIDE)), RADIUS, 0.),
                Point::from((0, 0)),
                zoom,
            )),
        )
    };

    let partial = pixels
        .chunks_exact(4)
        .filter(|p| p[3] > 0 && p[3] < 255)
        .count();
    let arc_len = 4. * std::f64::consts::FRAC_PI_2 * f64::from(RADIUS) * zoom;
    partial as f64 / arc_len
}

#[test]
fn corner_anti_aliasing_stays_one_pixel_wide_at_any_zoom() {
    let Some(mut renderer) = headless_renderer() else {
        eprintln!("skipping: no EGL device");
        return;
    };
    assert!(
        programs_compiled(&mut renderer),
        "a shader program failed to compile"
    );

    let band_1x = corner_band(&mut renderer, 1.);
    let band_4x = corner_band(&mut renderer, 4.);
    eprintln!("corner band: {band_1x} px at 1x, {band_4x} px at 4x");

    // Smoothstep over one pixel leaves roughly one partial pixel per row of the arc.
    assert!(
        (0.5..2.0).contains(&band_1x),
        "1x band should be about one pixel wide, got {band_1x}"
    );
    assert!(
        (band_4x - band_1x).abs() < 0.5,
        "4x band {band_4x} should match the 1x band {band_1x}: the anti-aliasing band must not \
         scale with the camera zoom"
    );
}

/// The ring's inner cut-out must start a little *inside* the window geometry, so a sub-pixel
/// disagreement with the content element cannot leave a gap where the backdrop shows through.
#[test]
fn border_ring_covers_the_content_edge() {
    let Some(mut renderer) = headless_renderer() else {
        eprintln!("skipping: no EGL device");
        return;
    };
    assert!(
        programs_compiled(&mut renderer),
        "a shader program failed to compile"
    );

    // The ring as `FocusRing` builds it: `width + thicken_corners` worth of cut-out, and the radius
    // grown by the border width.
    let thicken = 1.5;
    let size = Size::<i32, Physical>::from((SIDE as i32, SIDE as i32));
    let pixels = render_alpha(
        &mut renderer,
        size,
        std::iter::once(element(
            Size::from((SIDE, SIDE)),
            RADIUS + BORDER,
            BORDER + thicken,
        )),
    );

    // Straight down the middle of the top edge: opaque through the border, then through the
    // thicken margin that covers the content edge, then the cut-out.
    let cover = |y: i32| alpha_at(&pixels, size, size.w / 2, y);
    eprintln!(
        "ring alpha down the top edge: {:?}",
        (0..8).map(cover).collect::<Vec<_>>()
    );

    let content_edge = BORDER as i32;
    assert_eq!(
        cover(content_edge),
        255,
        "border is not opaque at the window edge"
    );
    assert_eq!(
        cover(content_edge + 1),
        255,
        "the ring must cover at least a pixel past the window edge: the content element is rounded \
         to physical pixels independently and can sit a pixel short"
    );
    assert_eq!(
        cover(content_edge + 3),
        0,
        "the ring's cut-out did not start"
    );
}
