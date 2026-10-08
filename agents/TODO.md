# TODO

## 1. Ocean layout: islands + free windows (spec: 2026-10-07)
Model:
- **Island**: windows attached edge-to-edge; tiling INSIDE an island = existing niri
  column-strip algorithm (reuse Workspace/Column code unchanged); island has an origin
  on the ocean.
- **Free window**: raw ocean coordinate, no strip membership.
- **Ocean**: container of islands + free windows; replaces niri's MonitorSet.
- **Output** = camera (pan + zoom) over the ocean; no window belongs to an output.
  This kills the output<->window binding (monitor_for_output, active_output,
  Monitor-owned scroll) — that is the core refactor.

Open decisions (see DECISIONS/ask):
- [ ] Overlap/collision policy between islands and free windows
- [ ] Attach/detach gesture
- [ ] New-window default placement
- [ ] Cross-island focus navigation

Phases:
- [ ] Ocean container + island wrapping existing tiling; outputs become cameras (pan)
- [ ] Free windows: placement, drag, render path
- [ ] Attach/detach gesture (per decision)
- [ ] Spatial focus across the whole ocean
- [ ] Zoom: GL_NEAREST sampling (per DECISIONS); settle-scale renegotiation later
- [ ] Screencasts as draggable ocean boxes (stretch)

## 2. Flake/nix
- [ ] docs.md regeneration wired into post-commit (files copied; hook not installed — `just hook` in devShells.maintenance)
