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

## Ocean (P1, 2026-10-07)
- `src/layout/ocean.rs`: `Island { origin, workspace }`, `Ocean<W>` (owns all islands,
  lookup by island id = workspace id), `Camera { origin, zoom }` (identity in P1).
- `Layout.ocean` is the single island owner. `Monitor.island_ids` and
  `MonitorSet::NoOutputs { island_ids }` are stacks of ids.
- Monitor methods that touch island content take `ocean: &Ocean` / `&mut Ocean`;
  Layout exposes `ocean()`, `monitor_and_ocean_mut()`, `monitors_and_ocean_mut()`.
- `workspace_geos_with_ids()` yields (IslandId, geometry) because `&mut`-returning
  iterators derived from a captured `&mut Ocean` are rejected by borrowck.
