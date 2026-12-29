# services.tmux-harness for Home Manager: the daemon, its settings and what
# connects the agents and tmux to it. The web UI needs the NixOS module
# (./nixos.nix). See docs/nix.md.
self:
{
  config,
  lib,
  options,
  pkgs,
  ...
}:
let
  cfg = config.services.tmux-harness;
  common = import ./options.nix { inherit self lib pkgs; };
  agents = import ./agents.nix { inherit lib; };

  inherit (config) programs;
  on = cfg.enable && cfg.integrations.enable;
  own = cfg.integrations;
  # By the profile, not the store: Codex asks again whether to trust a hook that changed
  command = "${config.home.profileDirectory}/bin/tmux-harness";

  # Home Manager only writes settings.json when it has settings: without, the file is the user's
  claudeOn =
    on && programs.claude-code.enable or false && (own.claude.hooks || own.claude.statusline);
  codexOn = on && programs.codex.enable or false;
  # The module also takes Gemini CLI
  isAgy = package: package != null && lib.getName package != "gemini-cli";
  agyOn = on && programs.antigravity-cli.enable or false;
  tmuxLines = lib.optionalString on (
    agents.tmuxConfig {
      inherit command;
      inherit (own.tmux) passthrough pickKey kittyFocus;
    }
  );
  configFile = common.configFile cfg;

  managesClaude = settings: settings != { };
  areEvents = hooks: lib.isAttrs hooks && !lib.isDerivation hooks;

  sessionVariables = lib.filterAttrs (_: value: !lib.hasInfix "$" (toString value)) (
    lib.getAttrs (lib.filter (name: config.home.sessionVariables ? ${name}) [
      "CLAUDE_CONFIG_DIR"
      "CODEX_HOME"
    ]) config.home.sessionVariables
  );

  integration =
    description: default:
    lib.mkOption {
      type = lib.types.bool;
      inherit default description;
    };
in
{
  _file = ./home-manager.nix;

  options.services.tmux-harness = lib.recursiveUpdate common.options {
    tmuxTmpdir = {
      default = if config.programs.tmux.enable && config.programs.tmux.secureSocket then null else "/tmp";
      defaultText = lib.literalExpression ''
        if config.programs.tmux.enable && config.programs.tmux.secureSocket then null else "/tmp"
      '';
    };

    integrations = {
      enable = integration ''
        Whether to connect the agents and tmux to the daemon, each as chosen below. Only
        programs enabled in Home Manager (`programs.claude-code`, `programs.codex`,
        `programs.antigravity-cli`, `programs.tmux`) are touched.
      '' true;

      claude = {
        hooks = integration ''
          Hooks that tell the daemon what Claude Code does, and let clients answer its
          permission dialogs and questions. Added to those in `programs.claude-code.settings`.
        '' true;
        statusline = integration ''
          Hand the data of Claude Code's status line (context, limits, cost) to the daemon.
          Your own `statusLine` command still draws it.
        '' true;
        allowBashInBypass = integration ''
          Let the hook say yes when Claude Code asks about a Bash command although permissions
          are bypassed. It answers in your place: see "Bash questions in bypass mode" in
          docs/claude-hooks.md. Needs `claude.hooks`.
        '' false;
      };

      codex = {
        hooks = integration ''
          Hooks that tell the daemon what Codex does, added to `programs.codex.hooks`. Codex
          wants them trusted once, with `/hooks`.
        '' true;
        appServer = integration ''
          Tie the program Codex starts its shared app-server from to `programs.codex.package`.
          Codex remembers a store path otherwise, which garbage collection removes.
        '' false;
      };

      agy = {
        hooks = integration ''
          Hooks that tell the daemon what Antigravity CLI does, in `~/.gemini/config/hooks.json`.
        '' true;
        wrapper = integration ''
          Start `agy` with `AGY_CLI_OSC7501=on` and a new `ANTIGRAVITY_SERVER_CSRF_TOKEN`, with
          which the daemon follows the server inside it.
        '' true;
      };

      tmux = {
        passthrough = integration ''
          Set `allow-passthrough on`, so that programs in tmux can show images. Whatever a
          program prints can then reach your terminal past tmux.
        '' false;
        pickKey = lib.mkOption {
          type = lib.types.nullOr (lib.types.strMatching "[^][:space:]'\"\\;#{}$]+");
          default = null;
          example = "b";
          description = "Key after the prefix that opens the session picker in a popup.";
        };
        kittyFocus = integration ''
          Mark the kitty window of every client with this host's name, so that the picker of
          another host can focus it (`pick.enter = "kitty"` there, see docs/pick.md).
        '' false;
        configFile = lib.mkOption {
          type = lib.types.nullOr lib.types.str;
          default = null;
          example = "tmux/tmux-harness.conf";
          description = ''
            For a `tmux.conf` that Home Manager does not write: the lines of this section go
            into this file below `xdg.configHome`, which yours has to `source`. Without it
            they go into `programs.tmux.extraConfig`.
          '';
        };
      };
    };
  };

  # Declared a second time for `apply`: it sees what the user has set, without a loop
  options.programs = {
    claude-code.settings = lib.mkOption {
      apply =
        settings:
        if !(claudeOn && managesClaude settings) then
          settings
        else
          settings
          // lib.optionalAttrs own.claude.hooks {
            hooks = agents.mergeHooks [
              (settings.hooks or { })
              (agents.claudeHooks {
                inherit command;
                inherit (own.claude) allowBashInBypass;
              })
            ];
          }
          // lib.optionalAttrs own.claude.statusline {
            statusLine = agents.claudeStatusLine {
              inherit command;
              own = settings.statusLine or { };
            };
          };
    };
    codex.hooks = lib.mkOption {
      apply =
        hooks:
        if codexOn && own.codex.hooks && areEvents hooks then
          agents.mergeHooks [
            hooks
            (agents.codexHooks { inherit command; })
          ]
        else
          hooks;
    };
    antigravity-cli.package = lib.mkOption {
      apply =
        package:
        if agyOn && own.agy.wrapper && isAgy package then
          agents.wrapAgy { inherit pkgs package; }
        else
          package;
    };
  };

  config = lib.mkIf cfg.enable (
    lib.mkMerge [
      {
        assertions = [
          {
            assertion = pkgs.stdenv.hostPlatform.isLinux;
            message = "services.tmux-harness: tmux-harnessd runs on Linux only.";
          }
          {
            assertion = tmuxLines != "" -> programs.tmux.enable || own.tmux.configFile != null;
            message = "services.tmux-harness.integrations.tmux needs programs.tmux.enable, or tmux.configFile for a tmux.conf of your own.";
          }
        ];

        warnings =
          lib.optional (claudeOn && !managesClaude programs.claude-code.settings) ''
            services.tmux-harness: programs.claude-code.settings is empty, so Claude Code's settings.json is
            yours and stays as it is. Add the hooks of docs/claude-hooks.md there, or set
            services.tmux-harness.integrations.claude.{hooks,statusline} = false.''
          ++ lib.optional (codexOn && own.codex.hooks && !areEvents programs.codex.hooks) ''
            services.tmux-harness: programs.codex.hooks is a path and stays as it is. Add the hooks of
            docs/claude-hooks.md there, or set services.tmux-harness.integrations.codex.hooks = false.'';

        home.packages = [ cfg.package ];

        # Where the agents keep their files, when it is not the usual place
        services.tmux-harness.environment = lib.mapAttrs (
          _: value: lib.mkDefault (toString value)
        ) sessionVariables;

        systemd.user.services.tmux-harnessd = {
          Unit.Description = "tmux-harness agent daemon";
          Service = common.service // {
            Environment = lib.mapAttrsToList (name: value: builtins.toJSON "${name}=${value}") (
              common.environment cfg [
                "${config.home.profileDirectory}/bin"
                "%h/.local/bin"
                "/run/current-system/sw/bin"
                "/usr/local/bin"
                "/usr/bin"
                "/bin"
              ]
            );
            ExecStart = common.command cfg;
          };
          Install.WantedBy = [ "default.target" ];
        };
      }
      (lib.mkIf (common.settings cfg != { }) {
        xdg.configFile."tmux-harness/config.toml".source = configFile;
      })
      (lib.mkIf (codexOn && own.codex.appServer && programs.codex.package != null) {
        home.file."${sessionVariables.CODEX_HOME or ".codex"}/packages/standalone/current/codex" = {
          source = "${programs.codex.package}/bin/codex";
          # Codex puts its own there whenever it finds none
          force = true;
        };
      })
      (lib.mkIf (agyOn && own.agy.hooks && isAgy programs.antigravity-cli.package) (
        let
          hooks = agents.agyHooks { inherit command; };
        in
        # Not (yet) an option of Home Manager; one that somebody adds would write the same file
        if options.programs.antigravity-cli ? hooks then
          { programs.antigravity-cli = { inherit hooks; }; }
        else
          { home.file.".gemini/config/hooks.json".text = builtins.toJSON hooks; }
      ))
      (lib.mkIf (tmuxLines != "" && own.tmux.configFile == null && programs.tmux.enable) {
        # First, so that the user's own lines win
        programs.tmux.extraConfig = lib.mkBefore tmuxLines;
      })
      (lib.mkIf (tmuxLines != "" && own.tmux.configFile != null) {
        xdg.configFile.${own.tmux.configFile}.text = tmuxLines;
      })
    ]
  );
}
