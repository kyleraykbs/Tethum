# Module Architecture

## Rust workspace (renamed from niri)
- `europa` (root crate): compositor core — src/{layout,render_helpers,handlers,backend,ui,...}; entry src/main.rs, state in src/europa.rs
- `europa-config`: KDL config parsing (knuffel), binds.rs = keybind schema (also parsed by Nix)
- `europa-ipc`: IPC protocol + `europa msg`/`europa validate` CLI
- `europa-visual-tests`: GTK-based render tests (dev only)

## Nix (merged from sodiboo/niri-flake)
- `flake.nix`: builds europa from THIS source; xwayland-satellite from upstream inputs; outputs lib/checks/devShells/packages/apps/overlays/homeModules/nixosModules
- `settings.nix`: programs.europa.settings -> KDL config module (the big one, ~3.3k lines)
- `kdl.nix`: Nix KDL DSL; `generate-docs.nix`/`generate-html-docs.nix`: docs.md generator
- `parse-binds.nix` + `memo-binds.nix`: binds.rs -> doc/magic-leaf list (memoized, slow to eval)
- `stylix.nix`: stylix.targets.europa; `shell.nix`+`justfile`+post-commit: docs regen workflow (devShells.maintenance)

## Resources
- resources/europa{.desktop,.service,-session,-shutdown.target,-portals.conf}: session/systemd/portal glue; XDG_CURRENT_DESKTOP=europa; config at ~/.config/europa/config.kdl

## Ocean (free canvas, 2026-10-18; supersedes the island model below)
- `src/layout/ocean.rs`: `Ocean<W>` owns only `FreeSpace<W>`; `Camera { pan, zoom }` is the
  per-output viewport. No islands, workspaces, columns, strips, placements, or view orders.
- `Layout.ocean` is the single window store. `Monitor` is output + scale + view size + camera +
  overview progress + options. `MonitorSet::NoOutputs` is an empty marker.
- Every window opens free at an ocean position from its rules, relative to the target
  camera's view. `toggle-window-free`/`floating` keep size (clamped by rule min/max);
  unfullscreen/unmaximize with no remembered size asks 0 × 0.
- Cameras: pan/zoom/reset per output; Mod+middle drag pans, wheel zooms. Render, hit-test,
  resize edges, snap guides and focus are all camera transforms over the free ocean.
- Strip machinery (`scrolling.rs`, `workspace.rs`, `floating.rs`, island gestures/actions)
  is compiled but unreachable; marked `allow(dead_code)` for later deletion.

## Ocean (P1-P8 islands; historical)
- Islands were shared ocean objects (`Island { origin, workspace }`) with per-monitor view
  orders; superseded by the free canvas above.
- Camera follow (superseded 2026-11-25): the lock is per camera, `Monitor.follow`. `update_follow`
  re-centers every locked camera each refresh; only a pan/zoom/reset of that monitor or the
  toggle releases it. A camera locked onto a fullscreen window hides the top layer on its output:
  not drawn, no pointer input, window layer focused first (`Layout::render_above_top_layer`).
  The locked window sits centered in the working area minus `gaps` + `struts`, growing into
  that padding, then behind the bar, as it gets bigger (`Monitor::follow_origin`).
- Ties (`src/layout/ties.rs`, `Layout.ties`): pairs of free windows joined by a spring, arranged
  by a small physics simulation stepped in `advance_animations`; `toggle-window-tie` picks them
  through `input/tie_grab.rs`, and `Europa::tie_line_elements` draws them with
  `render_helpers/line.rs`.
- Fullscreen and maximized free windows stay that way through a drag; the restore position is
  kept as an offset from the spot they went fullscreen/maximized at
  (`FreeSpace.fullscreen_restore`).
