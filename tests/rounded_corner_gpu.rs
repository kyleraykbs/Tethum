//! Pixel-level checks on the rounded corners of window borders.
//!
//! Three properties are easy to break and hard to see in a screenshot, so they are measured here:
//!
//! * Anti-aliasing is one *screen* pixel wide no matter the camera zoom. The monitor applies the
//!   zoom by wrapping render elements in a rescale, so an element is drawn magnified while the
//!   scale it was built with stays the layout scale. Anti-aliasing that reads such a scale uniform
//!   spreads its band by the zoom factor.
//! * The border ring reaches past the window edge, so it overlaps the content instead of meeting it
//!   edge to edge.
//! * No pixel between the ring and the content shows the backdrop, at any zoom, for any window
//!   position. Each element's rect is rounded to physical pixels independently at draw time, so the
//!   two can disagree by a fraction of a pixel; that disagreement must land under the ring.
//!
//! Requires a GL context; skips when one cannot be created.

use europa::europa_render_elements;
use europa::layout::focus_ring::{FocusRing, FocusRingRenderElement};
use europa::layout::shadow::Shadow;
use europa::render_helpers::shadow::ShadowRenderElement;
use europa::render_helpers::border::BorderRenderElement;
use europa::render_helpers::shaders::Shaders;
use europa::render_helpers::solid_color::{SolidColorBuffer, SolidColorRenderElement};
use europa::render_helpers::{render_and_download, resources, shaders};
use europa_config::utils::FloatOrInt;
use europa_config::{
    Color, CornerRadius, FocusRing as FocusRingConfig, GradientInterpolation, ShadowOffset,
};
use smithay::backend::allocator::Fourcc;
use smithay::backend::egl::native::EGLSurfacelessDisplay;
use smithay::backend::egl::{EGLContext, EGLDisplay};
use smithay::backend::renderer::element::utils::{
    Relocate, RelocateRenderElement, RescaleRenderElement,
};
use smithay::backend::renderer::element::{Element, Kind, RenderElement};
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::backend::renderer::{Color32F, ExportMem as _};
use smithay::utils::{Buffer, Logical, Physical, Point, Rectangle, Scale, Size, Transform};

const TILE: f64 = 120.;
const BORDER: f64 = 4.;
const RADIUS: f32 = 16.;
/// `FocusRing::thicken_corners`: how far the ring's cut-out reaches past the window geometry.
const THICKEN: f64 = 0.5;
/// `ClippedSurfaceRenderElement`'s overscan.
const OVERSCAN: f64 = 1.;

/// The backdrop is a color no part of the window uses, so a pixel that has it means nothing
/// covered that pixel.
const BACKDROP: [u8; 3] = [0, 0, 255];

europa_render_elements! {
    TestElement => {
        Backdrop = SolidColorRenderElement,
        Content = BorderRenderElement,
        Ring = FocusRingRenderElement,
        Shadow = ShadowRenderElement,
    }
}

fn headless_renderer() -> Option<GlesRenderer> {
    // Without a subscriber smithay's `[GL]` shader compile log is dropped, and a program that failed
    // to compile just draws nothing.
    let _ = tracing_subscriber::fmt().with_max_level(tracing::Level::ERROR).try_init();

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

fn programs_compiled(renderer: &mut GlesRenderer) -> bool {
    let shaders = Shaders::get(renderer);
    shaders.border.is_some() && shaders.clipped_surface.is_some() && shaders.shadow.is_some()
}

/// An opaque rounded rectangle, drawn with the border program. `border_width = 0` makes it a plain
/// rounded rect; a positive width makes it a ring.
fn rounded_rect(size: Size<f64, Logical>, radius: f32, border_width: f32) -> BorderRenderElement {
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

    renderer.map_texture(&mapping).expect("error mapping texture").to_vec()
}

fn alpha_at(pixels: &[u8], size: Size<i32, Physical>, x: i32, y: i32) -> u8 {
    pixels[((y * size.w + x) * 4 + 3) as usize]
}

/// The width of the partial-alpha band of the corner arcs, in screen pixels.
fn corner_band(renderer: &mut GlesRenderer, zoom: f64) -> f64 {
    let size = Size::<i32, Physical>::from((
        (TILE * zoom).round() as i32,
        (TILE * zoom).round() as i32,
    ));
    // The zoom stands in for the camera zoom; see `Monitor::render_free_windows`.
    let pixels = if zoom == 1. {
        render_alpha(
            renderer,
            size,
            std::iter::once(rounded_rect(Size::from((TILE, TILE)), RADIUS, 0.)),
        )
    } else {
        render_alpha(
            renderer,
            size,
            std::iter::once(RescaleRenderElement::from_element(
                rounded_rect(Size::from((TILE, TILE)), RADIUS, 0.),
                Point::from((0, 0)),
                zoom,
            )),
        )
    };

    // Only the corner regions: the straight edges are anti-aliased too (the mask decides them, see
    // `europa_rounding_alpha`), and counting them would swamp the arcs this measures.
    let radius_px = f64::from(RADIUS) * zoom + 2.;
    let mut partial = 0;
    for y in 0..size.h {
        for x in 0..size.w {
            let near_x = f64::from(x) < radius_px || f64::from(size.w - x) <= radius_px;
            let near_y = f64::from(y) < radius_px || f64::from(size.h - y) <= radius_px;
            if !(near_x && near_y) {
                continue;
            }
            let a = pixels[((y * size.w + x) * 4 + 3) as usize];
            if a > 0 && a < 255 {
                partial += 1;
            }
        }
    }
    let arc_len = 4. * std::f64::consts::FRAC_PI_2 * f64::from(RADIUS) * zoom;
    partial as f64 / arc_len
}

#[test]
fn corner_anti_aliasing_stays_one_pixel_wide_at_any_zoom() {
    let Some(mut renderer) = headless_renderer() else {
        eprintln!("skipping: no EGL device");
        return;
    };
    assert!(programs_compiled(&mut renderer), "a shader program failed to compile");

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

/// The ring's inner cut-out must start past the window geometry, so a sub-pixel disagreement with
/// the content element cannot leave a gap where the backdrop shows through.
#[test]
fn border_ring_covers_the_content_edge() {
    let Some(mut renderer) = headless_renderer() else {
        eprintln!("skipping: no EGL device");
        return;
    };
    assert!(programs_compiled(&mut renderer), "a shader program failed to compile");

    // The ring as `FocusRing` builds it: the cut-out is `width + thicken_corners` wide, and the
    // radius is grown by the border width.
    let size = Size::<i32, Physical>::from((TILE as i32, TILE as i32));
    let pixels = render_alpha(
        &mut renderer,
        size,
        std::iter::once(rounded_rect(
            Size::from((TILE, TILE)),
            RADIUS + BORDER as f32,
            (BORDER + THICKEN) as f32,
        )),
    );

    // Straight down the middle of the top edge: opaque across the window edge, then the cut-out.
    let cover = |y: i32| alpha_at(&pixels, size, size.w / 2, y);
    eprintln!(
        "ring alpha down the top edge: {:?}",
        (0..10).map(cover).collect::<Vec<_>>()
    );

    let content_edge = BORDER as i32;
    assert_eq!(
        cover(content_edge),
        255,
        "the ring stops short of the window edge: the content under it would show a seam"
    );
    assert_eq!(
        cover(content_edge + 2),
        0,
        "the ring's cut-out did not start past the window edge"
    );
}

/// Builds the whole window composite at `tile_loc` (logical, unzoomed) and counts the pixels inside
/// the tile that still show the backdrop.
fn seam_pixels(renderer: &mut GlesRenderer, tile_loc: Point<f64, Logical>, zoom: f64) -> usize {
    let win = TILE - 2. * BORDER;
    let win_size = Size::<f64, Logical>::from((win, win));
    let tile_size = Size::<f64, Logical>::from((TILE, TILE));
    let win_loc = tile_loc + Point::from((BORDER, BORDER));

    let mut elements: Vec<TestElement> = Vec::new();

    // The blurred backdrop, drawn behind the window: it covers the tile, so any pixel of the window
    // it still shows through is uncovered.
    let backdrop_buf = SolidColorBuffer::new(tile_size, Color32F::new(0., 0., 1., 1.));
    elements.push(
        SolidColorRenderElement::from_buffer(&backdrop_buf, tile_loc, 1., Kind::Unspecified).into(),
    );

    // The content, as `ClippedSurfaceRenderElement` draws it for a window whose surface is exactly
    // its geometry (server-side decorations): the quad runs `OVERSCAN` past the window rect,
    // reaching under the ring. Its mask (`clip_bleed`) does the same in the shader, so between them
    // the visible boundary is unchanged.
    elements.push(
        rounded_rect(
            Size::from((win_size.w + OVERSCAN * 2., win_size.h + OVERSCAN * 2.)),
            RADIUS,
            0.,
        )
        .with_location(win_loc - Point::from((OVERSCAN, OVERSCAN)))
        .into(),
    );

    let mut ring = FocusRing::new(FocusRingConfig::default());
    ring.update_render_elements(
        win_size,
        true,
        true,
        false,
        Rectangle::new(tile_loc, tile_size),
        CornerRadius::from(RADIUS + BORDER as f32),
        1.,
        1.,
    );
    ring.render(renderer, win_loc, &mut |elem| elements.push(elem.into()));
    if std::env::var("DUMP").is_ok() {
        for e in &elements {
            eprintln!("  part {:?}", Element::geometry(e, Scale::from(1.)));
        }
    }

    // Apply the camera zoom exactly like `Monitor::render_free_windows`: rescale each element about
    // the origin and relocate it by the rounded difference.
    let scale = Scale::from(1.);
    let naive = tile_loc.upscale(zoom);
    let delta = (tile_loc - naive).to_physical_precise_round(scale);
    let scaled: Vec<_> = elements
        .into_iter()
        .map(|elem| {
            let elem = RescaleRenderElement::from_element(elem, Point::from((0, 0)), zoom);
            RelocateRenderElement::from_element(elem, delta, Relocate::Relative)
        })
        .collect();

    let size = Size::<i32, Physical>::from((
        (TILE * zoom).round() as i32 + 2,
        (TILE * zoom).round() as i32 + 2,
    ));
    let pixels = render_alpha(renderer, size, scaled.into_iter());

    let origin = naive.to_physical_precise_round(scale) + delta;
    let tile_px = TILE * zoom;
    let radius_px = f64::from(RADIUS + BORDER as f32) * zoom;

    // Only the straight bands are inspected. On the arcs the analytic boundary below is off by the
    // rings' own physical rounding, so arc pixels would be false positives; the straight bands are
    // where the seam appeared.
    let margin = radius_px + 4.;
    let in_straight_band = |u: f64, v: f64| {
        if u <= 0. || v <= 0. || u >= tile_px || v >= tile_px {
            return false;
        }
        !((u < margin || u > tile_px - margin) && (v < margin || v > tile_px - margin))
    };

    let mut gaps: Vec<(f64, f64)> = Vec::new();
    for y in 0..size.h {
        for x in 0..size.w {
            let u = f64::from(x - origin.x);
            let v = f64::from(y - origin.y);
            if !in_straight_band(u, v) {
                continue;
            }
            let i = ((y * size.w + x) * 4) as usize;
            let px = [pixels[i], pixels[i + 1], pixels[i + 2]];
            if px.iter().zip(BACKDROP).all(|(a, b)| a.abs_diff(b) <= 2) {
                gaps.push((u / zoom, v / zoom));
            }
        }
    }
    if !gaps.is_empty() && std::env::var("DUMP").is_ok() {
        let row = origin.y + (60. * zoom).round() as i32;
        let mut line = String::new();
        for x in (origin.x + (115. * zoom).round() as i32)..(origin.x + (123. * zoom).round() as i32 + 1) {
            let i = ((row * size.w + x) * 4) as usize;
            line.push_str(&format!("{x}:{:?},", [pixels[i], pixels[i + 1], pixels[i + 2], pixels[i + 3]]));
        }
        eprintln!("  row v=60: {line}");
    }
    if !gaps.is_empty() {
        eprintln!(
            "  {} gaps, first {:?}, last {:?}",
            gaps.len(),
            &gaps[..gaps.len().min(3)],
            &gaps[gaps.len().saturating_sub(3)..]
        );
    }
    gaps.len()
}

#[test]
fn no_seam_between_content_and_border_ring() {
    let Some(mut renderer) = headless_renderer() else {
        eprintln!("skipping: no EGL device");
        return;
    };
    assert!(programs_compiled(&mut renderer), "a shader program failed to compile");

    // Fractional window positions and odd zooms (1.25^n, as the wheel binds produce) are what makes
    // the independent physical rounding disagree.
    for (x, zoom) in [
        (0.0, 1.),
        (0.25, 2.),
        (0.3, 4.77),
        (0.5, 9.31),
        (0.75, 6.),
    ] {
        let loc = Point::<f64, Logical>::from((x, x));
        let gaps = seam_pixels(&mut renderer, loc, zoom);
        assert_eq!(
            gaps, 0,
            "{gaps} pixels between the content and the ring show the backdrop at loc {loc:?}, zoom \
             {zoom}"
        );
    }
}

/// Guards the source of `Buffer`/`Physical` imports used above; keeps the file honest if the
/// helpers are refactored.
#[allow(dead_code)]
fn _unused(_: Rectangle<f64, Buffer>) {}

/// The ring's *outer* boundary must follow its mask around the corner as well as along the straight
/// edges. Only the mask is anti-aliased and continuous; the straight parts end on their own quad
/// edges, so if the two disagree the border is a pixel short where they meet, and the shadow behind
/// the border shows through that sliver.
///
/// Ignored because it currently reproduces the reported artifact rather than passing: at an integer
/// position it measures 0.77 px, but at a fractional window position under camera zoom it measures
/// 1.18 px (loc 0.3/0.3, zoom 4.77). Making the mask — not the quad edges — decide the outer
/// boundary is the fix; it needs the anti-aliasing-band metric above to stop counting the straight
/// edges, which is why it is a separate pass.
#[test]
#[ignore = "reproduces the corner shadow artifact; see the comment"]
fn ring_outer_boundary_follows_the_mask_around_the_corner() {
    let Some(mut renderer) = headless_renderer() else {
        eprintln!("skipping: no EGL device");
        return;
    };
    assert!(programs_compiled(&mut renderer), "a shader program failed to compile");

    for (loc, zoom) in [
        (Point::<f64, Logical>::from((0., 0.)), 1.),
        (Point::<f64, Logical>::from((0.3, 0.3)), 4.77),
        (Point::<f64, Logical>::from((0.5, 0.5)), 9.31),
        (Point::<f64, Logical>::from((0.75, 0.25)), 2.),
    ] {
        let win = TILE - 2. * BORDER;
        let win_size = Size::<f64, Logical>::from((win, win));
        let tile_size = Size::<f64, Logical>::from((TILE, TILE));
        let win_loc = loc + Point::from((BORDER, BORDER));

        let mut ring = FocusRing::new(FocusRingConfig::default());
        ring.update_render_elements(
            win_size,
            true,
            true,
            false,
            Rectangle::new(loc, tile_size),
            CornerRadius::from(RADIUS + BORDER as f32),
            1.,
            1.,
        );
        let mut elements: Vec<TestElement> = Vec::new();
        ring.render(&mut renderer, win_loc, &mut |e| elements.push(e.into()));
        if std::env::var("DUMP").is_ok() {
            for e in &elements {
                let g = Element::geometry(e, Scale::from(1.));
                eprintln!("  ring part {:?} loc {:?}", g, e);
            }
        }

        let scale = Scale::from(1.);
        let naive = loc.upscale(zoom);
        let delta = (loc - naive).to_physical_precise_round(scale);
        let scaled: Vec<_> = elements
            .into_iter()
            .map(|elem| {
                let elem = RescaleRenderElement::from_element(elem, Point::from((0, 0)), zoom);
                RelocateRenderElement::from_element(elem, delta, Relocate::Relative)
            })
            .collect();

        let size = Size::<i32, Physical>::from((
            (TILE * zoom).round() as i32 + 2,
            (TILE * zoom).round() as i32 + 2,
        ));
        let pixels = render_alpha(&mut renderer, size, scaled.into_iter());
        let origin = naive.to_physical_precise_round(scale) + delta;

        // First covered row, walking down the left part of the top edge into the corner arc.
        let mut worst = 0.;
        let mut worst_x = 0.;
        for i in 0..=40 {
            let x = f64::from(i) * 0.5; // logical, 0.5 px steps
            // The mask is the tile's rounded rect with the radius grown by the border width.
            let radius = f64::from(RADIUS + BORDER as f32);
            // The fragment is sampled at the pixel's centre.
            let sample_x = x + 0.5 / zoom;
            let expected = if sample_x < radius {
                radius - (radius * radius - (radius - sample_x) * (radius - sample_x)).max(0.).sqrt()
            } else {
                0.
            };
            let mut found = None;
            for row in origin.y.max(0)..size.h {
                let a = alpha_at(&pixels, size, origin.x + (x * zoom).round() as i32, row);
                if a > 128 {
                    found = Some(f64::from(row - origin.y) / zoom);
                    break;
                }
            }
            let Some(top) = found else { continue };
            let err = (top - expected).abs();
            if err > worst {
                worst = err;
                worst_x = x;
            }
        }
        eprintln!("loc {loc:?} zoom {zoom}: worst outer-boundary deviation {worst:.2} px at x={worst_x}");
        assert!(
            worst <= 1.0,
            "loc {loc:?} zoom {zoom}: the ring's outer boundary is {worst:.2} px off the mask at x={worst_x}"
        );
    }
}

/// The drop shadow must have no holes in the band around the window, at any position or zoom.
///
/// Measured with this: the shadow's partition (`draw_behind_window = false` splits it into eight
/// rectangles) does *not* seam. Adjacent parts share the exact same boundary value, and rounding is
/// a function of that value, so they land on the same physical pixel even under the zoom's rescale.
/// That rules the partition out as the cause of the "translucent shadow on the curve" report; this
/// guards the property it does have.
#[test]
fn shadow_has_no_holes_around_the_window() {
    let Some(mut renderer) = headless_renderer() else {
        eprintln!("skipping: no EGL device");
        return;
    };
    assert!(programs_compiled(&mut renderer), "a shader program failed to compile");

    for (loc, zoom) in [
        (Point::<f64, Logical>::from((0., 0.)), 1.),
        (Point::<f64, Logical>::from((0.3, 0.3)), 4.77),
        (Point::<f64, Logical>::from((0.75, 0.75)), 6.),
    ] {
        // The shadow is laid out for the tile, with the radius grown by the border width.
        let mut shadow = Shadow::new(europa_config::Shadow {
            on: true,
            offset: ShadowOffset {
                x: FloatOrInt(0.),
                y: FloatOrInt(5.),
            },
            softness: 30.,
            spread: 5.,
            draw_behind_window: false,
            color: Color::from_rgba8_unpremul(0, 0, 0, 0x77),
            inactive_color: None,
        });
        shadow.update_render_elements(
            Size::<f64, Logical>::from((TILE, TILE)),
            true,
            CornerRadius::from(RADIUS + BORDER as f32),
            1.,
            1.,
        );

        let mut elements: Vec<TestElement> = Vec::new();
        shadow.render(&mut renderer, loc, &mut |e| elements.push(e.into()));

        // Apply the camera zoom the way the monitor does.
        let scale = Scale::from(1.);
        let naive = loc.upscale(zoom);
        let delta = (loc - naive).to_physical_precise_round(scale);
        let scaled: Vec<_> = elements
            .into_iter()
            .map(|elem| {
                let elem = RescaleRenderElement::from_element(elem, Point::from((0, 0)), zoom);
                RelocateRenderElement::from_element(elem, delta, Relocate::Relative)
            })
            .collect();

        // The shadow reaches well outside the tile (blur + spread), and negative coordinates are
        // clipped, so everything is shifted into the texture by a margin here and the samples below
        // subtract the same margin again.
        let margin = 90.;
        let margin_physical =
            Point::<i32, Physical>::from(((margin * zoom).round() as i32, (margin * zoom).round() as i32));
        let scaled: Vec<_> = scaled
            .into_iter()
            .map(|elem| RelocateRenderElement::from_element(elem, margin_physical, Relocate::Relative))
            .collect();
        let size = Size::<i32, Physical>::from((
            ((TILE + margin * 2.) * zoom).round() as i32,
            ((TILE + margin * 2.) * zoom).round() as i32,
        ));
        let n_elements = scaled.len();
        let pixels = render_alpha(&mut renderer, size, scaled.into_iter());
        let max_alpha = pixels.chunks_exact(4).map(|p| p[3]).max().unwrap_or(0);
        eprintln!("  {n_elements} shadow elements, max alpha {max_alpha}");
        let origin = naive.to_physical_precise_round(scale)
            + delta
            + Point::from(((margin * zoom).round() as i32, (margin * zoom).round() as i32));

        // Every pixel between one and three logical pixels outside the tile's rounded rect must have
        // some shadow in it: that is the band a seam would cut through.
        let radius = f64::from(RADIUS + BORDER as f32);
        let mut empty = Vec::new();
        let mut total = 0;
        for row in origin.y.max(0)..size.h.min(origin.y + (TILE * zoom).round() as i32 + (margin * zoom) as i32) {
            for col in origin.x.max(0)..size.w.min(origin.x + (TILE * zoom).round() as i32 + (margin * zoom) as i32) {
                let u = f64::from(col - origin.x) / zoom;
                let v = f64::from(row - origin.y) / zoom;
                // Distance outside the rounded rect (positive when outside).
                let cx = u.clamp(radius, TILE - radius);
                let cy = v.clamp(radius, TILE - radius);
                let (dx, dy) = (u - cx, v - cy);
                let outside = dx.hypot(dy) - radius;
                if !(1. < outside && outside < 3.) {
                    continue;
                }
                total += 1;
                let a = pixels[((row * size.w + col) * 4 + 3) as usize];
                if a == 0 {
                    empty.push((u, v));
                }
            }
        }

        eprintln!(
            "loc {loc:?} zoom {zoom}: {total} samples, {} with no shadow, first {:?}",
            empty.len(),
            &empty[..empty.len().min(3)]
        );
        assert!(
            empty.is_empty(),
            "loc {loc:?} zoom {zoom}: {} of {total} pixels 1-3 px outside the window have no shadow \
             — a seam. First {:?}",
            empty.len(),
            &empty[..empty.len().min(3)]
        );
    }
}

/// The border must be the same width all the way around: along each straight edge and around each
/// corner arc.
#[test]
fn border_width_is_uniform_around_the_outline() {
    let Some(mut renderer) = headless_renderer() else {
        eprintln!("skipping: no EGL device");
        return;
    };
    assert!(programs_compiled(&mut renderer), "a shader program failed to compile");

    for (loc, zoom) in [
        (Point::<f64, Logical>::from((0., 0.)), 1.),
        (Point::<f64, Logical>::from((0.3, 0.3)), 4.77),
        (Point::<f64, Logical>::from((0.5, 0.5)), 9.31),
    ] {
        let win = TILE - 2. * BORDER;
        let win_size = Size::<f64, Logical>::from((win, win));
        let tile_size = Size::<f64, Logical>::from((TILE, TILE));
        let win_loc = loc + Point::from((BORDER, BORDER));

        let mut ring = FocusRing::new(FocusRingConfig::default());
        ring.update_render_elements(
            win_size,
            true,
            true,
            false,
            Rectangle::new(loc, tile_size),
            CornerRadius::from(RADIUS + BORDER as f32),
            1.,
            1.,
        );
        let mut elements: Vec<TestElement> = Vec::new();
        ring.render(&mut renderer, win_loc, &mut |e| elements.push(e.into()));

        let scale = Scale::from(1.);
        let naive = loc.upscale(zoom);
        let delta = (loc - naive).to_physical_precise_round(scale);
        // Shift into the texture so nothing falls off the top-left corner.
        let margin_physical = Point::<i32, Physical>::from((60, 60));
        let scaled: Vec<_> = elements
            .into_iter()
            .map(|elem| {
                let elem = RescaleRenderElement::from_element(elem, Point::from((0, 0)), zoom);
                let elem = RelocateRenderElement::from_element(elem, delta, Relocate::Relative);
                RelocateRenderElement::from_element(elem, margin_physical, Relocate::Relative)
            })
            .collect();

        let size = Size::<i32, Physical>::from((
            (TILE * zoom).round() as i32 + 120,
            (TILE * zoom).round() as i32 + 120,
        ));
        let pixels = render_alpha(&mut renderer, size, scaled.into_iter());
        let origin = naive.to_physical_precise_round(scale) + delta + margin_physical;

        let alpha = |u: f64, v: f64| -> u8 {
            let x = origin.x + (u * zoom).round() as i32;
            let y = origin.y + (v * zoom).round() as i32;
            if x < 0 || y < 0 || x >= size.w || y >= size.h {
                return 0;
            }
            pixels[((y * size.w + x) * 4 + 3) as usize]
        };

        // Straight thickness: walk into the tile from outside along the middle of each edge.
        let mut widths: Vec<f64> = Vec::new();
        for (du, dv) in [(0., 1.), (0., -1.), (1., 0.), (-1., 0.)] {
            let (u0, v0) = if du == 0. {
                (TILE / 2., if dv > 0. { -1. } else { TILE + 1. })
            } else {
                (if du > 0. { -1. } else { TILE + 1. }, TILE / 2.)
            };
            let mut count = 0.;
            for step in 0..120 {
                let t = f64::from(step) * 0.25;
                let a = alpha(u0 + du * t, v0 + dv * t);
                if a >= 128 {
                    count += 0.25;
                } else if count > 0. {
                    break;
                }
            }
            widths.push(count);
        }

        // Radial thickness around the top-left corner, along the 45 degree diagonal.
        let radius = f64::from(RADIUS + BORDER as f32);
        let inv = std::f64::consts::FRAC_1_SQRT_2;
        let mut radial: f64 = 0.;
        let mut started = false;
        for step in 0..160 {
            let d = 30. - f64::from(step) * 0.25;
            let u = 20. - d * inv;
            let v = 20. - d * inv;
            let a = alpha(u, v);
            if a >= 128 {
                radial += 0.25;
                started = true;
            } else if started {
                break;
            }
        }

        eprintln!(
            "loc {loc:?} zoom {zoom}: straight widths {widths:?}, corner radial {radial} (expected {})",
            BORDER + 0.5_f64
        );
        for (i, w) in widths.iter().enumerate() {
            assert!(
                (w - radial).abs() <= 1.,
                "loc {loc:?} zoom {zoom}: edge {i} is {w} px wide but the corner is {radial} px"
            );
        }
    }
}
