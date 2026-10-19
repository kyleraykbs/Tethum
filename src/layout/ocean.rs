//! The ocean: europa's infinite 2D plane that all windows live on.
//!
//! Windows group into **islands** (niri's column-strip tiling, anchored at an
//! origin) or float as free windows. Outputs are **cameras** viewing a
//! rectangle of the ocean; no window belongs to an output.

use smithay::utils::{Logical, Point, Size, Rectangle};

use super::free::FreeSpace;
use super::workspace::{Workspace, WorkspaceId};
use super::LayoutElement;

/// Islands are identified by their workspace's id (1:1).
pub type IslandId = WorkspaceId;

/// A group of windows tiled together with the niri column-strip algorithm.
///
/// The island wraps a [`Workspace`] (the strip machinery, unmodified) and
/// anchors it at an ocean-absolute `origin`. Coordinates inside `workspace`
/// remain island-local; ocean-absolute = `origin + island-local`.
///
/// Islands are identified by their workspace's id: the two are 1:1.
#[derive(Debug)]
pub struct Island<W: LayoutElement> {
    /// Ocean-absolute position of the island's local `(0, 0)`.
    pub origin: Point<f64, Logical>,
    /// The tiling strip itself.
    pub workspace: Workspace<W>,
}

impl<W: LayoutElement> Island<W> {
    pub fn new(workspace: Workspace<W>) -> Self {
        Self {
            origin: Point::from((0.0, 0.0)),
            workspace,
        }
    }

    pub fn id(&self) -> WorkspaceId {
        self.workspace.id()
    }
}

/// Lowest camera zoom: how far out a camera can pull.
pub const MIN_ZOOM: f64 = 0.1;

/// Highest camera zoom: how far in a camera can push.
pub const MAX_ZOOM: f64 = 16.;

/// A camera viewing the ocean through an output.
///
/// This is the *viewport* over the ocean. `pan` is the offset of the view
/// from its home position (the active island's stack slot), in logical ocean
/// units; `zoom` is output pixels per ocean logical unit.
///
/// At `pan == 0, zoom == 1` the view is identical to niri's un-panned view —
/// i.e. the camera transform is the identity.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Camera {
    /// Offset of the view from the home (active island) position.
    pub pan: Point<f64, Logical>,
    /// Zoom level: output pixels per ocean logical unit.
    pub zoom: f64,
}

impl Default for Camera {
    fn default() -> Self {
        Self {
            pan: Point::from((0.0, 0.0)),
            zoom: 1.0,
        }
    }
}

impl Camera {
    /// Maps a home-relative (view) position to an output-local position.
    pub fn view_to_output(&self, pos: Point<f64, Logical>) -> Point<f64, Logical> {
        let rel = pos - self.pan;
        Point::from((rel.x * self.zoom, rel.y * self.zoom))
    }

    /// Maps an output-local position back to a home-relative (view) position.
    pub fn output_to_view(&self, pos: Point<f64, Logical>) -> Point<f64, Logical> {
        Point::from((
            pos.x / self.zoom + self.pan.x,
            pos.y / self.zoom + self.pan.y,
        ))
    }

    /// Pans the view by the given delta.
    pub fn pan_by(&mut self, delta: Point<f64, Logical>) {
        self.pan += delta;
    }

    /// Zooms the view by a factor, clamped to sane limits.
    pub fn zoom_by(&mut self, factor: f64) {
        self.zoom = (self.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
    }
}

/// An island as seen by a camera, for islands the camera's output does not own.
///
/// Positions are *home-relative*: relative to the viewing camera's home (its active
/// island's stack slot), so they are in the same coordinate space that the viewing
/// monitor's own geometry functions produce, before that camera's pan and zoom.
///
/// A monitor's own islands are not exposed this way: its own geometry functions stay
/// authoritative for them, which keeps niri's pixel-exact rounding on the common path.
/// These placements carry *other* monitors' islands, which is what lets two cameras view
/// the same island.
#[derive(Debug)]
pub struct IslandPlacement<'a, W: LayoutElement> {
    pub id: IslandId,
    pub workspace: &'a Workspace<W>,
    /// Top-left of the island relative to the viewing camera's home.
    pub home_rel: Point<f64, Logical>,
    /// Island size at rest (zoom 1).
    pub size: Size<f64, Logical>,
}

/// Free-canvas ocean storage.
///
/// Every window is a free window at an ocean-absolute position. There are no islands,
/// workspaces, columns, strips, placements, or monitor-owned stacks in this revision.
/// A compositor-drawn box for an active screencast: a fixed ocean capture placed on the ocean.
///
/// The *capture* is [`Self::region`], frozen when the box is created; the stream always shows
/// that region. [`Self::rect`] is where and how big the box sits on the ocean — dragging and
/// resizing it only move/scale the picture, never change what is captured.
#[derive(Debug, Clone, PartialEq)]
pub struct CastBox {
    pub stream_id: u64,
    /// Title shown above the box ("screencast N").
    pub title: String,
    /// The captured ocean rectangle, frozen at creation.
    pub region: Rectangle<f64, Logical>,
    /// Ocean-absolute box rectangle: where the capture is displayed.
    pub rect: Rectangle<f64, Logical>,
    /// Stream pixels per ocean unit, frozen when the box is created.
    ///
    /// The box is its own camera: dragging or resizing it changes `rect`, while this zoom keeps
    /// the feed stable no matter what any monitor camera does.
    pub zoom: f64,
}

impl CastBox {
    /// Smallest allowed viewport side.
    pub const MIN_SIDE: f64 = 64.;

    /// Uniform scale that maps the capture into the box, filling it (cover).
    pub fn cover_scale(&self) -> f64 {
        (self.rect.size.w / self.region.size.w)
            .max(self.rect.size.h / self.region.size.h)
    }

    /// Offset that centers the covered capture inside the box, in ocean units.
    pub fn cover_offset(&self) -> Point<f64, Logical> {
        let scaled = self.region.size.upscale(self.cover_scale());
        Point::from((
            (self.rect.size.w - scaled.w) / 2.,
            (self.rect.size.h - scaled.h) / 2.,
        ))
    }

    /// A viewport moved by `delta` ocean units.
    pub fn moved_rect(
        rect: Rectangle<f64, Logical>,
        delta: Point<f64, Logical>,
    ) -> Rectangle<f64, Logical> {
        Rectangle::new(rect.loc + delta, rect.size)
    }

    /// A viewport resized from its bottom-right corner by `delta` ocean units, clamped to
    /// [`Self::MIN_SIDE`].
    pub fn resized_rect(
        rect: Rectangle<f64, Logical>,
        delta: Point<f64, Logical>,
    ) -> Rectangle<f64, Logical> {
        let size = Size::from((
            (rect.size.w + delta.x).max(Self::MIN_SIDE),
            (rect.size.h + delta.y).max(Self::MIN_SIDE),
        ));
        Rectangle::new(rect.loc, size)
    }
}

#[derive(Debug)]
pub struct Ocean<W: LayoutElement> {
    free: FreeSpace<W>,
    casts: Vec<CastBox>,
}

impl<W: LayoutElement> Default for Ocean<W> {
    fn default() -> Self {
        Self {
            free: FreeSpace::default(),
            casts: Vec::new(),
        }
    }
}

impl<W: LayoutElement> Ocean<W> {
    pub fn new() -> Self {
        Self::default()
    }

    /// Every window in the ocean.
    pub fn free(&self) -> &FreeSpace<W> {
        &self.free
    }

    pub fn free_mut(&mut self) -> &mut FreeSpace<W> {
        &mut self.free
    }

    /// Every screencast box, in creation order.
    pub fn casts(&self) -> &[CastBox] {
        &self.casts
    }

    /// The box of one cast stream.
    pub fn cast(&self, stream_id: u64) -> Option<&CastBox> {
        self.casts.iter().find(|c| c.stream_id == stream_id)
    }

    /// Creates the box for a cast, or keeps the existing one (on re-announce).
    ///
    /// `seeded` is the viewport used the first time: the target's camera view or window rect.
    pub fn upsert_cast(
        &mut self,
        stream_id: u64,
        title: String,
        seeded: Rectangle<f64, Logical>,
        zoom: f64,
    ) {
        if self.cast(stream_id).is_some() {
            return;
        }

        self.casts.push(CastBox {
            stream_id,
            title,
            region: seeded,
            rect: seeded,
            zoom,
        });
    }

    /// Replaces a box's viewport (drag/resize), keeping its title.
    pub fn set_cast_rect(&mut self, stream_id: u64, rect: Rectangle<f64, Logical>) -> bool {
        let Some(cast) = self.casts.iter_mut().find(|c| c.stream_id == stream_id) else {
            return false;
        };
        cast.rect = rect;
        true
    }

    /// Drops the box of a stopped cast.
    pub fn remove_cast(&mut self, stream_id: u64) {
        self.casts.retain(|c| c.stream_id != stream_id);
    }
}
