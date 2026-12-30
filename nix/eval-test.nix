# What the modules refuse, and what they say then; what the options write, and that they leave
# no trace when they are not used.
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
            xdg.configFile = { };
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

  webWith =
    settings:
    nixos {
      # Only named, never run
      package = pkgs.hello;
      web = lib.recursiveUpdate {
        enable = true;
        hostNames = [ "agents.example.org" ];
        oidc = {
          issuer = "https://id.example.org";
          group = "agents";
        };
      } settings;
    };
  web = settings: refusals (webWith settings);

  key = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIJ web@desk";
  keysOf =
    gatewayKeys: (nixos { inherit gatewayKeys; }).users.users.alice.openssh.authorizedKeys.keys;
  refused = value: !(builtins.tryEval (builtins.deepSeq value value)).success;

  # The same agents, as options and as they are in the file
  typed = {
    agents = {
      # Before `claude`, which the alphabet has first
      claude-team = {
        order = 1;
        kind = "claude";
        label = "Claude Team";
        color = "#8b5cf6";
        paneAgent = "claude-team";
        env.CLAUDE_CONFIG_DIR = "*/team";
        configDir = "~/team";
        models = [
          {
            id = "opus";
            label = "Opus";
          }
          { id = "haiku"; }
        ];
        defaultModel = "opus";
        usage.pace.homeassistant = "sensor.pace";
      };
      claude.color = "#d97757";
      codex.enable = false;
    };
    homeAssistant = {
      url = "https://ha.example.org";
      tokenFile = "/run/secrets/ha";
    };
  };
  written = {
    agents = [
      {
        id = "claude-team";
        kind = "claude";
        label = "Claude Team";
        color = "#8b5cf6";
        pane-agent = "claude-team";
        env.CLAUDE_CONFIG_DIR = "*/team";
        config-dir = "~/team";
        models = [
          {
            id = "opus";
            label = "Opus";
          }
          { id = "haiku"; }
        ];
        default-model = "opus";
        usage.pace.homeassistant = "sensor.pace";
      }
      {
        id = "claude";
        color = "#d97757";
      }
    ];
    homeassistant = {
      url = "https://ha.example.org";
      token-file = "/run/secrets/ha";
    };
  };
  common = import ./options.nix { inherit self lib pkgs; };
  file =
    settings:
    common.settings
      (lib.evalModules {
        modules = [
          { inherit (common) options; }
          {
            config = {
              tmuxTmpdir = null;
            }
            // settings;
          }
        ];
      }).config;

  sshConfig =
    remotes:
    (webWith {
      inherit remotes;
      ssh.keyFile = "/run/secrets/ssh-key";
    }).systemd.services.tmux-harness-web.serviceConfig.ExecStart;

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
    app-behind-proxy = [
      (web {
        auth = "proxy";
        appSignIn = true;
      })
      "appSignIn needs"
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
    fallback = [
      (web {
        remotes.build.fallbacks = [ "build.vpn.example.org" ];
        ssh.keyFile = "/run/secrets/ssh-key";
      })
      null
    ];
    fallback-url = [
      (web {
        remotes.build = {
          destination = "ssh://build:2222";
          fallbacks = [ "build.vpn.example.org" ];
        };
        ssh.keyFile = "/run/secrets/ssh-key";
      })
      "HOST or USER@HOST"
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
    speech-elsewhere = [
      (web {
        remotes.build = { };
        ssh.keyFile = "/run/secrets/ssh-key";
        speechHost = "build";
      })
      null
    ];
    speech-nowhere = [
      (web { speechHost = "build"; })
      "one of web.remotes"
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
# Typed settings: as written by hand, together with those, and none at all
assert file typed == written;
assert file { settings = written; } == written;
assert
  file (
    typed
    // {
      settings = {
        agents = [ { id = "x"; } ];
        homeassistant.url = "https://b";
      };
    }
  ) == {
    agents = written.agents ++ [ { id = "x"; } ];
    homeassistant = written.homeassistant // {
      url = "https://b";
    };
  };
assert file { } == { };
assert file { agents.codex.enable = false; } == { };
assert refused (file {
  agents.x.color = "red";
});
assert (home typed).xdg.configFile ? "tmux-harness/config.toml";
assert (home { agents.codex.enable = false; }).xdg.configFile == { };
assert !((nixos { }).environment.sessionVariables ? TMUX_HARNESS_CONFIG);
assert (nixos typed).environment.sessionVariables ? TMUX_HARNESS_CONFIG;
assert
  let
    start =
      appSignIn:
      (webWith { inherit appSignIn; }).systemd.services.tmux-harness-web.serviceConfig.ExecStart;
  in
  lib.hasInfix "--app-sign-in" (start true) && !lib.hasInfix "--app-sign-in" (start false);
assert
  let
    start = more: (webWith more).systemd.services.tmux-harness-web.serviceConfig.ExecStart;
  in
  lib.hasInfix "--session-days 30" (start { })
  && lib.hasInfix "--session-days 90" (start {
    sessionDays = 90;
  })
  && !lib.hasInfix "--session-days" (start {
    auth = "proxy";
  });
# Speech: nothing of it unless it is wanted, and then with a sandbox
assert
  let
    off = webWith { };
    here = nixos {
      package = pkgs.hello;
      speech = {
        enable = true;
        package = pkgs.hello;
        model = "/var/lib/model.gguf";
        languages = [ "de" ];
      };
    };
    own = nixos {
      speech = {
        enable = true;
        command = [ "/opt/recognizer" ];
      };
    };
    there = webWith {
      remotes.build = { };
      ssh.keyFile = "/run/secrets/ssh-key";
      speechHost = "build";
    };
    start = config: config.systemd.services.tmux-harness-web.serviceConfig.ExecStart;
    serve = config: config.systemd.services.tmux-harness-speech.serviceConfig;
  in
  !lib.hasInfix "--speech" (start off)
  && !(off.systemd.services ? tmux-harness-speech)
  && !(off.systemd.sockets ? tmux-harness-speech)
  && !(there.systemd.services ? tmux-harness-speech)
  && lib.hasInfix "--speech build:/run/tmux-harness-speech.sock" (start there)
  && lib.hasInfix "--model /var/lib/model.gguf --threads 4 --idle 10 --language de" (serve here)
  .ExecStart
  && (serve here).CPUQuota == "400%"
  && here.systemd.sockets.tmux-harness-speech.socketConfig.SocketUser == "alice"
  && (serve own).ExecStart == "/opt/recognizer";
# Keys: as before without `from`, and nothing gets in with either
assert keysOf [ ] == [ ];
assert
  keysOf [
    key
    "${key}\n"
    { inherit key; }
  ] == lib.replicate 3 "restrict,pty,port-forwarding ${key}";
assert
  keysOf [
    {
      inherit key;
      from = [
        "10.0.0.0/8"
        "fd00::/8"
      ];
    }
  ] == [ ''from="10.0.0.0/8,fd00::/8",restrict,pty,port-forwarding ${key}'' ];
assert lib.all (bad: refused (keysOf [ bad ])) [
  "command=\"sh\" ${key}"
  "agent-forwarding,${key}"
  "${key}\nssh-ed25519 AAAA"
  "ssh-ed25519"
  ""
  {
    inherit key;
    from = [ ''10.0.0.1",command="sh'' ];
  }
  {
    inherit key;
    from = [ "10.0.0.1,*" ];
  }
];
pkgs.runCommand "tmux-harness-modules"
  {
    nativeBuildInputs = [
      pkgs.openssh
      pkgs.python3
    ];
    plain = sshConfig { build.destination = "alice@build.example.org"; };
    three = sshConfig {
      build = {
        destination = "build.example.org";
        fallbacks = [
          "127.0.0.1"
          "bob@last.example.org"
        ];
      };
    };
  }
  ''
    config() { grep -o '/nix/store/[^ "]*-ssh_config' <<< "$1" | head -1; }
    echo "== without fallbacks there is nothing of them"
    [[ $plain == *build=alice@build.example.org* ]]
    ! grep -E 'Match|HostName|HostKeyAlias' "$(config "$plain")"

    echo "== with them, the first that answers is taken"
    [[ $three == *build=build* ]]
    export RUNTIME_DIRECTORY=$TMPDIR CREDENTIALS_DIRECTORY=$TMPDIR
    python3 - > port << 'EOF' &
    import socket, time
    s = socket.create_server(("127.0.0.1", 0))
    print(s.getsockname()[1], flush=True)
    time.sleep(600)
    EOF
    server=$!
    until [[ -s port ]]; do sleep 0.1; done
    # Another user of the port: not the one ssh would talk to
    goes() { ssh -G -F "$(config "$three")" -p "$1" build | grep -E '^(user|hostname|hostkeyalias) ' | sort | tr '\n' ' '; }
    [[ $(goes "$(< port)") == "hostkeyalias build.example.org hostname 127.0.0.1 user alice " ]]
    kill $server
    [[ $(goes "$(< port)") == "hostkeyalias build.example.org hostname last.example.org user bob " ]]

    echo "== a connection that is open is not asked about"
    python3 -c 'import socket; socket.socket(socket.AF_UNIX).bind("build.ctl")'
    [[ $(goes "$(< port)") == "hostkeyalias build.example.org hostname build.example.org user alice " ]]
    touch $out
  ''
