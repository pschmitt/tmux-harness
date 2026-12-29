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

  text =
    description:
    mkOption {
      type = types.nullOr types.str;
      default = null;
      inherit description;
    };
  words =
    description:
    mkOption {
      type = types.listOf types.str;
      default = [ ];
      inherit description;
    };

  sensor = description: { homeassistant = text description; };

  agent = {
    options = {
      enable = mkOption {
        type = types.bool;
        default = true;
        description = "`false` leaves this entry out of `config.toml`.";
      };
      order = mkOption {
        type = types.int;
        default = 1000;
        description = "Entries are tried from the lowest to the highest, then by name; put variants before their plain agent.";
      };
      kind = mkOption {
        type = types.nullOr (
          types.enum [
            "claude"
            "codex"
            "agy"
            "opencode"
          ]
        );
        default = null;
        description = "The agent it is a variant of. Without one, the entry only has a look.";
      };
      label = text "What people read.";
      icon = text "A character of a Nerd Font.";
      color = mkOption {
        type = types.nullOr (types.strMatching "#[0-9a-fA-F]{6}");
        default = null;
        example = "#8b5cf6";
        description = "`#rrggbb`.";
      };
      processes = words "Names of the processes that are this agent.";
      paneAgent = text "Matches a pane whose `@agent` option has this value.";
      args = words "Matches when each of these patterns (`*` is a wildcard) fits an argument.";
      env = mkOption {
        type = types.attrsOf types.str;
        default = { };
        example.CLAUDE_CONFIG_DIR = "*/team";
        description = "Matches when each of these variables fits its pattern.";
      };
      command = text "What starts it in a new window.";
      configDir = text "Where it keeps its conversations.";
      models = mkOption {
        type = types.listOf (
          types.submodule {
            options = {
              id = mkOption {
                type = types.str;
                description = "What `--model` takes.";
              };
              label = text "What people read; else the id.";
              resolved = text "The id sessions report, when `id` is an alias.";
              efforts = words "The reasoning efforts it takes, the least first.";
            };
          }
        );
        default = [ ];
        description = "The models to choose from. Empty: the agent is asked.";
      };
      defaultModel = text "The model it starts with, where that cannot be found out.";
      usage = {
        pace = sensor "Home Assistant entity with the usage pace in percentage points, instead of the daemon's own number.";
        weekly = sensor "Home Assistant entity with the weekly usage in percent, likewise.";
      };
    };
  };

  # What is not set is not in the file
  clean = lib.filterAttrsRecursive (_: value: value != null && value != [ ] && value != { });

  entry =
    id: a:
    clean {
      inherit id;
      inherit (a)
        kind
        label
        icon
        color
        processes
        args
        env
        command
        ;
      pane-agent = a.paneAgent;
      config-dir = a.configDir;
      models = map clean a.models;
      default-model = a.defaultModel;
      usage = lib.filterAttrs (_: source: source.homeassistant != null) a.usage;
    };

  # config.toml: the options, and `settings` on top
  settings =
    cfg:
    let
      wanted = lib.filterAttrs (_: a: a.enable) cfg.agents;
      ids = lib.sortOn (id: [
        wanted.${id}.order
        id
      ]) (lib.attrNames wanted);
      agents = map (id: entry id wanted.${id}) ids ++ cfg.settings.agents or [ ];
      homeassistant = clean {
        inherit (cfg.homeAssistant) url;
        url-file = cfg.homeAssistant.urlFile;
        token-file = cfg.homeAssistant.tokenFile;
      };
    in
    lib.recursiveUpdate (lib.optionalAttrs (homeassistant != { }) { inherit homeassistant; }) (
      cfg.settings // lib.optionalAttrs (agents != [ ]) { inherit agents; }
    );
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

    agents = mkOption {
      type = types.attrsOf (types.submodule agent);
      default = { };
      example = lib.literalExpression ''
        {
          claude-team = {
            kind = "claude";
            label = "Claude Team";
            command = "claude-team";
            env.CLAUDE_CONFIG_DIR = "*/team";
            configDir = "~/.config/claude-team";
          };
          codex.color = "#48cdb9";
        }
      '';
      description = ''
        Variants of agents, and how agents look, by id. An id that tmux-harness knows (`claude`,
        `codex`, `agy`, `opencode`) changes only what you set. See "Configuration" in
        docs/design.md.
      '';
    };

    homeAssistant = {
      url = text "Base URL of the Home Assistant with the sensors of `agents.NAME.usage`.";
      urlFile = text "A file with the URL instead.";
      tokenFile = text "File with a long-lived access token. Read when needed, outside of the Nix store.";
    };

    settings = mkOption {
      inherit (toml) type;
      default = { };
      example = {
        panels.close-finished-after = 0;
        pick.enter = "kitty";
      };
      description = ''
        Everything else of `config.toml` ("Configuration" in docs/design.md). It wins over the
        options above; its `agents` come after theirs. The file is world-readable in the Nix
        store, so name secrets by their files.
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

  inherit settings;
  configFile = cfg: toml.generate "tmux-harness-config.toml" (settings cfg);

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
