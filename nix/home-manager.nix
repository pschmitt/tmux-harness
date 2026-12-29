# services.tmux-harness for Home Manager: the daemon and its settings. The web UI
# needs the NixOS module (./nixos.nix). See docs/nix.md.
self:
{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.services.tmux-harness;
  common = import ./options.nix { inherit self lib pkgs; };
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
  };

  config = lib.mkIf cfg.enable (
    lib.mkMerge [
      {
        assertions = [
          {
            assertion = pkgs.stdenv.hostPlatform.isLinux;
            message = "services.tmux-harness: tmux-harnessd runs on Linux only.";
          }
        ];

        home.packages = [ cfg.package ];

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
      (lib.mkIf (cfg.settings != { }) {
        xdg.configFile."tmux-harness/config.toml".source = common.configFile cfg.settings;
      })
    ]
  );
}
