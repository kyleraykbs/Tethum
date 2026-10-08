# Decision Log

## [2026-10-07] Full rename niri -> europa
- Decision: complete sweep of identifiers, crates, binary, IPC socket, session/desktop files, config path (~/.config/europa), snapshots; upstream URLs preserved (niri-wm org, wiki, matrix, copr, niri-flake links)
- Why: user chose "Full rename" over partial options; get identity over with while tree is pristine
- Reversible: yes (git revert cbd96b9)

## [2026-10-07] Europa builds from its own source, not upstream inputs
- Decision: dropped niri-stable/niri-unstable/nixpkgs-stable inputs; packages = { europa (self), xwayland-satellite-stable, xwayland-satellite-unstable }; nixos-stable check removed
- Why: niri-flake packaged upstream niri from separate inputs; europa IS this repo. nixos-25.11 only ships libdisplay-info 0.2, europa needs 0.3 -> cannot build on stable nixpkgs at all (real constraint, not convenience)
- Reversible: yes

## [2026-10-07] Zoom rendering: nearest-neighbor, not smoothed
- Decision: when the ocean camera zoom is implemented, window textures sample with GL_NEAREST (sharp pixels); no bilinear/soft filtering
- Why: user explicitly rejected soft scaling ("pixels are pixels"); integer/nearest steps keep texels honest
- Reversible: yes (texture filter is a renderer knob)

## [2026-10-07] niri-flake merged inline, renamed europa-flake
- Decision: kdl.nix/settings.nix/docs modules/justfile/post-commit copied into repo root, namespaced as europa (programs.europa, overlays.europa, nixosModules.europa, homeModules.europa); cachix option kept but scoped to xwayland-satellite only
- Why: user asked to integrate niri-flake "directly into" the project, renamed to europa; cachix (niri.cachix.org) only caches upstream xwayland-satellite builds, europa builds from self
- Reversible: yes
