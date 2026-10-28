use std::iter::zip;

use europa_config::{CornerRadius, Gradient, GradientRelativeTo};
use smithay::backend::renderer::element::{Element as _, Kind};
use smithay::utils::{Logical, Point, Rectangle, Size};

use crate::europa_render_elements;
use crate::render_helpers::border::BorderRenderElement;
use crate::render_helpers::renderer::EuropaRenderer;
use crate::render_helpers::solid_color::{SolidColorBuffer, SolidColorRenderElement};

#[derive(Debug)]
pub struct FocusRing {
    buffers: [SolidColorBuffer; 8],
    locations: [Point<f64, Logical>; 8],
    sizes: [Size<f64, Logical>; 8],
    borders: [BorderRenderElement; 8],
    full_size: Size<f64, Logical>,
    is_border: bool,
    use_border_shader: bool,
    config: europa_config::FocusRing,
    thicken_corners: bool,
}

europa_render_elements! {
    FocusRingRenderElement => {
        SolidColor = SolidColorRenderElement,
        Gradient = BorderRenderElement,
    }
}

impl FocusRing {
    pub fn new(config: europa_config::FocusRing) -> Self {
        Self {
            buffers: Default::default(),
            locations: Default::default(),
            sizes: Default::default(),
            borders: Default::default(),
            full_size: Default::default(),
            is_border: false,
            use_border_shader: false,
            config,
            thicken_corners: true,
        }
    }

    pub fn update_config(&mut self, config: europa_config::FocusRing) {
        self.config = config;
    }

    pub fn update_shaders(&mut self) {
        for elem in &mut self.borders {
            elem.damage_all();
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update_render_elements(
        &mut self,
        win_size: Size<f64, Logical>,
        is_active: bool,
        is_border: bool,
        is_urgent: bool,
        view_rect: Rectangle<f64, Logical>,
        radius: CornerRadius,
        scale: f64,
        alpha: f32,
    ) {
        let width = self.config.width;
        self.full_size = win_size + Size::from((width, width)).upscale(2.);
        self.is_border = is_border;

        let color = if is_urgent {
            self.config.urgent_color
        } else if is_active {
            self.config.active_color
        } else {
            self.config.inactive_color
        };

        for buf in &mut self.buffers {
            buf.set_color(color);
        }

        let radius = radius.fit_to(self.full_size.w as f32, self.full_size.h as f32);

        let gradient = if is_urgent {
            self.config.urgent_gradient
        } else if is_active {
            self.config.active_gradient
        } else {
            self.config.inactive_gradient
        };

        self.use_border_shader = radius != CornerRadius::default() || gradient.is_some();

        // Set the defaults for solid color + rounded corners.
        let gradient = gradient.unwrap_or_else(|| Gradient::from(color));

        let full_rect = Rectangle::new(Point::from((-width, -width)), self.full_size);
        let gradient_area = match gradient.relative_to {
            GradientRelativeTo::Window => full_rect,
            GradientRelativeTo::WorkspaceView => view_rect,
        };

        // The cut-out that makes a border a ring is grown by a hair past the window geometry, so
        // the border overlaps the content instead of meeting it edge to edge.
        //
        // Everything is laid out in unzoomed logical coordinates while every part's rect is rounded
        // to physical pixels on its own at draw time (the monitor zooms by rescaling each element).
        // A part edge parked exactly on the window edge can therefore land a pixel away from the
        // content's edge and leave the backdrop showing as a seam. The cut-out is computed from
        // interpolated coordinates, so widening it makes the overlap continuous.
        let extra = if is_border && self.thicken_corners { 0.5 } else { 0. };
        let rounded_corner_border_width = if is_border {
            width as f32 + extra
        } else {
            0.
        };
        // How far each part reaches inward, past the cut-out, so the cut-out (not the part's own
        // edge) is what ends the border. The extra pixel covers the physical rounding above.
        // Kept integral: element rects are rounded to physical pixels *before* the monitor applies
        // the camera zoom, so a fractional logical offset is multiplied by the zoom before it is
        // rounded away, and the mask — which is anchored through the part's own coordinates — lands
        // up to that far off the shape.
        let grow = if is_border { (f64::from(extra) + 1.).ceil() } else { 0. };
        // How far each part reaches outward, past the mask's own boundary, so the mask — which
        // anti-aliases that boundary — is what the border ends on wherever it is looked at, arcs
        // and straight edges alike.
        let out = if is_border { 2. } else { 0. };

        let ceil = |logical: f64| (logical * scale).ceil() / scale;

        // All of this stuff should end up aligned to physical pixels because:
        // * Window size and border width are rounded to physical pixels before being passed to this
        //   function.
        // * We will ceil the corner radii below.
        // * We do not divide anything, only add, subtract and multiply by integers.
        // * At rendering time, tile positions are rounded to physical pixels.

        if is_border {
            let top_left = f64::max(width, ceil(f64::from(radius.top_left)));
            let top_right = f64::min(
                self.full_size.w - top_left,
                f64::max(width, ceil(f64::from(radius.top_right))),
            );
            let bottom_left = f64::min(
                self.full_size.h - top_left,
                f64::max(width, ceil(f64::from(radius.bottom_left))),
            );
            let bottom_right = f64::min(
                self.full_size.h - top_right,
                f64::min(
                    self.full_size.w - bottom_left,
                    f64::max(width, ceil(f64::from(radius.bottom_right))),
                ),
            );

            // Top edge.
            self.sizes[0] = Size::from((win_size.w + width * 2. - top_left - top_right, width));
            self.locations[0] = Point::from((-width + top_left, -width));

            // Bottom edge.
            self.sizes[1] =
                Size::from((win_size.w + width * 2. - bottom_left - bottom_right, width));
            self.locations[1] = Point::from((-width + bottom_left, win_size.h));

            // Left edge.
            self.sizes[2] = Size::from((width, win_size.h + width * 2. - top_left - bottom_left));
            self.locations[2] = Point::from((-width, -width + top_left));

            // Right edge.
            self.sizes[3] = Size::from((width, win_size.h + width * 2. - top_right - bottom_right));
            self.locations[3] = Point::from((win_size.w, -width + top_right));

            // Top-left corner.
            self.sizes[4] = Size::from((top_left, top_left));
            self.locations[4] = Point::from((-width, -width));

            // Top-right corner.
            self.sizes[5] = Size::from((top_right, top_right));
            self.locations[5] = Point::from((win_size.w + width - top_right, -width));

            // Bottom-right corner.
            self.sizes[6] = Size::from((bottom_right, bottom_right));
            self.locations[6] = Point::from((
                win_size.w + width - bottom_right,
                win_size.h + width - bottom_right,
            ));

            // Bottom-left corner.
            self.sizes[7] = Size::from((bottom_left, bottom_left));
            self.locations[7] = Point::from((-width, win_size.h + width - bottom_left));
            // The original, pre-growth part rectangles partition the full tile in geometry
            // coordinates. Expand only outward and inward toward the cut-out; keep shared corner
            // boundaries exact so the overlapping quads cannot double-draw a shared AA edge.
            let m = 1.;
            let full_w = self.full_size.w;
            let full_h = self.full_size.h;
            let cells: [Rectangle<f64, Logical>; 8] = [
                Rectangle::new(
                    Point::from((top_left, -m)),
                    Size::from((full_w - top_left - top_right, width + grow + m)),
                ),
                Rectangle::new(
                    Point::from((bottom_left, full_h - width - grow)),
                    Size::from((full_w - bottom_left - bottom_right, width + grow + m)),
                ),
                Rectangle::new(
                    Point::from((-m, top_left)),
                    Size::from((width + grow + m, full_h - top_left - bottom_left)),
                ),
                Rectangle::new(
                    Point::from((full_w - width - grow, top_right)),
                    Size::from((width + grow + m, full_h - top_right - bottom_right)),
                ),
                Rectangle::new(Point::from((-m, -m)), Size::from((top_left + m, top_left + m))),
                Rectangle::new(
                    Point::from((full_w - top_right, -m)),
                    Size::from((top_right + m, top_right + m)),
                ),
                Rectangle::new(
                    Point::from((full_w - bottom_right, full_h - bottom_right)),
                    Size::from((bottom_right + m, bottom_right + m)),
                ),
                Rectangle::new(
                    Point::from((-m, full_h - bottom_left)),
                    Size::from((bottom_left + m, bottom_left + m)),
                ),
            ];

            if is_border {
                // Every part reaches past the mask on its outward side and past the cut-out on its
                // inward side, so the mask decides both visible boundaries and the parts overlap
                // each other. `toward` points at the window's center; growth on the other side
                // moves the part's own edge out of the way.
                for (i, (toward_x, toward_y)) in [
                    (0, (0., 1.)),   // Top edge.
                    (1, (0., -1.)),  // Bottom edge.
                    (2, (1., 0.)),   // Left edge.
                    (3, (-1., 0.)),  // Right edge.
                    (4, (1., 1.)),   // Top-left corner.
                    (5, (-1., 1.)),  // Top-right corner.
                    (6, (-1., -1.)), // Bottom-right corner.
                    (7, (1., -1.)),  // Bottom-left corner.
                ] {
                    if toward_x > 0. {
                        self.sizes[i].w += grow + out;
                        self.locations[i].x -= out;
                    } else if toward_x < 0. {
                        self.sizes[i].w += grow + out;
                        self.locations[i].x -= grow;
                    }
                    if toward_y > 0. {
                        self.sizes[i].h += grow + out;
                        self.locations[i].y -= out;
                    } else if toward_y < 0. {
                        self.sizes[i].h += grow + out;
                        self.locations[i].y -= grow;
                    }
                }
            }

            for (buf, size) in zip(&mut self.buffers, self.sizes) {
                buf.resize(size);
            }

            for (i, (border, (loc, size))) in
                zip(&mut self.borders, zip(self.locations, self.sizes)).enumerate()
            {
                border.update(
                    size,
                    Rectangle::new(gradient_area.loc - loc, gradient_area.size),
                    gradient.in_,
                    gradient.from,
                    gradient.to,
                    ((gradient.angle as f32) - 90.).to_radians(),
                    Rectangle::new(full_rect.loc - loc, full_rect.size),
                    rounded_corner_border_width,
                    radius,
                    cells[i],
                    scale as f32,
                    alpha,
                );
            }
        } else {
            self.sizes[0] = self.full_size;
            self.buffers[0].resize(self.sizes[0]);
            self.locations[0] = Point::from((-width, -width));

            self.borders[0].update(
                self.sizes[0],
                Rectangle::new(gradient_area.loc - self.locations[0], gradient_area.size),
                gradient.in_,
                gradient.from,
                gradient.to,
                ((gradient.angle as f32) - 90.).to_radians(),
                Rectangle::new(full_rect.loc - self.locations[0], full_rect.size),
                rounded_corner_border_width,
                radius,
                Rectangle::new(Point::from((-1e6, -1e6)), Size::from((2e6, 2e6))),
                scale as f32,
                alpha,
            );
        }
    }

    pub fn render(
        &self,
        renderer: &mut impl EuropaRenderer,
        location: Point<f64, Logical>,
        push: &mut dyn FnMut(FocusRingRenderElement),
    ) {
        if self.config.off {
            return;
        }

        let border_width = -self.locations[0].y;

        // If drawing as a border with width = 0, then there's nothing to draw.
        if self.is_border && border_width == 0. {
            return;
        }

        let has_border_shader = BorderRenderElement::has_shader(renderer);

        let mut push = |buffer, border: &BorderRenderElement, location: Point<f64, Logical>| {
            let elem = if self.use_border_shader && has_border_shader {
                border.clone().with_location(location).into()
            } else {
                let alpha = border.alpha();
                SolidColorRenderElement::from_buffer(buffer, location, alpha, Kind::Unspecified)
                    .into()
            };
            push(elem);
        };

        if self.is_border {
            for ((buf, border), loc) in zip(zip(&self.buffers, &self.borders), self.locations) {
                push(buf, border, location + loc);
            }
        } else {
            push(
                &self.buffers[0],
                &self.borders[0],
                location + self.locations[0],
            );
        }
    }

    pub fn width(&self) -> f64 {
        self.config.width
    }

    pub fn is_off(&self) -> bool {
        self.config.off
    }

    pub fn set_thicken_corners(&mut self, value: bool) {
        self.thicken_corners = value;
    }

    pub fn config(&self) -> &europa_config::FocusRing {
        &self.config
    }
}
