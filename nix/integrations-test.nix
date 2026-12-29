# The integrations of the Home Manager module, with Home Manager itself: each one on and off,
# beside what the user has, and `tmux-harness doctor` on the files that come out.
#   nix build .#checks.x86_64-linux.integrations
{ self, pkgs }:
let
  inherit (pkgs) lib;

  # Not an input of the flake, which every user of it would get along
  home-manager = fetchTarball {
    url = "https://github.com/nix-community/home-manager/archive/0b8ed64e63c69c08426845e583ea89c4f117bb5f.tar.gz";
    sha256 = "sha256-ne9AGKDSeXO0wPx9gVxiqzxYqrwkGW2SnZK8N5KFZOU=";
  };

  # Says its version, else its arguments and what the wrapper gave it
  agent =
    pname:
    pkgs.stdenvNoCC.mkDerivation {
      inherit pname;
      version = "99.0.0";
      dontUnpack = true;
      installPhase = ''
        install -D ${pkgs.writeShellScript pname ''
          if [[ $1 == --version ]]; then echo 99.0.0; exit; fi
          echo "args=$* osc=''${AGY_CLI_OSC7501-} token=''${ANTIGRAVITY_SERVER_CSRF_TOKEN-}"
        ''} $out/bin/${
          {
            claude-code = "claude";
            antigravity-cli = "agy";
          }
          .${pname} or pname
        }
      '';
      meta.mainProgram = pname;
    };

  mine = name: [
    {
      hooks = [
        {
          type = "command";
          command = name;
        }
      ];
    }
  ];

  # Somebody with every agent and settings of their own
  user = {
    home = {
      username = "alice";
      homeDirectory = "/home/alice";
      stateVersion = "26.05";
      enableNixpkgsReleaseCheck = false;
    };
    programs = {
      tmux = {
        enable = true;
        extraConfig = "set -g status off";
      };
      claude-code = {
        enable = true;
        package = agent "claude-code";
        settings = {
          hooks.Stop = mine "my-claude-hook";
          statusLine = {
            type = "command";
            command = "echo \"it's mine\" | tr a-z A-Z";
            padding = 2;
          };
        };
      };
      codex = {
        enable = true;
        package = agent "codex";
        hooks.Stop = mine "my-codex-hook";
      };
      antigravity-cli = {
        enable = true;
        package = agent "antigravity-cli";
      };
    };
  };

  homeWith =
    modules:
    (import "${home-manager}/modules" {
      inherit pkgs;
      configuration.imports = [
        self.homeManagerModules.default
        user
      ]
      ++ modules;
    }).config;
  home =
    integrations:
    homeWith [
      {
        services.tmux-harness = {
          enable = true;
          inherit integrations;
        };
      }
    ];

  # Everything an integration may change
  outcome = config: {
    claudeHooks = config.programs.claude-code.settings.hooks;
    statusLine = config.programs.claude-code.settings.statusLine;
    codexHooks = config.programs.codex.hooks;
    agy = config.programs.antigravity-cli.package.drvPath;
    agyHooks = config.home.file.".gemini/config/hooks.json".text or null;
    appServer = config.home.file.".codex/packages/standalone/current/codex".source or null;
    tmux = config.programs.tmux.extraConfig;
    tmuxFile = config.xdg.configFile."tmux/harness.conf".text or null;
  };
  changes =
    from: to:
    let
      a = outcome from;
      b = outcome to;
    in
    lib.filter (name: a.${name} != b.${name}) (lib.attrNames a);

  none = homeWith [ ];
  default = home { };
  # Home Manager throws when an assertion fails
  works = config: (builtins.tryEval (outcome config).tmuxFile).success;
  everything = home {
    claude.allowBashInBypass = true;
    codex.appServer = true;
    tmux = {
      passthrough = true;
      pickKey = "b";
      kittyFocus = true;
    };
  };
  # A tmux.conf that Home Manager has nothing to do with
  ownTmux =
    tmux:
    homeWith [
      {
        programs.tmux.enable = lib.mkForce false;
        services.tmux-harness = {
          enable = true;
          integrations = { inherit tmux; };
        };
      }
    ];

  # What is different, and nothing else
  cases = {
    main-switch-off = [
      (changes none (home {
        enable = false;
        claude.allowBashInBypass = true;
        codex.appServer = true;
        tmux = {
          passthrough = true;
          pickKey = "b";
          kittyFocus = true;
          configFile = "tmux/harness.conf";
        };
      }))
      [ ]
    ];
    default = [
      (changes none default)
      [
        "agy"
        "agyHooks"
        "claudeHooks"
        "codexHooks"
        "statusLine"
      ]
    ];
  }
  // lib.mapAttrs (_: { switch, changed }: [
    (changes default (home switch))
    [ changed ]
  ]) single;
  single = {
    claude-hooks = {
      switch.claude.hooks = false;
      changed = "claudeHooks";
    };
    claude-statusline = {
      switch.claude.statusline = false;
      changed = "statusLine";
    };
    claude-bash = {
      switch.claude.allowBashInBypass = true;
      changed = "claudeHooks";
    };
    codex-hooks = {
      switch.codex.hooks = false;
      changed = "codexHooks";
    };
    codex-app-server = {
      switch.codex.appServer = true;
      changed = "appServer";
    };
    agy-hooks = {
      switch.agy.hooks = false;
      changed = "agyHooks";
    };
    agy-wrapper = {
      switch.agy.wrapper = false;
      changed = "agy";
    };
    tmux-passthrough = {
      switch.tmux.passthrough = true;
      changed = "tmux";
    };
    tmux-pick = {
      switch.tmux.pickKey = "b";
      changed = "tmux";
    };
    tmux-kitty = {
      switch.tmux.kittyFocus = true;
      changed = "tmux";
    };
    tmux-own-file = {
      switch.tmux = {
        pickKey = "b";
        configFile = "tmux/harness.conf";
      };
      changed = "tmuxFile";
    };
  };
  wrong = lib.filterAttrs (_: case: lib.elemAt case 0 != lib.elemAt case 1) cases;

  commands = groups: map (hook: hook.command) (lib.concatMap (group: group.hooks) groups);
  allowing =
    config:
    lib.any (lib.hasInfix "--allow-bash-in-bypass") (
      commands (outcome config).claudeHooks.PermissionRequest
    );
  harness = "/home/alice/.nix-profile/bin/tmux-harness";
  agents = self.lib;

  # Settings that are the user's own file stay that, and a program that is not enabled is let be
  untouched = homeWith [
    {
      services.tmux-harness.enable = true;
      programs = {
        claude-code.settings = lib.mkForce { };
        codex.enable = lib.mkForce false;
        antigravity-cli.enable = lib.mkForce false;
      };
    }
  ];
in
assert lib.assertMsg (
  wrong == { }
) "integrations changed something else (got, expected): ${builtins.toJSON wrong}";
assert
  commands (outcome default).claudeHooks.Stop == [
    "my-claude-hook"
    "${harness} hook"
  ];
assert
  commands (outcome default).codexHooks.Stop == [
    "my-codex-hook"
    "${harness} hook"
  ];
assert (outcome default).statusLine.padding == 2;
assert (builtins.fromJSON (outcome default).agyHooks).tmux-harness ? SessionStart;
# A file without lines is not written; lines without a place are refused
assert
  (changes none (home {
    tmux.configFile = "tmux/harness.conf";
  })) == changes none default;
assert works (ownTmux { });
assert
  !works (ownTmux {
    pickKey = "b";
  });
assert works (ownTmux {
  pickKey = "b";
  configFile = "tmux/harness.conf";
});
# Codex's hooks beside others in one file, as for requirements.toml
assert
  lib.length
    (agents.mergeHooks [
      user.programs.codex.hooks
      (agents.codexHooks { })
    ]).Stop == 2;
assert !allowing default && allowing everything;
assert untouched.programs.claude-code.settings == { };
assert lib.any (lib.hasInfix "settings is empty") untouched.warnings;
assert untouched.programs.codex.hooks == user.programs.codex.hooks;
assert !(untouched.home.file ? ".gemini/config/hooks.json");
assert
  (homeWith [
    {
      services.tmux-harness.enable = true;
      programs.claude-code.configDir = "/home/alice/claude";
    }
  ]).services.tmux-harness.environment == {
    CLAUDE_CONFIG_DIR = "/home/alice/claude";
  };
pkgs.runCommand "tmux-harness-integrations"
  {
    nativeBuildInputs = [
      self.packages.${pkgs.stdenv.hostPlatform.system}.default
      everything.programs.claude-code.package
      everything.programs.codex.package
      everything.programs.antigravity-cli.package
      pkgs.jq
      pkgs.tmux
    ];
    all = everything.home-files;
    bare = none.home-files;
  }
  ''
    export XDG_RUNTIME_DIR=$TMPDIR TMUX_TMPDIR=$TMPDIR
    doctor() { HOME=$1 tmux-harness doctor || true; }

    echo "== doctor finds the hooks"
    doctor "$all" | tee with
    doctor "$bare" | tee without
    for agent in claude codex agy; do
      grep -q "$agent hooks: all set up" with
      grep -q "$agent hooks missing" without
    done

    echo "== the status line is still the user's"
    line=$(jq -r .statusLine.command "$all/.claude/settings.json" | sed 's|${harness}|tmux-harness|')
    [[ $(sh -c "$line" <<< '{}') == "IT'S MINE" ]]

    echo "== agy gets a new token each time, and nothing else"
    agy one "two three" > first
    grep -Eq '^args=one two three osc=on token=[A-Za-z0-9+/]{32}$' first
    agy one "two three" > second
    ! cmp -s first second
    AGY_CLI_OSC7501=off agy | grep -q 'osc=off'

    echo "== Codex's own server"
    [[ $("$all/.codex/packages/standalone/current/codex" --version) == 99.0.0 ]]

    echo "== tmux"
    tmux -L test -f "$all/.config/tmux/tmux.conf" new-session -d
    [[ $(tmux -L test show -gv allow-passthrough) == on ]]
    [[ $(tmux -L test show -gv status) == off ]]
    tmux -L test list-keys -T prefix b | tee key
    grep -q 'tmux-harness pick --client #{client_name}' key
    # Read again, the hooks do not pile up
    tmux -L test source-file "$all/.config/tmux/tmux.conf"
    for event in client-attached client-focus-in client-detached; do
      [[ $(tmux -L test show-hooks -g $event | grep -c kitty-mark) == 1 ]]
    done
    # Quiet where the program is gone, as it is here
    line=$(tmux -L test show-hooks -g client-attached | grep -o '! command.*[^"\\]' | sed 's|#{q:[a-z_]*}|x|g')
    [[ -z $(sh -c "$line" 2>&1) ]]
    tmux -L test kill-server
    touch $out
  ''
