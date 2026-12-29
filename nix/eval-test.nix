# What the modules refuse, and what they say then. Evaluates only, builds nothing.
#   nix build .#checks.x86_64-linux.modules
{
  self,
  pkgs,
  nixpkgs,
}:
let
  inherit (pkgs) lib;

  nixos =
    settings:
    (nixpkgs.lib.nixosSystem {
      modules = [
        self.nixosModules.default
        {
          nixpkgs.hostPlatform = pkgs.stdenv.hostPlatform.system;
          system.stateVersion = lib.trivial.release;
          networking.hostName = "desk";
          users.users.alice.isNormalUser = true;
          services.tmux-harness = lib.recursiveUpdate {
            enable = true;
            user = "alice";
          } settings;
        }
      ];
    }).config;

  # What the module sets of Home Manager is taken as it comes; ./integrations-test.nix has the real one
  home =
    settings:
    (lib.evalModules {
      specialArgs = { inherit pkgs; };
      modules = [
        self.homeManagerModules.default
        {
          options =
            lib.genAttrs [ "assertions" "warnings" "home" "xdg" "systemd" ] (
              _: lib.mkOption { type = lib.types.anything; }
            )
            // {
              programs.tmux = lib.genAttrs [ "enable" "secureSocket" "extraConfig" ] (
                _: lib.mkOption { type = lib.types.anything; }
              );
            };
          config = {
            home = {
              profileDirectory = "/home/alice/.nix-profile";
              sessionVariables = { };
            };
            programs.tmux = {
              enable = true;
              secureSocket = true;
            };
            services.tmux-harness = {
              enable = true;
            }
            // settings;
          };
        }
      ];
    }).config;

  refusals =
    config:
    map (a: a.message) (
      lib.filter (a: !a.assertion && lib.hasPrefix "services.tmux-harness" a.message) config.assertions
    );

  web =
    settings:
    refusals (nixos {
      web = lib.recursiveUpdate {
        enable = true;
        hostNames = [ "agents.example.org" ];
        oidc = {
          issuer = "https://id.example.org";
          group = "agents";
        };
      } settings;
    });

  peer = {
    remotes.build = { };
    ssh.keyFile = "/run/secrets/ssh-key";
    sessionKeyFile = "/run/secrets/session-key";
    unnamed = "desk";
    peer = "build";
  };

  # A part of the only message there is; null: nothing is refused
  cases = {
    daemon = [
      (refusals (nixos { }))
      null
    ];
    user = [
      (refusals (nixos {
        user = "bob";
      }))
      "there is no user `bob`"
    ];
    web = [
      (web { })
      null
    ];
    no-provider = [
      (web { oidc.issuer = null; })
      "somebody has to sign people in"
    ];
    no-group = [
      (web { oidc.group = null; })
      "somebody has to sign people in"
    ];
    clear-provider = [
      (web { oidc.issuer = "http://id.example.org"; })
      "https:// URL"
    ];
    no-name = [
      (web { hostNames = [ ]; })
      "hostNames is empty"
    ];
    proxy = [
      (web { auth = "proxy"; })
      null
    ];
    proxy-everybody = [
      (web {
        auth = "proxy";
        allowedUsers = [ ];
      })
      "allowedUsers is empty"
    ];
    proxy-nginx = [
      (web {
        auth = "proxy";
        nginx.enable = true;
      })
      "signs nobody in"
    ];
    alone = [
      (web { auth = "none"; })
      null
    ];
    open = [
      (web {
        auth = "none";
        socketUser = "caddy";
      })
      "lets in whoever opens the socket"
    ];
    key-in-store = [
      (web { sessionKeyFile = "${builtins.storeDir}/abc-key"; })
      "outside of the Nix store"
    ];
    no-ssh-key = [
      (web { remotes.build = { }; })
      "needs web.ssh.keyFile"
    ];
    itself = [
      (web {
        remotes.desk = { };
        ssh.keyFile = "/run/secrets/ssh-key";
      })
      "this host itself"
    ];
    two-gateways = [
      (web peer)
      null
    ];
    peer-unknown = [
      (web (peer // { peer = "nas"; }))
      "one of web.remotes"
    ];
    peer-unnamed = [
      (web (peer // { unnamed = null; }))
      "the same on both gateways"
    ];
    peer-key = [
      (web (peer // { sessionKeyFile = null; }))
      "needs web.sessionKeyFile"
    ];
    home = [
      (refusals (home { }))
      null
    ];
  };
  wrong = lib.filterAttrs (
    _: case:
    let
      got = lib.elemAt case 0;
      want = lib.elemAt case 1;
    in
    if want == null then got != [ ] else got == [ ] || !lib.all (lib.hasInfix want) got
  ) cases;
in
assert lib.assertMsg (wrong == { }) "unexpected answers of the modules: ${builtins.toJSON wrong}";
assert lib.elem "\"X=a b\""
  (home { environment.X = "a b"; }).systemd.user.services.tmux-harnessd.Service.Environment;
assert (home { settings.agents = [ { id = "x"; } ]; }).xdg.configFile ? "tmux-harness/config.toml";
pkgs.runCommand "tmux-harness-modules" { } "touch $out"
