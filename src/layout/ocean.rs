//! The ocean: europa's infinite 2D plane that all windows live on.
//!
//! Windows group into **islands** (niri's column-strip tiling, anchored at an
//! origin) or float as free windows. Outputs are **cameras** viewing a
//! rectangle of the ocean; no window belongs to an output.

use smithay::utils::{Logical, Point, Size};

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

/// Global storage for all islands.
///
/// Monitors hold only [`WorkspaceId`] stacks into this storage; the islands
/// themselves are camera-independent. Lookup is a linear scan, which is fine
/// at realistic island counts (tens, not thousands).
#[derive(Debug)]
pub struct Ocean<W: LayoutElement> {
    islands: Vec<Island<W>>,
    /// Windows placed at ocean coordinates, outside any island.
    free: FreeSpace<W>,
}

impl<W: LayoutElement> Default for Ocean<W> {
    fn default() -> Self {
        Self {
            islands: Vec::new(),
            free: FreeSpace::default(),
        }
    }
}

impl<W: LayoutElement> Ocean<W> {
    pub fn new() -> Self {
        Self::default()
    }

    /// Windows placed at ocean coordinates, outside any island.
    pub fn free(&self) -> &FreeSpace<W> {
        &self.free
    }

    pub fn free_mut(&mut self) -> &mut FreeSpace<W> {
        &mut self.free
    }

    /// Stores an island, returning its id.
    pub fn insert(&mut self, island: Island<W>) -> WorkspaceId {
        let id = island.id();
        self.islands.push(island);
        id
    }

    pub fn insert_all(&mut self, islands: impl IntoIterator<Item = Island<W>>) {
        self.islands.extend(islands);
    }

    pub fn island(&self, id: WorkspaceId) -> Option<&Island<W>> {
        self.islands.iter().find(|island| island.id() == id)
    }

    pub fn island_mut(&mut self, id: WorkspaceId) -> Option<&mut Island<W>> {
        self.islands.iter_mut().find(|island| island.id() == id)
    }

    pub fn workspace(&self, id: WorkspaceId) -> Option<&Workspace<W>> {
        self.island(id).map(|island| &island.workspace)
    }

    pub fn workspace_mut(&mut self, id: WorkspaceId) -> Option<&mut Workspace<W>> {
        self.island_mut(id).map(|island| &mut island.workspace)
    }

    /// Moves an island to an ocean-absolute position.
    pub fn move_island(&mut self, id: WorkspaceId, origin: Point<f64, Logical>) -> bool {
        let Some(island) = self.island_mut(id) else {
            return false;
        };

        island.origin = origin;
        true
    }

    /// Removes an island, returning it.
    pub fn remove(&mut self, id: WorkspaceId) -> Option<Island<W>> {
        let idx = self.islands.iter().position(|island| island.id() == id)?;
        Some(self.islands.remove(idx))
    }

    pub fn iter(&self) -> impl DoubleEndedIterator<Item = &Island<W>> {
        self.islands.iter()
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut Island<W>> {
        self.islands.iter_mut()
    }

    pub fn is_empty(&self) -> bool {
        self.islands.is_empty()
    }

    pub fn len(&self) -> usize {
        self.islands.len()
    }
}
