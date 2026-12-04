# This flake file is community maintained
{
  description = "Tethum: A scrollable-tiling Wayland compositor.";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";

    xwayland-satellite-stable.url = "github:Supreeeme/xwayland-satellite/v0.7";
    xwayland-satellite-unstable.url = "github:Supreeeme/xwayland-satellite";

    # they do all have flakes, but we specifically want just the Rust sources and no flakes.
    xwayland-satellite-stable.flake = false;
    xwayland-satellite-unstable.flake = false;
  };

  outputs =
    inputs@{
      self,
      nixpkgs,
      ...
    }:
    let
      call = nixpkgs.lib.flip import {
        inherit inputs;
        inherit (nixpkgs) lib;
        inherit kdl docs html-docs binds settings;
      };

      kdl = call ./kdl.nix;
      binds = call ./parse-binds.nix;
      docs = call ./generate-docs.nix;
      html-docs = call ./generate-html-docs.nix;
      settings = call ./settings.nix;
      stylix-module = call ./stylix.nix;

      stable-revs = import ./refs.nix;

      date = {
        year = builtins.substring 0 4;
        month = builtins.substring 4 2;
        day = builtins.substring 6 2;
        hour = builtins.substring 8 2;
        minute = builtins.substring 10 2;
        second = builtins.substring 12 2;
      };

      fmt-date = raw: "${date.year raw}-${date.month raw}-${date.day raw}";
      fmt-time = raw: "${date.hour raw}:${date.minute raw}:${date.second raw}";

      version-string =
        src:
        if stable-revs ? ${src.rev} then
          "stable ${stable-revs.${src.rev}} (commit ${src.rev})"
        else
          "unstable ${fmt-date src.lastModifiedDate} (commit ${src.rev})";

      package-version =
        src:
        if stable-revs ? ${src.rev} then
          nixpkgs.lib.removePrefix "v" stable-revs.${src.rev}
        else
          "unstable-${fmt-date src.lastModifiedDate}-${src.shortRev}";

      revision = self.shortRev or self.dirtyShortRev or "unknown";

      tethum-package =
        {
          lib,
          cairo,
          dbus,
          libGL,
          libdisplay-info_0_3,
          libinput,
          gtk4,
          libadwaita,
          seatd,
          libxkbcommon,
          libgbm,
          pango,
          pipewire,
          pkg-config,
          rustPlatform,
          systemd,
          wayland,
          installShellFiles,
          withDbus ? true,
          withSystemd ? true,
          withScreencastSupport ? true,
          withDinit ? false,
        }:

        rustPlatform.buildRustPackage {
          pname = "tethum";
          version = revision;

          src = lib.fileset.toSource {
            root = ./.;
            fileset = lib.fileset.unions [
              ./tethum-config
              ./tethum-ipc
              ./tethum-portal-picker
              ./tethum-visual-tests
              ./resources
              ./src
              ./Cargo.toml
              ./Cargo.lock
              ./build.rs
            ];
          };

          postPatch = ''
            patchShebangs resources/tethum-session
            substituteInPlace resources/tethum.service \
              --replace-fail 'ExecStart=tethum' "ExecStart=$out/bin/tethum"
          '';

          cargoLock = {
            # NOTE: This is only used for Git dependencies
            allowBuiltinFetchGit = true;
            lockFile = ./Cargo.lock;
          };

          strictDeps = true;

          nativeBuildInputs = [
            rustPlatform.bindgenHook
            pkg-config
            installShellFiles
          ];

          buildInputs =
            [
              cairo
              dbus
              libGL
              libdisplay-info_0_3
              libinput
              seatd
              libxkbcommon
              libgbm
              pango
              wayland
            ]
            # The picker (see cargoBuildFlags below) is a GTK4/libadwaita app; the compositor
            # itself needs neither.
            ++ [
              libadwaita
              gtk4
            ]
            ++ lib.optional (withDbus || withScreencastSupport || withSystemd) dbus
            ++ lib.optional withScreencastSupport pipewire
            # Also includes libudev
            ++ lib.optional withSystemd systemd;

          buildFeatures =
            lib.optional withDbus "dbus"
            ++ lib.optional withDinit "dinit"
            ++ lib.optional withScreencastSupport "xdp-gnome-screencast"
            ++ lib.optional withSystemd "systemd";
          buildNoDefaultFeatures = true;

          # Also build the screencast picker (a workspace member, not a dependency of tethum);
          # tethum-visual-tests is left out, it is a GTK app that lives on its own.
          cargoBuildFlags = [ "-p" "tethum" "-p" "tethum-portal-picker" ];

          # ever since this commit:
          # https://github.com/niri-wm/niri/commit/771ea1e81557ffe7af9cbdbec161601575b64d81
          # tethum now runs an actual instance of the real compositor (with a mock backend) during tests
          # and thus creates a real socket file in the runtime dir.
          # this is fine for our build, we just need to make sure it has a directory to write to.
          preCheck = ''
            export XDG_RUNTIME_DIR="$(mktemp -d)"
          '';

          checkFlags = [
            # These tests require the ability to access a "valid EGL Display", but that won't work
            # inside the Nix sandbox
            "--skip=::egl"
          ];

          postInstall =
            ''
              installShellCompletion --cmd tethum \
                --bash <($out/bin/tethum completions bash) \
                --fish <($out/bin/tethum completions fish) \
                --nushell <($out/bin/tethum completions nushell) \
                --zsh <($out/bin/tethum completions zsh)

              install -Dm644 resources/tethum.desktop -t $out/share/wayland-sessions
              install -Dm644 resources/tethum-portals.conf -t $out/share/xdg-desktop-portal
              install -Dm644 resources/tethum.portal \
                -t $out/share/xdg-desktop-portal/portals
              # The build hook passes --target, so the binary lands under a triple directory.
              picker="$(find "''${CARGO_TARGET_DIR:-target}" -name tethum-portal-picker -type f | head -n1)"
              install -Dm755 "$picker" $out/bin/tethum-portal-picker
              install -Dm644 resources/org.freedesktop.impl.portal.desktop.tethum.service \
                -t $out/share/dbus-1/services
              substituteInPlace \
                $out/share/dbus-1/services/org.freedesktop.impl.portal.desktop.tethum.service \
                --replace-fail 'Exec=tethum-portal-picker' "Exec=$out/bin/tethum-portal-picker"
            ''
            + lib.optionalString withSystemd ''
              install -Dm755 resources/tethum-session $out/bin/tethum-session
              install -Dm644 resources/tethum{.service,-session.target,-shutdown.target} -t $out/lib/systemd/user
            '';

          env = {
            # Force linking with libEGL and libwayland-client so they end up in RPATH and
            # can be discovered by `dlopen()`
            RUSTFLAGS = toString (
              map (arg: "-C link-arg=" + arg) [
                "-Wl,--push-state,--no-as-needed"
                "-lEGL"
                "-lwayland-client"
                "-Wl,--pop-state"
              ]
            );
            TETHUM_BUILD_COMMIT = revision;
          };

          passthru = {
            providedSessions = [ "tethum" ];
          };

          meta = {
            description = "Scrollable-tiling Wayland compositor";
            homepage = "https://github.com/niri-wm/niri";
            license = lib.licenses.gpl3Only;
            mainProgram = "tethum";
            platforms = lib.platforms.linux;
          };
        };

      make-xwayland-satellite =
        {
          src,
          patches ? [ ],
          rustPlatform,
          pkg-config,
          makeWrapper,
          xwayland,
          xcb-util-cursor,
          withSystemd ? true,
        }:
        rustPlatform.buildRustPackage {
          pname = "xwayland-satellite";
          version = package-version src;
          inherit src patches;
          cargoLock = {
            lockFile = "${src}/Cargo.lock";
            allowBuiltinFetchGit = true;
          };
          nativeBuildInputs = [
            pkg-config
            rustPlatform.bindgenHook
            makeWrapper
          ];

          buildInputs = [
            xcb-util-cursor
          ];

          buildNoDefaultFeatures = true;
          buildFeatures = nixpkgs.lib.optional withSystemd "systemd";

          # All tests require a display server to be running.
          doCheck = false;

          # https://github.com/Supreeeme/xwayland-satellite/blob/388d291e82ffbc73be18169d39470f340707edaa/src/lib.rs#L51
          # https://github.com/rustyhorde/vergen/blob/9374f497395238b68ec4c6b43f69c4a78a111121/vergen-gitcl/src/lib.rs#L232
          VERGEN_GIT_DESCRIBE = version-string src;

          postInstall = ''
            wrapProgram $out/bin/xwayland-satellite \
              --prefix PATH : "${nixpkgs.lib.makeBinPath [ xwayland ]}"
          ''
          + nixpkgs.lib.optionalString withSystemd ''
            install -Dm0644 resources/xwayland-satellite.service -t $out/lib/systemd/user
          '';

          postFixup =
            nixpkgs.lib.optionalString withSystemd ''
              substituteInPlace $out/lib/systemd/user/xwayland-satellite.service \
                --replace-fail /usr/local/bin $out/bin
            '';

          meta = {
            description = "Rootless Xwayland integration to any Wayland compositor implementing xdg_wm_base";
            homepage = "https://github.com/Supreeeme/xwayland-satellite";
            license = nixpkgs.lib.licenses.mpl20;
            mainProgram = "xwayland-satellite";
            platforms = nixpkgs.lib.platforms.linux;
          };
        };

      validated-config-for =
        pkgs: package: config:
        pkgs.runCommand "config.kdl"
          {
            inherit config;
            passAsFile = [ "config" ];
            buildInputs = [ package ];
          }
          ''
            tethum validate -c $configPath
            cp $configPath $out
          '';

      make-package-set = pkgs: {
        tethum = pkgs.callPackage tethum-package { };
        xwayland-satellite-stable = pkgs.callPackage make-xwayland-satellite {
          src = inputs.xwayland-satellite-stable;
        };
        xwayland-satellite-unstable = pkgs.callPackage make-xwayland-satellite {
          src = inputs.xwayland-satellite-unstable;
        };
      };

      cached-packages-for =
        system:
        nixpkgs.legacyPackages.${system}.runCommand "all-tethum-flake-packages" { } (
          ''
            mkdir $out
          ''
          + builtins.concatStringsSep "" (
            nixpkgs.lib.mapAttrsToList (name: package: ''
              ln -s ${package} $out/${name}
            '') (make-package-set nixpkgs.legacyPackages.${system})
          )
        );

      inherit (nixpkgs) lib;
      # Support all Linux systems that the nixpkgs flake exposes
      systems = lib.intersectLists lib.systems.flakeExposed lib.platforms.linux;

      forAllSystems = lib.genAttrs systems;
      nixpkgsFor = forAllSystems (system: nixpkgs.legacyPackages.${system});
    in
    {
      lib = {
        inherit kdl;
        internal = {
          inherit make-package-set validated-config-for;
          docs-markdown = docs.make-docs (settings.fake-docs { inherit fmt-date fmt-time; });
          docs-html = html-docs.make-docs (settings.type-with html-docs.settings-fmt);
          settings-module = settings.module;
          memo-binds = nixpkgs.lib.pipe (binds "${self}/tethum-config/src/binds.rs") [
            (map (bind: "  \"${bind.name}\""))
            (builtins.concatStringsSep "\n")
            (memo'd: ''
              # This is a generated file.
              # It caches the output of `parse-binds.nix` for tethum.
              # That script is slow and also now exceeds the default call depth limit.
              # So, we memoize it here. It doesn't change anyway.
              [
              ${memo'd}
              ]
            '')
          ];
        };
      };

      checks = forAllSystems (
        system:
        let
          test-nixos-for =
            nixpkgs': modules:
            (nixpkgs'.lib.nixosSystem {
              inherit system;
              modules = [
                {
                  # This doesn't need to be a bootable system. It just needs to build.
                  system.stateVersion = "23.11";
                  fileSystems."/".fsType = "ext4";
                  fileSystems."/".device = "/dev/sda1";
                  boot.loader.systemd-boot.enable = true;
                }
              ]
              ++ modules;
            }).config.system.build.toplevel;
        in
        {
          # We use the debug build here to save a bit of time
          inherit (self.packages.${system}) tethum-debug;

          empty-config-valid =
            let
              eval = nixpkgs.lib.evalModules {
                modules = [
                  settings.module
                  {
                    config.programs.tethum.settings = { };
                  }
                ];
              };
            in
            validated-config-for nixpkgsFor.${system} self.packages.${system}.tethum
              eval.config.programs.tethum.finalConfig;

          nixos-unstable = test-nixos-for nixpkgs [
            self.nixosModules.tethum
            {
              programs.tethum.enable = true;
            }
          ];

          cached-packages = cached-packages-for system;
        }
      );

      devShells = forAllSystems (
        system:
        let
          pkgs = nixpkgsFor.${system};
          rustfmt' = pkgs.rustfmt.override { asNightly = true; };
          inherit (self.packages.${system}) tethum;
        in
        {
          default = pkgs.mkShell {
            packages = builtins.attrValues {
              inherit (pkgs)
                rustc
                cargo
                clippy
                cargo-insta
                ;
              inherit rustfmt';
            };

            nativeBuildInputs = [
              pkgs.rustPlatform.bindgenHook
              pkgs.pkg-config
              pkgs.wrapGAppsHook4 # For `tethum-visual-tests`
            ];

            buildInputs = tethum.buildInputs ++ [
              pkgs.libadwaita # For `tethum-visual-tests`
            ];

            env = {
              # WARN: Do not overwrite this variable in your shell!
              # It is required for `dlopen()` to work on some libraries; see the comment
              # in the package expression
              #
              # This should only be set with `RUSTFLAGS="$RUSTFLAGS -C your-flags"`
              RUSTFLAGS = tethum.RUSTFLAGS;
            };
          };

          # For maintaining this flake: formatting, docs generation, git hooks.
          maintenance = import ./shell.nix {
            flake = self;
            inherit system;
          };
        }
      );

      formatter = forAllSystems (system: nixpkgsFor.${system}.nixfmt-rfc-style);

      packages = forAllSystems (
        system:
        let
          set = make-package-set nixpkgsFor.${system};
          inherit (set) tethum;
        in
        set
        // {
          # NOTE: This is for development purposes only
          #
          # It is primarily to help with quickly iterating on
          # changes made to the above expression - though it is
          # also not stripped in order to better debug tethum itself
          tethum-debug = tethum.overrideAttrs (
            newAttrs: oldAttrs: {
              pname = oldAttrs.pname + "-debug";

              cargoBuildType = "debug";
              cargoCheckType = newAttrs.cargoBuildType;

              dontStrip = true;
            }
          );

          default = tethum;
        }
      );

      apps = forAllSystems (
        system:
        (builtins.mapAttrs (name: package: {
          type = "app";
          program = nixpkgs.lib.getExe package;
        }) (make-package-set nixpkgsFor.${system}))
        // {
          default = self.apps.${system}.tethum;
        }
      );

      overlays = {
        default = self.overlays.tethum;
        tethum = final: _: make-package-set final;
      };

      homeModules = {
        config =
          {
            config,
            pkgs,
            ...
          }:
          let
            cfg = config.programs.tethum;
          in
          {
            imports = [
              settings.module
            ];

            options.programs.tethum = {
              package = nixpkgs.lib.mkOption {
                type = nixpkgs.lib.types.package;
                default = (make-package-set pkgs).tethum;
                description = "The tethum package to use.";
              };
            };

            config.lib.tethum = {
              actions = nixpkgs.lib.mergeAttrsList (
                map (name: {
                  ${name} = kdl.magic-leaf name;
                }) (import ./memo-binds.nix)
              );
            };

            config.xdg.configFile.tethum-config = {
              enable = cfg.finalConfig != null;
              target = "tethum/config.kdl";
              source = validated-config-for pkgs cfg.package cfg.finalConfig;
            };
          };

        stylix = stylix-module;

        tethum =
          {
            config,
            pkgs,
            ...
          }:
          let
            cfg = config.programs.tethum;
          in
          {
            imports = [
              self.homeModules.config
            ];
            options.programs.tethum = {
              enable = nixpkgs.lib.mkEnableOption "tethum";
            };

            config = nixpkgs.lib.mkIf cfg.enable {
              home.packages = [ cfg.package ];
              services.gnome-keyring.enable = true;
              xdg.portal = {
                enable = true;
                # Our own package provides the picker backend (screencast boxes); gnome's portal
                # stays around for the other interfaces it handles.
                extraPortals = [ cfg.package ]
                  ++ nixpkgs.lib.optional (
                    !cfg.package.cargoBuildNoDefaultFeatures
                    || nixpkgs.lib.elem "xdp-gnome-screencast" cfg.package.cargoBuildFeatures
                  ) pkgs.xdg-desktop-portal-gnome;
                configPackages = [ cfg.package ];
              };
            };
          };
      };

      nixosModules.tethum =
        {
          config,
          options,
          pkgs,
          ...
        }:
        let
          cfg = config.programs.tethum;
        in
        {
          options.programs.tethum = {
            enable = nixpkgs.lib.mkEnableOption "tethum";
            package = nixpkgs.lib.mkOption {
              type = nixpkgs.lib.types.package;
              default = (make-package-set pkgs).tethum;
              description = "The tethum package to use.";
            };
          };

          options.tethum-flake.cache.enable = nixpkgs.lib.mkEnableOption "the niri binary cache" // {
            default = true;
          };

          config = nixpkgs.lib.mkMerge [
            (nixpkgs.lib.mkIf config.tethum-flake.cache.enable {
              nix.settings = {
                substituters = [ "https://niri.cachix.org" ];
                trusted-public-keys = [ "niri.cachix.org-1:Wv0OmO7PsuocRKzfDoJ3mulSl7Z6oezYhGhR+3W2964=" ];
              };
            })
            (nixpkgs.lib.mkIf cfg.enable {
              environment.systemPackages = [
                pkgs.xdg-utils
                cfg.package
              ];
              xdg = {
                autostart.enable = nixpkgs.lib.mkDefault true;
                menus.enable = nixpkgs.lib.mkDefault true;
                mime.enable = nixpkgs.lib.mkDefault true;
                icons.enable = nixpkgs.lib.mkDefault true;
              };

              services.displayManager.sessionPackages = [ cfg.package ];
              hardware.graphics.enable = nixpkgs.lib.mkDefault true;

              xdg.portal = {
                enable = true;
                # Our own package provides the picker backend (screencast boxes); gnome's portal
                # stays around for the other interfaces it handles.
                extraPortals = [ cfg.package ]
                  ++ nixpkgs.lib.optional (
                    !cfg.package.cargoBuildNoDefaultFeatures
                    || nixpkgs.lib.elem "xdp-gnome-screencast" cfg.package.cargoBuildFeatures
                  ) pkgs.xdg-desktop-portal-gnome;
                configPackages = [ cfg.package ];
              };

              security.polkit.enable = true;
              services.gnome.gnome-keyring.enable = true;
              systemd.user.services.tethum-flake-polkit = {
                description = "PolicyKit Authentication Agent provided by tethum-flake";
                wantedBy = [ "tethum.service" ];
                after = [ "graphical-session.target" ];
                partOf = [ "graphical-session.target" ];
                serviceConfig = {
                  Type = "simple";
                  ExecStart = "${pkgs.kdePackages.polkit-kde-agent-1}/libexec/polkit-kde-authentication-agent-1";
                  Restart = "on-failure";
                  RestartSec = 1;
                  TimeoutStopSec = 10;
                };
              };

              security.pam.services.swaylock = { };
              programs.dconf.enable = nixpkgs.lib.mkDefault true;
              fonts.enableDefaultPackages = nixpkgs.lib.mkDefault true;
            })
            (nixpkgs.lib.optionalAttrs (options ? home-manager) {
              home-manager.sharedModules = [
                self.homeModules.config
                { programs.tethum.package = nixpkgs.lib.mkForce cfg.package; }
              ]
              ++ nixpkgs.lib.optionals (options ? stylix) [ self.homeModules.stylix ];
            })
          ];
        };
    };
}
