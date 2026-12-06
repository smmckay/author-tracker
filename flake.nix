{
  description = "Author Tracker: a small personal web app on top of Hardcover";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    flake-parts.url = "github:hercules-ci/flake-parts";
    rust-flake.url = "github:juspay/rust-flake";
    rust-flake.inputs.nixpkgs.follows = "nixpkgs";
  };

  outputs =
    inputs:
    inputs.flake-parts.lib.mkFlake { inherit inputs; } {
      imports = [
        inputs.rust-flake.flakeModules.default
        inputs.rust-flake.flakeModules.nixpkgs
      ];
      systems = [
        "x86_64-linux"
        "aarch64-linux"
        "aarch64-darwin"
      ];

      flake.nixosModules.default = import ./nix/module.nix { inherit (inputs) self; };

      perSystem =
        {
          config,
          self',
          pkgs,
          lib,
          ...
        }:
        {
          rust-project = {
            # crane's default filter keeps only Cargo/Rust sources; views.rs
            # include_str!s the files under static/.
            src = lib.cleanSourceWith {
              src = inputs.self;
              filter =
                path: type:
                (lib.hasInfix "/static" path) || (config.rust-project.crane-lib.filterCargoSources path type);
            };

            crates.author-tracker.crane.args = {
              # The integration tests bind 127.0.0.1 for the app and the mock Hardcover API.
              __darwinAllowLocalNetworking = true;
              meta.mainProgram = "author-tracker";
            };
          };

          packages.default = self'.packages.author-tracker;

          # `nix run` loads ./.env (or $ENV_FILE) at run time, so the token never
          # enters the Nix store. Variables already set in the environment win.
          apps.default = {
            type = "app";
            program = lib.getExe (
              pkgs.writeShellApplication {
                name = "author-tracker-dotenv";
                text = ''
                  env_file="''${ENV_FILE:-.env}"
                  if [ -f "$env_file" ]; then
                    saved="$(export -p)"
                    set -a
                    # shellcheck disable=SC1090
                    . "$env_file"
                    set +a
                    eval "$saved"
                  fi
                  exec ${lib.getExe self'.packages.author-tracker} "$@"
                '';
              }
            );
          };

          devShells.default = pkgs.mkShell {
            inputsFrom = [ self'.devShells.rust ];
            shellHook = ''
              if [ -f .env ]; then
                set -a
                . ./.env
                set +a
              fi
            '';
          };

          formatter = pkgs.nixfmt-rfc-style;
        };
    };
}
