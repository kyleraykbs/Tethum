use std::rc::Rc;

use smithay::backend::renderer::element::utils::{
    CropRenderElement, Relocate, RelocateRenderElement, RescaleRenderElement,
};
use smithay::output::Output;
use smithay::utils::{Logical, Point, Rectangle, Size};

use super::closing_window::ClosingWindowRenderElement;
use super::free::FreeSpace;
use crate::layout::FreeSnap;
use super::ocean::{Camera, Ocean};
use super::tile::TileRenderElement;
use super::{compute_overview_zoom, HitType, LayoutElement, Options};
use crate::animation::{Animation, Clock};
use crate::tethum_render_elements;
use crate::render_helpers::renderer::TethumRenderer;
use crate::render_helpers::solid_color::SolidColorRenderElement;
use crate::render_helpers::xray::XrayPos;
use crate::render_helpers::RenderCtx;
use crate::utils::transaction::Transaction;
use crate::utils::{output_size, ResizeEdge};
use crate::layout::workspace::compute_working_area;
use tethum_config::LayoutPart;

/// Title box height above a screencast box, in output pixels.
pub const CAST_TITLE_HEIGHT: f64 = 22.;
/// Resize arrow size in the bottom-right corner, in output pixels.
pub const CAST_ARROW_SIZE: f64 = 16.;
/// Width of the outline, in output pixels.
pub const CAST_OUTLINE_WIDTH: f64 = 2.;
/// Grab band around the outline, in output pixels.
pub const CAST_OUTLINE_HIT: f64 = 6.;

/// What of a screencast box the pointer hit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CastBoxHit {
    /// The title box above the outline: drag to move the viewport.
    Title(u64),
    /// The outline itself: drag to move the viewport.
    Outline(u64),
    /// The bottom-right arrow: drag to resize the stream.
    Resize(u64),
}

#[derive(Debug)]
pub struct Monitor<W: LayoutElement> {
    /// Phantom data for the window type (windows live in the ocean, not the monitor).
    _phantom: std::marker::PhantomData<W>,
    /// Output for this monitor.
    pub(super) output: Output,
    /// Cached name of the output.
    output_name: String,
    /// Latest known scale for this output.
    scale: smithay::output::Scale,
    /// Latest known size for this output.
    view_size: Size<f64, Logical>,
    /// Latest known working area for this output.
    ///
    /// Not rounded to physical pixels.
    // FIXME: since this is used for things like DnD scrolling edges in the overview, ideally this
    // should only consider overlay and top layer-shell surfaces. However, Smithay doesn't easily
    // let you do this at the moment.
    working_area: Rectangle<f64, Logical>,
    /// Camera viewing the ocean through this output.
    pub camera: Camera,
    /// The window this camera is locked onto: the camera stays centered on it until a camera
    /// gesture on this monitor (pan, zoom, reset) or the follow toggle releases it. Nothing that
    /// happens on another monitor does.
    pub(super) follow: Option<W::Id>,
    /// Whether the overview is open.
    pub(super) overview_open: bool,
    /// Progress of the overview zoom animation, 1 is fully in overview.
    overview_progress: Option<OverviewProgress>,
    /// Clock for driving animations.
    pub(super) clock: Clock,
    /// Configurable properties of the layout as received from the parent layout.
    pub(super) base_options: Rc<Options>,
    /// Configurable properties of the layout.
    pub(super) options: Rc<Options>,
    /// Layout config overrides for this monitor.
    layout_config: Option<tethum_config::LayoutPart>,
}

#[derive(Debug)]
pub(super) enum OverviewProgress {
    Animation(Animation),
    Value(f64),
}

tethum_render_elements! {
    MonitorInnerRenderElement<R> => {
        FreeWindow = CropRenderElement<TileRenderElement<R>>,
        ClosingFreeWindow = ClosingWindowRenderElement,
        SolidColor = SolidColorRenderElement,
    }
}

pub type MonitorRenderElement<R> =
    RelocateRenderElement<RescaleRenderElement<MonitorInnerRenderElement<R>>>;

/// What [`Monitor::render_free_windows`] hands out, front to back.
pub enum FreeWindowRender<'a, W: LayoutElement, R: TethumRenderer> {
    /// An element to draw.
    Element(MonitorRenderElement<R>),
    /// The place in a window's stack right behind its contents and in front of its background
    /// effect (the blur behind a see-through window). Whatever is drawn here, inside `geo`,
    /// shows through the window's transparent parts as if it lay just behind the window.
    ///
    /// Handed out once per window that has a background effect. A window without one needs
    /// nothing special: what is drawn under it already shows through.
    BehindContents {
        window: &'a W,
        /// The window on the output, in output-local coordinates.
        geo: Rectangle<f64, Logical>,
    },
}

impl OverviewProgress {
    pub fn value(&self) -> f64 {
        match self {
            OverviewProgress::Animation(anim) => anim.value(),
            OverviewProgress::Value(v) => *v,
        }
    }

    #[allow(dead_code)] // Free-canvas cutover: island overview shadows are gone.
    pub fn clamped_value(&self) -> f64 {
        match self {
            OverviewProgress::Animation(anim) => anim.clamped_value(),
            OverviewProgress::Value(v) => *v,
        }
    }
}

impl From<&super::OverviewProgress> for OverviewProgress {
    fn from(value: &super::OverviewProgress) -> Self {
        match value {
            super::OverviewProgress::Animation(anim) => Self::Animation(anim.clone()),
            super::OverviewProgress::Gesture(gesture) => Self::Value(gesture.value),
            super::OverviewProgress::Open => Self::Value(1.),
        }
    }
}

impl<W: LayoutElement> Monitor<W> {
    pub fn new(
        output: Output,
        clock: Clock,
        base_options: Rc<Options>,
        layout_config: Option<LayoutPart>,
    ) -> Self {
        let options =
            Rc::new(Options::clone(&base_options).with_merged_layout(layout_config.as_ref()));

        let scale = output.current_scale();
        let view_size = output_size(&output);
        let working_area = compute_working_area(&output);

        Self {
            _phantom: std::marker::PhantomData,
            output_name: output.name(),
            output,
            scale,
            view_size,
            working_area,
            camera: Default::default(),
            follow: None,
            overview_open: false,
            overview_progress: None,
            clock,
            base_options,
            options,
            layout_config,
        }
    }

    pub fn output(&self) -> &Output {
        &self.output
    }

    pub fn output_name(&self) -> &String {
        &self.output_name
    }

    pub fn has_window(&self, ocean: &Ocean<W>, window: &W::Id) -> bool {
        ocean.free().has_window(window)
    }

    /// Free canvas: no workspaces exist; the single implicit view is index 0.
    pub fn active_workspace_idx(&self) -> usize {
        0
    }

    pub fn advance_animations(&mut self, _ocean: &mut Ocean<W>) {}

    pub(super) fn are_animations_ongoing(&self, _ocean: &Ocean<W>) -> bool {
        false
    }

    pub fn are_transitions_ongoing(&self, _ocean: &Ocean<W>) -> bool {
        false
    }

    pub fn update_render_elements(&mut self, _ocean: &mut Ocean<W>, _is_active: bool) {}

    pub fn update_config(&mut self, _ocean: &mut Ocean<W>, base_options: Rc<Options>) {
        let options =
            Rc::new(Options::clone(&base_options).with_merged_layout(self.layout_config.as_ref()));
        self.base_options = base_options;
        self.options = options;
    }

    pub fn update_layout_config(
        &mut self,
        _ocean: &mut Ocean<W>,
        layout_config: Option<tethum_config::LayoutPart>,
    ) -> bool {
        if self.layout_config == layout_config {
            return false;
        }

        self.layout_config = layout_config;
        self.update_config(_ocean, self.base_options.clone());

        true
    }

    pub fn update_shaders(&mut self, _ocean: &mut Ocean<W>) {}

    pub fn update_output_size(&mut self, _ocean: &mut Ocean<W>) {
        self.scale = self.output.current_scale();
        self.view_size = output_size(&self.output);
        self.working_area = compute_working_area(&self.output);
    }

    /// Focused free window, if any.
    pub fn active_window<'a>(&self, ocean: &'a Ocean<W>) -> Option<&'a W> {
        ocean.free().active_window()
    }

    /// Geometry of the focused free window relative to and clamped to the output.
    pub fn active_window_visual_rectangle(
        &self,
        ocean: &Ocean<W>,
    ) -> Option<Rectangle<f64, Logical>> {
        if self.overview_open {
            return None;
        }

        let id = ocean.free().active_window_id()?.clone();
        let rect = ocean.free().render_rectangle(&id)?;
        let geo = self.free_window_output_geo(ocean, rect.loc, rect.size);
        geo.intersection(Rectangle::from_size(self.view_size))
    }

    pub fn overview_zoom(&self) -> f64 {
        let progress = self.overview_progress.as_ref().map(|p| p.value());
        compute_overview_zoom(&self.options, progress)
    }

    /// Ocean-absolute position of this camera's home view top-left.
    ///
    /// In the free-canvas revision the camera has no island anchor: home is the ocean origin.
    pub fn camera_home_ocean(&self, _ocean: &Ocean<W>) -> Point<f64, Logical> {
        Point::from((0., 0.))
    }

    /// The ocean rectangle this camera currently sees.
    ///
    /// The camera zooms about the view's centre, so zooming in narrows the visible band around
    /// the centre rather than around the view's top-left corner.
    pub fn ocean_view_rect(&self, ocean: &Ocean<W>) -> Rectangle<f64, Logical> {
        let zoom = self.view_zoom();
        let size = self.view_size.downscale(zoom);
        let center = self.view_size.to_point().downscale(2.);
        let shrink = center - size.to_point().downscale(2.);

        let home = self.camera_home_ocean(ocean) + self.camera.pan + shrink;
        Rectangle::new(home, size)
    }

    /// Pans the camera so an ocean point lands in the middle of the view, keeping the zoom.
    ///
    /// Returns whether the camera moved.
    pub fn center_on_ocean(&mut self, ocean: &Ocean<W>, pos: Point<f64, Logical>) -> bool {
        let center = self.view_size.to_point().downscale(2.);
        self.put_ocean_point_at(ocean, pos, center)
    }

    /// Pans the camera so an ocean point lands on an output-local point, keeping the zoom.
    ///
    /// Returns whether the camera moved.
    pub fn put_ocean_point_at(
        &mut self,
        ocean: &Ocean<W>,
        pos: Point<f64, Logical>,
        anchor: Point<f64, Logical>,
    ) -> bool {
        // `output_to_ocean` is `home + pan + output_to_view(anchor)`: solve it for the pan.
        let pan = pos - self.camera_home_ocean(ocean) - self.output_to_view(anchor);

        if (pan.x - self.camera.pan.x).abs() < f64::EPSILON
            && (pan.y - self.camera.pan.y).abs() < f64::EPSILON
        {
            return false;
        }

        self.camera.pan = pan;
        true
    }

    /// The working area minus the layout's padding: `gaps` plus `struts` on each side, the room a
    /// window is kept from the screen edges and the bar. Never bigger than the working area.
    pub fn padded_working_area(&self) -> Rectangle<f64, Logical> {
        let layout = &self.options.layout;
        let pad = |strut: f64| (strut + layout.gaps).max(0.);
        let (left, right) = (pad(layout.struts.left.0), pad(layout.struts.right.0));
        let (top, bottom) = (pad(layout.struts.top.0), pad(layout.struts.bottom.0));

        let area = self.working_area;
        Rectangle::new(
            area.loc + Point::from((left, top)),
            Size::from((
                (area.size.w - left - right).max(0.),
                (area.size.h - top - bottom).max(0.),
            )),
        )
    }

    /// Output-local position a locked camera keeps the top-left corner of its window at.
    ///
    /// Three areas, each inside the next: the padded working area, the working area (the part of
    /// the screen that bars and other exclusive layer surfaces leave free), and the view. The
    /// window is centered in the padded one. Too big for that, it grows into the padding; too
    /// big for the working area, it grows behind the bar rather than off the screen, so by the
    /// time it is as big as the view it covers the view exactly. Anything bigger is centered in
    /// the view.
    ///
    /// `size` is the window's size on screen: its own size times the camera zoom.
    ///
    /// `top_layer_hidden` is for a window that hides the top layer: nothing is reserved then, and
    /// the whole view is the area to center in.
    pub(super) fn follow_origin(
        &self,
        size: Size<f64, Logical>,
        top_layer_hidden: bool,
    ) -> Point<f64, Logical> {
        let view = Rectangle::from_size(self.view_size);
        let (padded, area) = if top_layer_hidden {
            (view, view)
        } else {
            (self.padded_working_area(), self.working_area)
        };

        let areas = [padded, area, view];
        Point::from((
            fit_in_nested(areas.map(|r| (r.loc.x, r.size.w)), size.w),
            fit_in_nested(areas.map(|r| (r.loc.y, r.size.h)), size.h),
        ))
    }

    /// Output-local position that brings a window into view with the least movement.
    ///
    /// The same three areas as [`Self::follow_origin`]: the window ends up inside the padded
    /// working area if it fits there, else inside the working area, else inside the view. A
    /// window already inside stays where it is; one bigger than the view is kept covering it.
    ///
    /// `size` and `current` are the window's size and top-left corner on screen.
    pub(super) fn reveal_origin(
        &self,
        size: Size<f64, Logical>,
        current: Point<f64, Logical>,
    ) -> Point<f64, Logical> {
        let view = Rectangle::from_size(self.view_size);
        let areas = [self.padded_working_area(), self.working_area, view];
        Point::from((
            reveal_in_nested(areas.map(|r| (r.loc.x, r.size.w)), size.w, current.x),
            reveal_in_nested(areas.map(|r| (r.loc.y, r.size.h)), size.h, current.y),
        ))
    }

    /// Maps an output-local point to ocean-absolute coordinates.
    pub fn output_to_ocean(&self, ocean: &Ocean<W>, pos: Point<f64, Logical>) -> Point<f64, Logical> {
        // Free canvas: home is the ocean origin, no island centering offset.
        //
        // Exact inverse of `ocean_to_output`: undo the camera zoom about the view center, then
        // divide by the *overview* zoom only (using `view_zoom` here would double-apply the
        // camera zoom whenever it is not 1).
        self.camera_home_ocean(ocean) + self.camera.pan + self.output_to_view(pos)
    }

    /// Output-local point mapped into the view coordinates layout works in: zoom 1 with the
    /// overview zoom undone. Adding the camera's home and pan gives the ocean position
    /// (`output_to_ocean`), so a point and its ocean position stay consistent.
    pub fn output_to_view(&self, pos: Point<f64, Logical>) -> Point<f64, Logical> {
        self.unzoom_about_center(pos).downscale(self.overview_zoom())
    }

    pub(super) fn set_overview_progress(&mut self, progress: Option<&super::OverviewProgress>) {
        self.overview_progress = progress.map(OverviewProgress::from);
    }

    #[cfg(test)]
    pub(super) fn overview_progress_value(&self) -> Option<f64> {
        self.overview_progress.as_ref().map(|p| p.value())
    }

    /// Output-local geometry a free window would have, given its ocean-absolute position.
    pub fn free_window_output_geo(
        &self,
        ocean: &Ocean<W>,
        ocean_pos: Point<f64, Logical>,
        size: Size<f64, Logical>,
    ) -> Rectangle<f64, Logical> {
        let scale = self.scale.fractional_scale();

        let size = size.upscale(self.view_zoom());
        let size = size.to_physical_precise_ceil(scale).to_logical(scale);

        let loc = self.ocean_to_output(ocean, ocean_pos);
        let loc = loc.to_physical_precise_round(scale).to_logical(scale);

        Rectangle::new(loc, size)
    }

    /// Output-local location to hand to the pointer focus for a window whose content origin sits
    /// at `content_origin`.
    ///
    /// Chosen so that `cursor - location` is the cursor's position within the window in
    /// *unscaled* units, which is what clients expect, whatever the camera zoom: the seat
    /// subtracts the location from the cursor to get the surface-local coordinates.
    pub fn pointer_focus_location(
        &self,
        cursor: Point<f64, Logical>,
        content_origin: Point<f64, Logical>,
    ) -> Point<f64, Logical> {
        let local = (cursor - content_origin).downscale(self.view_zoom());
        cursor - local
    }

    /// Output-local position of an ocean-absolute point at zoom 1, with the camera pan applied.
    ///
    /// This is the coordinate space `Tile::render()` expects for a free window: elements come
    /// out in output coordinates, so zoom is applied by rescaling them about the origin.
    fn ocean_to_view_unzoomed(
        &self,
        ocean: &Ocean<W>,
        ocean_pos: Point<f64, Logical>,
    ) -> Point<f64, Logical> {
        ocean_pos - self.camera_home_ocean(ocean) - self.camera.pan
    }

    /// Output pixels per ocean logical unit: niri's overview zoom times the camera zoom.
    pub fn view_zoom(&self) -> f64 {
        self.overview_zoom() * self.camera.zoom
    }

    /// Scales an output position about the view's centre by the camera zoom.
    fn zoom_about_center(&self, pos: Point<f64, Logical>) -> Point<f64, Logical> {
        let center = self.view_size.to_point().downscale(2.);
        center + (pos - center).upscale(self.camera.zoom)
    }

    /// Inverse of [`Self::zoom_about_center`].
    fn unzoom_about_center(&self, pos: Point<f64, Logical>) -> Point<f64, Logical> {
        let center = self.view_size.to_point().downscale(2.);
        center + (pos - center).downscale(self.camera.zoom)
    }

    /// Maps an ocean-absolute position to output coordinates.
    ///
    /// Free windows go through this: the ocean is one space and a camera is one transform
    /// over it.
    pub fn ocean_to_output(
        &self,
        ocean: &Ocean<W>,
        ocean_pos: Point<f64, Logical>,
    ) -> Point<f64, Logical> {
        let zoom = self.overview_zoom();
        let base = self.ocean_to_view_unzoomed(ocean, ocean_pos).upscale(zoom);
        self.zoom_about_center(base)
    }

    /// Output-local rectangles for the snap guides of an ongoing free-window drag.
    ///
    /// Guides are one-pixel lines across the view at the ocean coordinates the dragged window
    /// aligned to; they follow the camera like everything else on the ocean.
    pub fn snap_guide_rects(&self, ocean: &Ocean<W>, snap: FreeSnap) -> Vec<Rectangle<f64, Logical>> {
        const THICKNESS: f64 = 1.;

        let view = Rectangle::from_size(self.view_size);
        let mut rects = Vec::new();

        if let Some(x) = snap.x {
            let loc = self.ocean_to_output(ocean, Point::from((x, 0.)));
            let rect = Rectangle::new(
                Point::from((loc.x, 0.)),
                Size::from((THICKNESS, self.view_size.h)),
            );
            if rect.intersection(view).is_some() {
                rects.push(rect);
            }
        }

        if let Some(y) = snap.y {
            let loc = self.ocean_to_output(ocean, Point::from((0., y)));
            let rect = Rectangle::new(
                Point::from((0., loc.y)),
                Size::from((self.view_size.w, THICKNESS)),
            );
            if rect.intersection(view).is_some() {
                rects.push(rect);
            }
        }

        rects
    }

    /// Ocean-space pan delta that pulls the camera along during a drag against a view edge.
    ///
    /// Holding the pointer in the outer band of the view and pushing further out pans the
    /// camera by a fixed step per motion event, so open ocean is reachable mid-drag without a
    /// separate pan gesture. Pushing away from the edge (or merely starting a drag near it)
    /// does not pan.
    pub fn drag_pan_delta(
        &self,
        pos_within_output: Point<f64, Logical>,
        delta: Point<f64, Logical>,
    ) -> Point<f64, Logical> {
        // Keep the step and margin constant on screen, whatever the zoom.
        let zoom = self.view_zoom();
        let margin = 32. / zoom;
        let step = 20. / zoom;

        let view = Rectangle::from_size(self.view_size);

        let axis = |pos: f64, delta: f64, start: f64, len: f64| {
            if pos < start + margin {
                if delta < 0. {
                    -step
                } else {
                    0.
                }
            } else if pos > start + len - margin {
                if delta > 0. {
                    step
                } else {
                    0.
                }
            } else {
                0.
            }
        };

        Point::from((
            axis(pos_within_output.x, delta.x, view.loc.x, view.size.w),
            axis(pos_within_output.y, delta.y, view.loc.y, view.size.h),
        ))
    }

    /// Renders every free window this camera can see.
    ///
    /// Free windows belong to no monitor: every camera that sees one draws it, each with its
    /// own zoom and scale.
    pub fn render_free_windows<R: TethumRenderer>(
        &self,
        ocean: &Ocean<W>,
        free: &FreeSpace<W>,
        mut ctx: RenderCtx<R>,
        focus_ring: bool,
        push: &mut dyn FnMut(FreeWindowRender<'_, W, R>),
    ) {
        let zoom = self.view_zoom();

        // Windows playing their close animation first: they are on top of the living ones.
        for (closing, pos) in free.closing_windows() {
            let geo = self.free_window_output_geo(ocean, *pos, Size::from((0., 0.)));
            if geo.loc.x > self.view_size.w || geo.loc.y > self.view_size.h {
                continue;
            }

            let elem = closing.render(
                ctx.as_gles(),
                Rectangle::from_size(self.view_size),
                smithay::utils::Scale::from(self.scale.fractional_scale()),
            );
            // Scale like the living windows and land exactly where `geo` (and hit-testing) says.
            let delta = geo.loc - pos.upscale(zoom);
            let elem = MonitorInnerRenderElement::ClosingFreeWindow(elem);
            let elem = RescaleRenderElement::from_element(elem, Point::from((0, 0)), zoom);
            let elem = RelocateRenderElement::from_element(
                elem,
                delta.to_physical_precise_round(self.scale.fractional_scale()),
                Relocate::Relative,
            );
            push(FreeWindowRender::Element(elem));
        }

        let _span = tracy_client::span!("Monitor::render_free_windows");

        let scale = self.scale.fractional_scale();
        let output_geo = Rectangle::from_size(self.view_size);

        let active = free.active_window_id();

        for (tile, pos) in free.tiles_with_render_positions() {
            let geo = self.free_window_output_geo(ocean, pos, tile.tile_size());
            if geo.intersection(output_geo).is_none() {
                continue;
            }

            let loc = self.ocean_to_view_unzoomed(ocean, pos);
            let focus_ring = focus_ring && Some(tile.window().id()) == active;
            let xray_pos = XrayPos::new(geo.loc, zoom);

            // The rescale below scales about the origin, while hit-testing and clients go through
            // `ocean_to_output`, which zooms about the view center. Relocate each window to that
            // official position so what is drawn is exactly what is clicked.
            let relocate = geo.loc - loc.upscale(zoom);

            let mut behind_contents = false;
            tile.render(ctx.r(), loc, xray_pos, focus_ring, &mut |elem| {
                // The background effect is the bottom of the window's stack: everything before
                // it is the window, so this is the spot right behind its contents.
                if !behind_contents && matches!(elem, TileRenderElement::BackgroundEffect(_)) {
                    behind_contents = true;
                    push(FreeWindowRender::BehindContents {
                        window: tile.window(),
                        geo,
                    });
                }

                // Free windows are culled per window, so crop to unbounded: the view's own
                // bounds do the clipping.
                let bounds = Rectangle::new(
                    Point::from((-i32::MAX / 2, -i32::MAX / 2)),
                    Size::from((i32::MAX, i32::MAX)),
                );
                let Some(elem) = CropRenderElement::from_element(elem, scale, bounds) else {
                    return;
                };

                let elem = MonitorInnerRenderElement::FreeWindow(elem);
                let elem = RescaleRenderElement::from_element(elem, Point::from((0, 0)), zoom);
                let elem = RelocateRenderElement::from_element(
                    elem,
                    relocate.to_physical_precise_round(scale),
                    Relocate::Relative,
                );
                push(FreeWindowRender::Element(elem));
            });
        }
    }

    /// The box of one cast, in output coordinates.
    pub fn cast_box_output_rect(
        &self,
        ocean: &Ocean<W>,
        cast: &super::ocean::CastBox,
    ) -> Rectangle<f64, Logical> {
        let zoom = self.view_zoom();
        let loc = self.ocean_to_output(ocean, cast.rect.loc);
        Rectangle::new(loc, cast.rect.size.upscale(zoom))
    }

    /// What of a screencast box is under the point, if any (newest box first).
    pub fn cast_box_under(
        &self,
        ocean: &Ocean<W>,
        pos_within_output: Point<f64, Logical>,
    ) -> Option<CastBoxHit> {
        for cast in ocean.casts().iter().rev() {
            let rect = self.cast_box_output_rect(ocean, cast);

            // The title floats directly above the outline, same width.
            let title = Rectangle::new(
                Point::from((rect.loc.x, rect.loc.y - CAST_TITLE_HEIGHT)),
                Size::from((rect.size.w, CAST_TITLE_HEIGHT)),
            );
            if title.contains(pos_within_output) {
                return Some(CastBoxHit::Title(cast.stream_id));
            }

            // The resize arrow in the bottom-right corner, checked before the outline band.
            let arrow = Rectangle::new(
                Point::from((
                    rect.loc.x + rect.size.w - CAST_ARROW_SIZE,
                    rect.loc.y + rect.size.h - CAST_ARROW_SIZE,
                )),
                Size::from((CAST_ARROW_SIZE, CAST_ARROW_SIZE)),
            );
            if arrow.contains(pos_within_output) {
                return Some(CastBoxHit::Resize(cast.stream_id));
            }

            // The outline, with a comfortable grab band on both sides.
            let band = CAST_OUTLINE_HIT;
            let outer = Rectangle::new(
                Point::from((rect.loc.x - band, rect.loc.y - band)),
                Size::from((rect.size.w + band * 2., rect.size.h + band * 2.)),
            );
            let inner = Rectangle::new(
                Point::from((rect.loc.x + band, rect.loc.y + band)),
                Size::from((rect.size.w - band * 2., rect.size.h - band * 2.)),
            );
            if outer.contains(pos_within_output) && !inner.contains(pos_within_output) {
                return Some(CastBoxHit::Outline(cast.stream_id));
            }
        }

        None
    }

    /// Free window under a point, if any.
    ///
    /// Free windows sit on the ocean, so the point is converted to ocean coordinates. (Not
    /// during the overview: hits cannot be represented at a zoom.)
    pub fn free_window_under<'a>(
        &'a self,
        ocean: &'a Ocean<W>,
        pos_within_output: Point<f64, Logical>,
    ) -> Option<(&'a W, HitType)> {
        if self.overview_progress.is_some() {
            return None;
        }

        let zoom = self.view_zoom();

        for (tile, pos) in ocean.free().tiles_with_render_positions() {
            let output_pos = self.ocean_to_output(ocean, pos);
            let local = (pos_within_output - output_pos).downscale(zoom);
            if let Some(hit) = tile.hit(local) {
                // `hit.win_pos` is the window's location within its tile already, so it needs no
                // inset correction; scaling by the zoom then offsets by the tile's screen position
                // lines the position up with the rendering.
                return Some((
                    tile.window(),
                    hit.scale_win_pos(zoom).offset_win_pos(output_pos),
                ));
            }
        }

        None
    }

    /// Topmost free window under a point, if any.
    pub fn window_under<'a>(
        &'a self,
        ocean: &'a Ocean<W>,
        pos_within_output: Point<f64, Logical>,
    ) -> Option<(&'a W, HitType)> {
        self.free_window_under(ocean, pos_within_output)
    }

    /// Resize edges under a point, for free windows.
    pub fn resize_edges_under(
        &self,
        ocean: &Ocean<W>,
        pos_within_output: Point<f64, Logical>,
    ) -> Option<ResizeEdge> {
        if self.overview_progress.is_some() {
            return None;
        }

        let ocean_pos = self.output_to_ocean(ocean, pos_within_output);
        ocean.free().resize_edges_under(ocean_pos)
    }

    /// Free canvas: no insert hints exist; dropping stays where the pointer is.
    pub fn render_insert_hint_between_workspaces<R: TethumRenderer>(
        &self,
        _renderer: &mut R,
        _push: &mut dyn FnMut(MonitorRenderElement<R>),
    ) {
    }

    /// Free canvas: islands are gone, so this renders nothing. Kept for callers
    /// that still sequence island rendering before free windows.
    pub fn render_workspaces<R: TethumRenderer>(
        &self,
        _ocean: &Ocean<W>,
        _ctx: RenderCtx<R>,
        _focus_ring: bool,
        _push: &mut dyn FnMut(MonitorRenderElement<R>),
    ) {
    }

    /// Free canvas: no workspace shadows exist without islands.
    pub fn render_workspace_shadows<R: TethumRenderer>(
        &self,
        _ocean: &Ocean<W>,
        _renderer: &mut R,
        _push: &mut dyn FnMut(MonitorRenderElement<R>),
    ) {
    }

    pub fn scale(&self) -> smithay::output::Scale {
        self.scale
    }

    pub fn view_size(&self) -> Size<f64, Logical> {
        self.view_size
    }

    pub fn transform(&self) -> smithay::utils::Transform {
        self.output.current_transform()
    }

    pub fn working_area(&self) -> Rectangle<f64, Logical> {
        self.working_area
    }

    pub fn layout_config(&self) -> Option<&tethum_config::LayoutPart> {
        self.layout_config.as_ref()
    }

    #[cfg(test)]
    pub(super) fn verify_invariants(&self, _ocean: &Ocean<W>) {
        let options =
            Options::clone(&self.base_options).with_merged_layout(self.layout_config.as_ref());
        assert_eq!(&*self.options, &options);
    }

    /// Makes a tile for a new window, configured from this camera's view.
    pub fn make_tile(&self, window: W, _transaction: Transaction) -> super::tile::Tile<W> {
        super::tile::Tile::new(
            window,
            self.view_size,
            self.scale.fractional_scale(),
            self.clock.clone(),
            self.options.clone(),
        )
    }
}

/// Where a span of length `len` starts when fitted into nested spans, given innermost first as
/// `(start, length)`.
///
/// It is centered in the innermost span. Too long for a span, it is centered in that one and
/// kept inside the next one out, so it grows over the margin between them before leaving the
/// outer span. The result is continuous in `len`: nothing jumps as a window grows or shrinks.
pub(super) fn fit_in_nested<const N: usize>(spans: [(f64, f64); N], len: f64) -> f64 {
    let center = |(start, span): (f64, f64)| start + (span - len) / 2.;

    let mut pos = spans.first().copied().map_or(0., center);
    for span in spans {
        pos = if len <= span.1 {
            pos.clamp(span.0, span.0 + span.1 - len)
        } else {
            center(span)
        };
    }
    pos
}

/// Where a span of length `len` starting at `pos` has to start to be inside nested spans, given
/// innermost first as `(start, length)`, moving it as little as possible.
///
/// It goes inside the innermost span it fits in. Longer than all of them, it is kept covering
/// the outermost one.
pub(super) fn reveal_in_nested<const N: usize>(spans: [(f64, f64); N], len: f64, pos: f64) -> f64 {
    for (start, span) in spans {
        if len <= span {
            return pos.clamp(start, start + span - len);
        }
    }

    match spans.last() {
        Some(&(start, span)) => pos.clamp(start + span - len, start),
        None => pos,
    }
}
