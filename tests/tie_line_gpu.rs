//! Pixel-level checks on the lines drawn for ties between windows.
//!
//! The line is a shader element covering the segment's bounding box, so a mistake in the shader or
//! in how the end points are handed to it draws nothing, or a line somewhere else, without any
//! error. These render one and look at the pixels.
//!
//! Requires a GL context; skips when one cannot be created.

use europa::render_helpers::line::{Line, LineCache};
use europa::render_helpers::shaders::Shaders;
use europa::render_helpers::{render_and_download, resources, shaders};
use smithay::backend::allocator::Fourcc;
use smithay::backend::egl::native::EGLSurfacelessDisplay;
use smithay::backend::egl::{EGLContext, EGLDisplay};
use smithay::backend::renderer::element::Element;
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::backend::renderer::ExportMem as _;
use smithay::utils::{Logical, Physical, Point, Rectangle, Scale, Size, Transform};

const WIDTH: i32 = 300;
const HEIGHT: i32 = 200;

fn headless_renderer() -> Option<GlesRenderer> {
    // Without a subscriber smithay's `[GL]` shader compile log is dropped, and a program that failed
    // to compile just draws nothing.
    let _ = tracing_subscriber::fmt().with_max_level(tracing::Level::ERROR).try_init();

    unsafe {
        let display = EGLDisplay::new(EGLSurfacelessDisplay).ok()?;
        let context = EGLContext::new(&display).ok()?;
        let mut renderer = GlesRenderer::new(context).ok()?;
        resources::init(&mut renderer);
        shaders::init(&mut renderer);
        Some(renderer)
    }
}

fn bounds() -> Rectangle<f64, Logical> {
    Rectangle::from_size(Size::from((f64::from(WIDTH), f64::from(HEIGHT))))
}

/// Renders one opaque white line on a transparent target and returns the alpha of every pixel.
fn render(renderer: &mut GlesRenderer, from: (f64, f64), to: (f64, f64), width: f64) -> Vec<u8> {
    let line = Line {
        from: Point::from(from),
        to: Point::from(to),
        width,
        color: [1., 1., 1., 1.],
    };
    let mut cache = LineCache::default();
    let element = cache.element((), line, bounds(), 1.).expect("the line is on the target");

    let size = Size::<i32, Physical>::from((WIDTH, HEIGHT));
    let mapping = render_and_download(
        renderer,
        size,
        Scale::from(1.),
        Transform::Normal,
        Fourcc::Abgr8888,
        std::iter::once(element),
    )
    .expect("error rendering to texture");

    let pixels = renderer.map_texture(&mapping).expect("error mapping texture");
    pixels.chunks_exact(4).map(|px| px[3]).collect()
}

fn alpha_at(alpha: &[u8], x: i32, y: i32) -> u8 {
    alpha[(y * WIDTH + x) as usize]
}

#[test]
fn a_diagonal_line_is_drawn_between_its_end_points() {
    let Some(mut renderer) = headless_renderer() else {
        eprintln!("skipping: no EGL device");
        return;
    };
    assert!(Shaders::get(&mut renderer).line.is_some(), "the line shader failed to compile");

    // From near the top-left to near the bottom-right, 4 px wide.
    let alpha = render(&mut renderer, (30., 20.), (270., 180.), 4.);

    // On the line: the middle, and both ends.
    assert_eq!(alpha_at(&alpha, 150, 100), 255);
    assert_eq!(alpha_at(&alpha, 31, 21), 255);
    assert_eq!(alpha_at(&alpha, 269, 179), 255);

    // Off the line: the other two corners of its bounding box, and well past either end.
    assert_eq!(alpha_at(&alpha, 265, 25), 0);
    assert_eq!(alpha_at(&alpha, 35, 175), 0);
    assert_eq!(alpha_at(&alpha, 5, 5), 0);
    assert_eq!(alpha_at(&alpha, 295, 195), 0);

    // It is about 4 px wide: across the middle of the line, some pixels are covered and no more
    // than a handful.
    let across: Vec<_> = (0..HEIGHT).map(|y| alpha_at(&alpha, 150, y)).collect();
    let covered = across.iter().filter(|a| **a > 127).count();
    assert!((3..=7).contains(&covered), "{covered} pixels covered down the middle column");
}

#[test]
fn a_line_running_off_the_output_is_clipped_not_dropped() {
    let Some(mut renderer) = headless_renderer() else {
        eprintln!("skipping: no EGL device");
        return;
    };

    // Horizontal, starting far off the left edge and ending far off the right one.
    let alpha = render(&mut renderer, (-5000., 100.), (5000., 100.), 4.);
    for x in [0, 1, 150, 298, 299] {
        assert_eq!(alpha_at(&alpha, x, 100), 255, "x = {x}");
        assert_eq!(alpha_at(&alpha, x, 90), 0, "x = {x}");
    }
}

#[test]
fn a_line_outside_the_output_has_no_element() {
    let line = Line {
        from: Point::from((-500., -40.)),
        to: Point::from((-20., -300.)),
        width: 4.,
        color: [1., 1., 1., 1.],
    };
    let mut cache = LineCache::default();
    assert!(cache.element((), line, bounds(), 1.).is_none());
}

#[test]
fn an_unchanged_line_is_the_same_element_and_causes_no_damage() {
    let line = |to: (f64, f64)| Line {
        from: Point::from((30., 20.)),
        to: Point::from(to),
        width: 4.,
        color: [1., 1., 1., 1.],
    };
    let mut cache = LineCache::default();

    cache.begin(|_| true);
    let first = cache.element("tie", line((270., 180.)), bounds(), 1.).unwrap();
    cache.finish();

    // Same line next frame: same element id, same commit.
    cache.begin(|_| true);
    let again = cache.element("tie", line((270., 180.)), bounds(), 1.).unwrap();
    cache.finish();
    assert_eq!(first.id(), again.id());
    assert_eq!(first.current_commit(), again.current_commit());

    // Moved: still the same element, with a new commit.
    cache.begin(|_| true);
    let moved = cache.element("tie", line((200., 150.)), bounds(), 1.).unwrap();
    cache.finish();
    assert_eq!(first.id(), moved.id());
    assert_ne!(first.current_commit(), moved.current_commit());

    // Not asked for in a frame: forgotten, and a new element after that.
    cache.begin(|_| true);
    cache.finish();
    cache.begin(|_| true);
    let fresh = cache.element("tie", line((200., 150.)), bounds(), 1.).unwrap();
    cache.finish();
    assert_ne!(first.id(), fresh.id());
}

#[test]
fn a_line_clipped_to_a_window_draws_only_inside_it() {
    let Some(mut renderer) = headless_renderer() else {
        eprintln!("skipping: no EGL device");
        return;
    };

    // The same diagonal, but only the part inside a "window" in the middle of the target.
    let line = Line {
        from: Point::from((30., 20.)),
        to: Point::from((270., 180.)),
        width: 4.,
        color: [1., 1., 1., 1.],
    };
    let window = Rectangle::new(Point::from((100., 60.)), Size::from((100., 80.)));
    let mut cache = LineCache::default();
    let element = cache.element((), line, window, 1.).expect("the line crosses the window");

    let size = Size::<i32, Physical>::from((WIDTH, HEIGHT));
    let mapping = render_and_download(
        &mut renderer,
        size,
        Scale::from(1.),
        Transform::Normal,
        Fourcc::Abgr8888,
        std::iter::once(element),
    )
    .expect("error rendering to texture");
    let pixels = renderer.map_texture(&mapping).expect("error mapping texture");
    let alpha: Vec<u8> = pixels.chunks_exact(4).map(|px| px[3]).collect();

    // Inside the window the line is where it would be unclipped: same line, not a new one drawn
    // between the window's corners.
    assert_eq!(alpha_at(&alpha, 150, 100), 255);
    assert_eq!(alpha_at(&alpha, 120, 80), 255);
    assert_eq!(alpha_at(&alpha, 180, 120), 255);
    // Outside it, nothing, though the line runs on.
    assert_eq!(alpha_at(&alpha, 60, 40), 0);
    assert_eq!(alpha_at(&alpha, 240, 160), 0);
}

#[test]
fn a_line_of_no_length_is_a_round_dot() {
    let Some(mut renderer) = headless_renderer() else {
        eprintln!("skipping: no EGL device");
        return;
    };

    // The dot in the middle of a tied window: both ends at one point, 12 px wide.
    let alpha = render(&mut renderer, (150., 100.), (150., 100.), 12.);

    // Solid in the middle and out to its radius, in every direction.
    for (dx, dy) in [(0, 0), (4, 0), (-4, 0), (0, 4), (0, -4), (3, 3), (-3, -3)] {
        assert_eq!(alpha_at(&alpha, 150 + dx, 100 + dy), 255, "({dx}, {dy})");
    }
    // Nothing past the radius: round, so the corners of its box are empty too.
    for (dx, dy) in [(9, 0), (-9, 0), (0, 9), (0, -9), (6, 6), (-6, 6)] {
        assert_eq!(alpha_at(&alpha, 150 + dx, 100 + dy), 0, "({dx}, {dy})");
    }
}
