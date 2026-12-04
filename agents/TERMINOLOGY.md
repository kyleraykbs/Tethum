# Terminology

- tethum → the compositor itself (renamed from niri; fork of niri-wm/niri)
- tethum-config / tethum-ipc / tethum-visual-tests → Rust workspace crates (were niri-*)
- niri → ONLY in preserved upstream URLs (github.com/niri-wm, niri-wm.github.io, matrix room, copr, niri-flake links); never a current-code reference
- ocean → 2D infinite plane where windows live (design concept, see DECISIONS.md)
- camera → a monitor's viewport rectangle over the ocean (per-output pan + zoom)
- soft zoom → plain bilinear; still rejected. Magnified cameras use sharp bilinear (integer prescale + bilinear), see DECISIONS 2026-10-28; nearest is no longer used when zooming
- island column → the x band a monitor's island stack occupies on the ocean; stacks sit side by side in monitor order
- placement (IslandPlacement) → an island as seen by a camera: home-relative position + size, for islands the viewing output does not own
- foreign island → an island owned by another monitor, drawn through this camera (cross-camera visibility)
- free window → a window placed at ocean coordinates, outside any island (Ocean.free / FreeSpace)
- free drag → dragging a free window in place (Layout.free_drag); no insert machinery involved
- spatial focus → directional focus computed from ocean geometry (gap along + 2×gap across), covering islands, free windows and monitors
- camera reveal → minimal camera pan that brings a focused window inside the view
- camera zoom → output pixels per ocean unit, composed with the overview zoom about the view centre (0.1..16)
- snap guide → 1px line drawn at the ocean coordinate a dragged free window aligned to
- drag edge-pan → camera panning while a drag pushes into the view's outer 32px band
