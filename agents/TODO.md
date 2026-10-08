# TODO

## 1. Ocean layout: islands + free windows
Spec (locked): snap-don't-block placement; drag-to-attach; new windows spawn into the
focused island; spatial-nearest focus; nearest-neighbor sampling for zoom.

### P1 — Ocean container + cameras. DONE (6d6e1c1)
### P2 — Pan. DONE
- [x] Camera { pan, zoom }; pan applied in workspaces_render_geo (all consumers inherit)
- [x] pan-camera-{left,right,up,down} + reset-camera actions (IPC + config + keybinds)
- [x] Verified live: nested instance, 2x pan-right + pan-down shifted the island, revealing ocean

### P2b — Islands at distinct ocean columns; cross-camera visibility. NEXT
- [ ] Give each monitor's island stack a column (x offset) so islands don't overlap on the ocean
- [ ] Render every island intersecting the camera rect (not just the monitor's own stack),
      so two cameras can view the same island
- [ ] Camera home = its own column; pan becomes an absolute ocean position

### P3 — Free windows + spawn + snap
### P4 — Drag attach/detach
### P5 — Spatial focus
### P6 — Zoom (GL_NEAREST sampling; clients never see zoom)

## 2. Flake/nix
- [ ] install docs regen hooks once CLI work settles
