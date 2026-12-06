# NixOS module for Author Tracker. The flake exposes it as nixosModules.default.
{ self }:
{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.services.author-tracker;
  inherit (lib) mkOption types;
in
{
  options.services.author-tracker = {
    enable = lib.mkEnableOption "Author Tracker, a web app on top of Hardcover served on your tailnet";

    package = mkOption {
      type = types.package;
      default = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
      defaultText = lib.literalExpression "author-tracker.packages.\${system}.default";
      description = "The author-tracker package to run.";
    };

    hardcoverTokenFile = mkOption {
      type = types.nullOr types.str;
      default = null;
      example = "/run/secrets/hardcover-token";
      description = ''
        File holding your Hardcover API token, such as a sops-nix or agenix secret. It can stay
        readable only by root: systemd passes it to the service as a credential, so it never
        enters the Nix store or the service's environment. Required unless `environmentFile`
        sets `HARDCOVER_TOKEN`.
      '';
    };

    tailscaleAuthKeyFile = mkOption {
      type = types.nullOr types.str;
      default = null;
      example = "/run/secrets/tailscale-auth-key";
      description = ''
        File holding a Tailscale auth key, passed the same way as `hardcoverTokenFile`. Only
        needed until the node has joined the tailnet. Without one, approve the node at the login
        link in `journalctl -u author-tracker`.
      '';
    };

    environmentFile = mkOption {
      type = types.nullOr types.str;
      default = null;
      example = "/run/secrets/author-tracker.env";
      description = ''
        File of `NAME=value` lines loaded into the service's environment, as an alternative to the
        `*File` options above, for example to set `HARDCOVER_TOKEN` and `TS_AUTH_KEY` from one
        secret. Values set here are visible in the process's environment.
      '';
    };

    hostname = mkOption {
      type = types.str;
      default = "author-tracker";
      description = ''
        Machine name on the tailnet, and so the MagicDNS name the app is reached at. Sets
        `TS_HOSTNAME`.
      '';
    };

    port = mkOption {
      type = types.port;
      default = 80;
      description = ''
        Port the app listens on at its tailnet address. It opens no port on the host, so the
        firewall needs no change. Sets `PORT`.
      '';
    };

    controlUrl = mkOption {
      type = types.str;
      default = "https://controlplane.tailscale.com/";
      description = ''
        Tailscale control server. Change it only for a self-hosted one such as Headscale. Sets
        `TS_CONTROL_URL`.
      '';
    };

    catalogTtl = mkOption {
      type = types.ints.unsigned;
      default = 21600;
      description = ''
        Seconds each author's book list is cached. Sets `CATALOG_TTL_SECS`.
      '';
    };

    notForMeList = mkOption {
      type = types.str;
      default = "Not for me";
      description = ''
        Name of the private Hardcover list that holds Not-for-me books. Sets `NOT_FOR_ME_LIST`.
      '';
    };

    hardcoverBurst = mkOption {
      type = types.ints.positive;
      default = 10;
      description = ''
        Your Hardcover plan's burst limit (15 on Supporter). Sets `HARDCOVER_BURST`.
      '';
    };

    logFilter = mkOption {
      type = types.str;
      default = "author_tracker=info,tower_http=info";
      description = "Log filter, in tracing's EnvFilter syntax. Sets `RUST_LOG`.";
    };

    extraEnvironment = mkOption {
      type = types.attrsOf types.str;
      default = { };
      description = ''
        More environment variables for the service. These end up in the Nix store, so don't put
        secrets here: use `environmentFile`.
      '';
    };
  };

  config = lib.mkIf cfg.enable {
    assertions = [
      {
        assertion = cfg.hardcoverTokenFile != null || cfg.environmentFile != null;
        message = "services.author-tracker needs a Hardcover token: set hardcoverTokenFile.";
      }
    ];

    systemd.services.author-tracker = {
      description = "Author Tracker";
      wantedBy = [ "multi-user.target" ];
      wants = [ "network-online.target" ];
      after = [ "network-online.target" ];

      environment = {
        TS_STATE_FILE = "/var/lib/author-tracker/tailscale-state.json";
        TS_HOSTNAME = cfg.hostname;
        TS_CONTROL_URL = cfg.controlUrl;
        PORT = toString cfg.port;
        CATALOG_TTL_SECS = toString cfg.catalogTtl;
        NOT_FOR_ME_LIST = cfg.notForMeList;
        HARDCOVER_BURST = toString cfg.hardcoverBurst;
        RUST_LOG = cfg.logFilter;
      }
      # %d is the service's credentials directory.
      // lib.optionalAttrs (cfg.hardcoverTokenFile != null) {
        HARDCOVER_TOKEN_FILE = "%d/hardcover-token";
      }
      // lib.optionalAttrs (cfg.tailscaleAuthKeyFile != null) {
        TS_AUTH_KEY_FILE = "%d/tailscale-auth-key";
      }
      // cfg.extraEnvironment;

      serviceConfig = {
        ExecStart = lib.getExe cfg.package;
        EnvironmentFile = lib.mkIf (cfg.environmentFile != null) cfg.environmentFile;
        LoadCredential =
          lib.optional (cfg.hardcoverTokenFile != null) "hardcover-token:${cfg.hardcoverTokenFile}"
          ++ lib.optional (cfg.tailscaleAuthKeyFile != null) "tailscale-auth-key:${cfg.tailscaleAuthKeyFile}";
        Restart = "on-failure";
        RestartSec = 5;

        DynamicUser = true;
        StateDirectory = "author-tracker";
        StateDirectoryMode = "0700";
        UMask = "0077";

        # Hardening. The app only makes outbound connections: to Hardcover and to Tailscale's
        # control server, relays and peers. Its tailnet listener is in userspace.
        CapabilityBoundingSet = "";
        NoNewPrivileges = true;
        PrivateDevices = true;
        PrivateTmp = true;
        ProtectSystem = "strict";
        ProtectHome = true;
        ProtectClock = true;
        ProtectControlGroups = true;
        ProtectHostname = true;
        ProtectKernelLogs = true;
        ProtectKernelModules = true;
        ProtectKernelTunables = true;
        ProtectProc = "invisible";
        ProcSubset = "pid";
        RestrictAddressFamilies = [
          "AF_INET"
          "AF_INET6"
          "AF_UNIX"
          "AF_NETLINK"
        ];
        RestrictNamespaces = true;
        RestrictRealtime = true;
        RestrictSUIDSGID = true;
        LockPersonality = true;
        MemoryDenyWriteExecute = true;
        SystemCallArchitectures = "native";
        SystemCallFilter = [
          "@system-service"
          "~@privileged"
        ];
      };
    };
  };
}
