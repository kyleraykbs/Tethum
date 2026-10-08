# TODO

## 1. Ocean layout: islands + free windows
Spec (locked): snap-don't-block placement; drag-to-attach; new windows spawn into the
focused island; spatial-nearest focus; nearest-neighbor sampling for zoom.

### P1 — Ocean container + cameras. DONE (6d6e1c1)
### P2 — Pan. DONE (575edc8)
### P2b — Island columns + cross-camera visibility. DONE (4ed884d)
### P3 — Free windows + spawn + snap. DONE
- [x] `Ocean.free` (FreeSpace): ocean-absolute windows, a peer of islands
- [x] Detach/attach: `toggle-window-free` keeps the window in place; drop over an island attaches it
- [x] Drag in ocean coordinates with edge snapping (16px); overlap never blocked
- [x] Rendering through every camera that sees them; focus, close, IPC, refresh paths wired
- [x] Spawn default unchanged: new windows go into the focused island
- [ ] Deferred: resizing free windows, free-window close animation, rule-driven free placement

### P4 — Drag attach/detach, refined. NEXT
- [ ] Detach by dragging a window out of an island's strip (currently only toggle-window-free)
- [ ] Drop-attach: insert at the column under the pointer (currently nearest column of the drop point)
- [ ] Resize free windows (edge drags) + snap guides while dragging

### P5 — Spatial focus (nearest island/window; owns cross-camera input)
### P6 — Zoom (GL_NEAREST sampling; clients never see zoom)

## 2. Flake/nix
- [ ] install docs regen hooks once CLI work settles
