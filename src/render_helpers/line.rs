//! Straight line segments, drawn with a shader.

use std::collections::HashMap;
use std::rc::Rc;

use smithay::backend::renderer::element::Kind;
use smithay::backend::renderer::gles::Uniform;
use smithay::utils::{Logical, Point, Rectangle, Size};

use super::shader_element::ShaderRenderElement;
use super::shaders::ProgramType;

/// A line segment to draw on an output.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Line {
    /// End points, in output-local logical coordinates. They may be off the output.
    pub from: Point<f64, Logical>,
    pub to: Point<f64, Logical>,
    /// Width in logical pixels.
    pub width: f64,
    /// Premultiplied color.
    pub color: [f32; 4],
}

impl Line {
    /// The part of the output the line covers: its bounding box, grown by its width and clipped
    /// to `bounds`. `None` if the line is entirely outside.
    fn area(&self, bounds: Rectangle<f64, Logical>) -> Option<Rectangle<f64, Logical>> {
        // Room for half the width and the anti-aliased edge.
        let margin = self.width / 2. + 1.;
        let min = Point::from((
            self.from.x.min(self.to.x) - margin,
            self.from.y.min(self.to.y) - margin,
        ));
        let max = Point::from((
            self.from.x.max(self.to.x) + margin,
            self.from.y.max(self.to.y) + margin,
        ));

        let area = Rectangle::new(min, (max - min).to_size()).intersection(bounds)?;
        // Whole logical pixels, so the element does not shimmer as the line moves.
        let loc = Point::from((area.loc.x.floor(), area.loc.y.floor()));
        let end = Point::from((
            (area.loc.x + area.size.w).ceil(),
            (area.loc.y + area.size.h).ceil(),
        ));
        let area = Rectangle::new(loc, (end - loc).to_size());

        (area.size.w > 0. && area.size.h > 0.).then_some(area)
    }
}

/// Line elements kept between frames.
///
/// A line that did not change is the same element with the same commit as last frame, so it
/// causes no damage. Lines are found again by a caller-chosen key.
#[derive(Debug, Default)]
pub struct LineCache<K> {
    entries: Vec<Entry<K>>,
}

#[derive(Debug)]
struct Entry<K> {
    key: K,
    line: Line,
    size: Size<f64, Logical>,
    scale: f64,
    element: ShaderRenderElement,
    used: bool,
}

impl<K: PartialEq> LineCache<K> {
    /// Starts a frame for the keys `belongs` selects (those of one output, say): the ones not
    /// asked for by [`Self::finish`] are dropped.
    pub fn begin(&mut self, belongs: impl Fn(&K) -> bool) {
        for entry in &mut self.entries {
            if belongs(&entry.key) {
                entry.used = false;
            }
        }
    }

    /// Drops the lines of this frame's keys that were not asked for since [`Self::begin`].
    pub fn finish(&mut self) {
        self.entries.retain(|entry| entry.used);
    }

    /// The element for a line, clipped to `bounds` (the output, in output-local coordinates).
    ///
    /// `scale` is the output scale. Returns `None` if the line is outside the bounds.
    pub fn element(
        &mut self,
        key: K,
        line: Line,
        bounds: Rectangle<f64, Logical>,
        scale: f64,
    ) -> Option<ShaderRenderElement> {
        let area = line.area(bounds)?;

        let idx = match self.entries.iter().position(|entry| entry.key == key) {
            Some(idx) => idx,
            None => {
                self.entries.push(Entry {
                    key,
                    // Differs from any real line, so the first update below always happens.
                    line: Line {
                        width: -1.,
                        ..line
                    },
                    size: Size::default(),
                    scale: 0.,
                    element: ShaderRenderElement::empty(ProgramType::Line, Kind::Unspecified),
                    used: true,
                });
                self.entries.len() - 1
            }
        };
        let entry = &mut self.entries[idx];
        entry.used = true;

        // The shader takes the end points relative to the element, so a line that only moved
        // along with its element is unchanged too. Compare it in those terms.
        let relative = Line {
            from: line.from - area.loc,
            to: line.to - area.loc,
            ..line
        };
        if entry.line != relative || entry.size != area.size || entry.scale != scale {
            entry.line = relative;
            entry.size = area.size;
            entry.scale = scale;

            let fraction = |point: Point<f64, Logical>| {
                [
                    (point.x / area.size.w) as f32,
                    (point.y / area.size.h) as f32,
                ]
            };
            entry.element.update(
                area.size,
                None,
                scale as f32,
                1.,
                Rc::new([
                    Uniform::new("line_from", fraction(relative.from)),
                    Uniform::new("line_to", fraction(relative.to)),
                    Uniform::new("line_width", line.width as f32),
                    Uniform::new("line_color", line.color),
                ]),
                HashMap::new(),
            );
        }

        Some(entry.element.clone().with_location(area.loc))
    }
}
