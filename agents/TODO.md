# TODO

## 1. Ocean layout: islands + free windows
Spec (locked): snap-don't-block placement; drag-to-attach; new windows spawn into the
focused island; spatial-nearest focus; nearest-neighbor sampling for zoom.

### P1 — Ocean container + cameras. DONE (6d6e1c1)
### P2 — Pan. DONE (575edc8)
### P2b — Island columns + cross-camera visibility. DONE
- [x] Column per monitor (monitor order; view width + island gap)
- [x] `foreign_island_placements` + chained/culled rendering of other monitors' islands
- [x] Test: both cameras can view the same island (pan lands it at the view origin)
- [ ] Deferred: cross-camera input (hit-test/insert hints are per-monitor), scale mixing, columns
      from the global-space arrangement

### P3 — Free windows + spawn + snap. NEXT
- [ ] Free windows live at ocean coordinates (not in an island), movable with the camera
- [ ] Snap-don't-block: dropping near an island edge attaches it to the island
- [ ] New windows spawn into the focused island (default), free placement as the escape hatch

### P4 — Drag attach/detach
### P5 — Spatial focus (nearest island/window; owns cross-camera input)
### P6 — Zoom (GL_NEAREST sampling; clients never see zoom)

## 2. Flake/nix
- [ ] install docs regen hooks once CLI work settles
