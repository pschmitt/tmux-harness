# What the NixOS and the Home Manager module have in common: the options of the
# daemon, and what its service needs of them.
{
  self,
  lib,
  pkgs,
}:
let
  inherit (lib) mkOption types;
  toml = pkgs.formats.toml { };
in
{
  options = {
    enable = lib.mkEnableOption "tmux-harnessd, the daemon that watches the coding agents in your tmux panes";

    package = mkOption {
      type = types.package;
      default = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
      defaultText = lib.literalExpression "tmux-harness.packages.\${system}.default";
      description = "The tmux-harness package.";
    };

    tmuxPackage = lib.mkPackageOption pkgs "tmux" {
      extraDescription = "Use the one your tmux server runs; other versions may not talk to it.";
    };

    tmuxTmpdir = mkOption {
      type = types.nullOr types.str;
      example = "/tmp";
      description = ''
        `$TMUX_TMPDIR` of your tmux server, the directory above its `tmux-UID/default`.
        `null` is the user's runtime directory, where `secureSocket` of the tmux modules puts it.
      '';
    };

    settings = mkOption {
      inherit (toml) type;
      default = { };
      example = lib.literalExpression ''
        {
          agents = [
            {
              id = "claude-team";
              kind = "claude";
              label = "Claude Team";
              command = "claude-team";
              env.CLAUDE_CONFIG_DIR = "*/team";
              config-dir = "~/.config/claude-team";
            }
          ];
        }
      '';
      description = ''
        `config.toml` of tmux-harness: variants of agents and how they look, usage sources
        (see "Configuration" in docs/design.md). It is world-readable in the Nix store, so
        name secrets by their files.
      '';
    };

    extraPackages = mkOption {
      type = types.listOf types.package;
      default = [ ];
      example = lib.literalExpression "[ pkgs.claude-code ]";
      description = ''
        Programs the daemon finds besides those of the user's profile, for instance agents
        that it asks for their models.
      '';
    };

    environment = mkOption {
      type = types.attrsOf types.str;
      default = { };
      example.CLAUDE_CONFIG_DIR = "/home/alice/.config/claude";
      description = "Further environment of the daemon, such as where your agents keep their files.";
    };

    extraArgs = mkOption {
      type = types.listOf types.str;
      default = [ ];
      description = "Further arguments of `tmux-harnessd`.";
    };
  };

  configFile = settings: toml.generate "tmux-harness-config.toml" settings;

  command = cfg: lib.escapeShellArgs ([ (lib.getExe' cfg.package "tmux-harnessd") ] ++ cfg.extraArgs);

  # The user's own programs come first: the agents, and the tmux that runs
  environment =
    cfg: profiles:
    {
      TMUX_TMPDIR = if cfg.tmuxTmpdir == null then "%t" else cfg.tmuxTmpdir;
      PATH = lib.concatStringsSep ":" (
        profiles ++ [ (lib.makeBinPath (cfg.extraPackages ++ [ cfg.tmuxPackage ])) ]
      );
    }
    // cfg.environment;

  service = {
    Restart = "on-failure";
    RestartSec = "5s";
    # Growing pauses when it keeps ending
    RestartSteps = 5;
    RestartMaxDelaySec = "1min";
  };
}
