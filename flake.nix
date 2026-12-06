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
              # The Linux build sandbox has no system CA bundle, and the
              # tests' reqwest clients refuse to start without one.
              SSL_CERT_FILE = "${pkgs.cacert}/etc/ssl/certs/ca-bundle.crt";
              meta.mainProgram = "author-tracker";
            };
          };

          packages = {
            default = self'.packages.author-tracker;
          }
          // lib.optionalAttrs pkgs.stdenv.isLinux {
            # OCI image for this system's architecture. CI builds it on an amd64
            # and an arm64 runner and joins the two into one multi-arch tag.
            docker = pkgs.dockerTools.buildLayeredImage {
              name = "author-tracker";
              tag = "latest";
              # rustls-platform-verifier reads the system CA bundle.
              contents = [ pkgs.cacert ];
              config = {
                Entrypoint = [ (lib.getExe self'.packages.author-tracker) ];
                Env = [
                  "BIND_ADDR=0.0.0.0:3000"
                  "SSL_CERT_FILE=${pkgs.cacert}/etc/ssl/certs/ca-bundle.crt"
                ];
                ExposedPorts."3000/tcp" = { };
                User = "65534:65534";
              };
            };
          };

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
