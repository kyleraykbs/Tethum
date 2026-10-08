# TODO

## 1. Ocean layout: islands + free windows
Spec (locked): snap-don't-block placement; drag-to-attach; new windows spawn into the
focused island; spatial-nearest focus; nearest-neighbor sampling for zoom.

### P1 — Ocean container + cameras. DONE (6d6e1c1)
### P2 — Pan. DONE (575edc8)
### P2b — Island columns + cross-camera visibility. DONE (4ed884d)
### P3 — Free windows + spawn + snap. DONE (0a6cae4)
### P5 — Spatial focus + cross-camera input. DONE
- [x] Directional focus from ocean geometry over islands, free windows and monitors alike
- [x] "or first/last" wraps to the global extreme; "or monitor" keeps the output switch as fallback
- [x] Camera follows focus: minimal pan to reveal a window outside the view
- [x] Hit-testing in paint order (free, foreign islands, own islands); foreign windows clickable
- [ ] Deferred: spatial focus between outputs by direction, resize edges for free/foreign windows

### P4 — Drag attach/detach, refined. NEXT
- [ ] Detach by dragging a window out of an island's strip (currently only toggle-window-free)
- [ ] Drop-attach: insert at the column under the pointer (currently nearest column of the drop point)
- [ ] Resize free windows (edge drags) + snap guides while dragging

### P6 — Zoom (GL_NEAREST sampling; clients never see zoom)

## 2. Flake/nix
- [ ] install docs regen hooks once CLI work settles
