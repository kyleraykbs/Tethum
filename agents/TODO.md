# TODO

## 1. Ocean layout: islands + free windows
Spec:
- Island: windows attached edge-to-edge; tiling INSIDE an island = niri column-strip
  (Workspace reused unchanged); island has ocean-absolute origin.
- Free window: raw ocean coordinate (not yet implemented).
- Ocean: global island storage; replaces per-monitor workspace ownership.
- Output = camera (pan + zoom) over the ocean.

Decisions (locked): snap-don't-block placement; drag-to-attach; new windows spawn into
focused island; spatial-nearest focus; nearest-neighbor texture sampling for zoom.

### P1 — Ocean container + cameras. DONE
- [x] ocean.rs: Island { origin, workspace }, Ocean storage, Camera
- [x] Layout.ocean field; Monitor.island_ids stack; NoOutputs { island_ids }
- [x] Threaded &mut Ocean through monitor methods; 83 call sites migrated
- [x] cargo check --workspace --all-targets clean; 205+19 tests pass

### P2 — Pan (camera freedom). NEXT
- [ ] scrolling.rs retarget: scroll gestures pan `camera.origin` instead of moving the strip
- [ ] render_for_output applies inverse camera transform (islands at origin 0 today => identity)
- [ ] two cameras over the same region become possible

### P3 — Free windows + spawn + snap
- [ ] FreeWindow at ocean coords; move path
- [ ] spawn into focused island (default), free placement as explicit gesture
- [ ] snap engine: dragged rect vs nearby edges, align with gap, no blocking

### P4 — Drag attach/detach
- [ ] drag free window over island -> insert hint fires, slots into strip
- [ ] drag out of strip -> detach to free; keybind twins

### P5 — Spatial focus
- [ ] directional focus = nearest window in direction cone over whole ocean

### P6 — Zoom
- [ ] camera.zoom continuous; GL_NEAREST window sampling (per DECISIONS)
- [ ] clients never see zoom (no scale renegotiation)

## 2. Flake/nix
- [ ] install docs regen hooks (`just hook` in devShells.maintenance) once CLI work settles
