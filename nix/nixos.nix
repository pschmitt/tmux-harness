# services.tmux-harness for NixOS: the daemon as a user service, and the web UI
# with its sandbox, sign-in and, if wanted, nginx in front. See docs/nix.md.
self:
{
  config,
  lib,
  pkgs,
  ...
}:
let
  inherit (lib) mkOption types;
  cfg = config.services.tmux-harness;
  inherit (cfg) web speech;
  common = import ./options.nix { inherit self lib pkgs; };
  json = pkgs.formats.json { };

  configured = common.settings cfg != { };
  oidc = web.auth == "oidc";
  remotes = lib.attrNames web.remotes;
  mosh = lib.filter (name: web.remotes.${name}.mosh) remotes;
  fonts = lib.filterAttrs (_: file: file != null) web.terminal.fonts;

  # A key in the store could be read by everybody. Its options are strings, since
  # a Nix path would be copied there
  secret =
    description:
    mkOption {
      type = types.nullOr types.str;
      default = null;
      inherit description;
    };
  secrets = lib.filterAttrs (_: file: file != null) {
    session-key = web.sessionKeyFile;
    ssh-key = web.ssh.keyFile;
  };

  # `user@host` in two
  hostOf = destination: lib.last (lib.splitString "@" destination);
  userOf =
    destination:
    let
      user = lib.removeSuffix "@${hostOf destination}" destination;
    in
    lib.optionalString (user != destination) "User ${user}\n";
  answers = pkgs.writeShellScript "tmux-harness-web-answers" ''
    # Whether to go to HOST:PORT for NAME. Over a connection that is open ssh goes nowhere,
    # but reads its configuration all the same: no need to ask then.
    [[ -S "$RUNTIME_DIRECTORY/$1.ctl" ]] && exit 0
    exec ${lib.getExe' pkgs.coreutils "timeout"} 3 ${pkgs.runtimeShell} -c 'exec 3<>"/dev/tcp/$0/$1"' "$2" "$3" 2>/dev/null
  '';
  # Every destination but the last is asked, in their order, until one answers. `host` stops
  # matching as soon as there is a HostName, so no more are asked. It is one host with one key,
  # known under its first destination.
  ways =
    name: r:
    let
      all = [ r.destination ] ++ r.fallbacks;
      key = hostOf r.destination;
      to = destination: ''
        ${userOf destination}HostName ${hostOf destination}
        HostKeyAlias ${key}
      '';
    in
    lib.concatMapStrings (destination: ''
      Match originalhost ${name} host ${name} exec "${answers} ${name} ${hostOf destination} %p"
      ${to destination}'') (lib.init all)
    + ''
      Match originalhost ${name} host ${name}
      ${to (lib.last all)}'';
  withFallbacks = lib.filterAttrs (_: r: r.fallbacks != [ ]) web.remotes;

  sshConfig = pkgs.writeText "tmux-harness-web-ssh_config" ''
    ${web.ssh.extraConfig}
    ${lib.concatStrings (lib.mapAttrsToList ways withFallbacks)}Host *
      User ${cfg.user}
      IdentityFile ''${CREDENTIALS_DIRECTORY}/ssh-key
      IdentitiesOnly yes
      IdentityAgent none
      PreferredAuthentications publickey
      StrictHostKeyChecking yes
      GlobalKnownHostsFile /etc/ssh/ssh_known_hosts
      UserKnownHostsFile /dev/null
      UpdateHostKeys no
      ForwardAgent no
      ForwardX11 no
      PermitLocalCommand no
      StreamLocalBindMask 0177
  '';

  flag =
    name: value:
    lib.optionals (value != null) [
      name
      value
    ];
  flags = name: lib.concatMap (flag name);
  args =
    flags "--host" web.hostNames
    ++ flags "--user" (lib.optionals (web.auth != "none") web.allowedUsers)
    ++ lib.optionals oidc [
      "--oidc-issuer"
      web.oidc.issuer
      "--oidc-client"
      web.oidc.clientId
      "--oidc-group"
      web.oidc.group
      "--oidc-group-scope"
      web.oidc.groupScope
    ]
    ++ lib.optional web.appSignIn "--app-sign-in"
    ++ lib.optionals oidc [
      "--session-days"
      (toString web.sessionDays)
    ]
    ++ flag "--name" web.name
    ++ flag "--unnamed" web.unnamed
    ++ flag "--peer" web.peer
    ++ flags "--remote" (
      # With fallbacks, `ways` above has the destinations
      lib.mapAttrsToList (
        name: r: "${name}=${if r.fallbacks == [ ] then r.destination else name}"
      ) web.remotes
    )
    ++ flags "--mosh" mosh
    ++ lib.optionals (remotes != [ ]) [
      "--ssh"
      "ssh -F ${sshConfig}"
    ]
    ++ lib.optionals (web.looks != { }) [
      "--host-looks"
      "${json.generate "tmux-harness-web-looks.json" (
        lib.mapAttrs (_: lib.filterAttrs (_: value: value != null)) web.looks
      )}"
    ]
    ++ flags "--terminal-font" (lib.mapAttrsToList (style: file: "${style}=${file}") fonts)
    ++ lib.optionals (web.terminal.keys != null) [
      "--terminal-keys"
      "${json.generate "tmux-harness-web-keys.json" web.terminal.keys}"
    ]
    ++ flag "--speech" (
      if web.speechHost != null then
        "${web.speechHost}:${speech.socket}"
      else if speech.enable then
        speech.socket
      else
        null
    )
    ++ web.extraArgs;

  # The user's id may only be known once it runs
  start = pkgs.writeShellScript "tmux-harness-web" ''
    XDG_RUNTIME_DIR="/run/user/$(${lib.getExe' pkgs.coreutils "id"} -u)"
    export XDG_RUNTIME_DIR
    export TMUX_TMPDIR=${
      if cfg.tmuxTmpdir == null then ''"$XDG_RUNTIME_DIR"'' else lib.escapeShellArg cfg.tmuxTmpdir
    }
    ${lib.optionalString (web.sessionKeyFile != null) ''
      set -- --session-key "$CREDENTIALS_DIRECTORY/session-key" "$@"
    ''}
    exec ${lib.getExe' cfg.package "tmux-harness-web"} "$@"
  '';
in
{
  _file = ./nixos.nix;

  options.services.tmux-harness = lib.recursiveUpdate common.options {
    user = mkOption {
      type = types.str;
      example = "alice";
      description = "The user whose tmux panes are watched.";
    };

    tmuxTmpdir = {
      default = if config.programs.tmux.enable && config.programs.tmux.secureSocket then null else "/tmp";
      defaultText = lib.literalExpression ''
        if config.programs.tmux.enable && config.programs.tmux.secureSocket then null else "/tmp"
      '';
    };

    gatewayKeys = mkOption {
      type = types.listOf (
        types.coercedTo types.str (key: { key = lib.trim key; }) (
          types.submodule {
            options = {
              key = mkOption {
                # Nothing before the key type, where sshd reads options, and one line
                type = types.strMatching "(sk-)?(ssh|ecdsa)-[a-z0-9@.-]+ [A-Za-z0-9+/]+=*( [^\n\r]*)?";
                description = "The public key.";
              };
              from = mkOption {
                type = types.listOf (types.strMatching "!?[A-Za-z0-9.:*?_/%-]+");
                default = [ ];
                example = [ "10.0.0.0/8" ];
                description = "Addresses, networks or patterns it is taken from, as `from=` of `sshd`. Empty: from everywhere.";
              };
            };
          }
        )
      );
      default = [ ];
      example = [
        "ssh-ed25519 AAAA… web@desk"
        {
          key = "ssh-ed25519 AAAA… web@nas";
          from = [ "100.64.0.0/10" ];
        }
      ];
      description = ''
        Public SSH keys of the web UIs on other hosts that show this one too. Each may open
        terminals and reach the daemon as `user`, which is as much as a login.
      '';
    };

    speech = {
      enable = lib.mkEnableOption ''
        speech to text on this host, for dictation in the web UI (docs/speech.md). It fetches a
        model of 740 MB, and takes no memory while nobody speaks. The web UI of this host offers it;
        that of another one does with its `web.speechHost`'';

      package = mkOption {
        type = types.package;
        default = self.packages.${pkgs.stdenv.hostPlatform.system}.tmux-harness-speech;
        defaultText = lib.literalMD "the flake's `tmux-harness-speech`";
        description = "The program that runs the model.";
      };

      model = mkOption {
        type = types.path;
        default = pkgs.fetchurl {
          url = "https://huggingface.co/handy-computer/parakeet-ultra-gguf/resolve/39eeb55181f0d354fd934f06e92fd8d5037fed8e/parakeet-ultra-Q8_0.gguf";
          hash = "sha256-AHpZdh6SWHefGJ3zlrUNErg7tbeeZt9LlVwjDS8qClk=";
          meta.license = lib.licenses.cc-by-40;
        };
        defaultText = lib.literalMD "Parakeet Ultra with 8 bits (CC BY 4.0), 25 European languages";
        description = "A GGUF file for transcribe.cpp, of a model that gives words their times.";
      };

      threads = mkOption {
        type = types.ints.between 1 256;
        default = 4;
        description = "How many processors it may use while somebody speaks, and no more.";
      };

      languages = mkOption {
        type = types.listOf types.str;
        default = [ ];
        example = [ "de" ];
        description = "The language when the page names none. Several, or none: the model finds out.";
      };

      idleMinutes = mkOption {
        type = types.ints.between 1 1440;
        default = 10;
        description = "It ends after so long without anybody, and starts again with the next one.";
      };

      memoryMax = mkOption {
        type = types.str;
        default = "3G";
        description = "The most memory it may take (`MemoryMax` of systemd).";
      };

      command = mkOption {
        type = types.nullOr (types.listOf types.str);
        default = null;
        example = lib.literalExpression ''[ "''${pkgs.my-recognizer}/bin/serve" ]'';
        description = ''
          Another program instead, which speaks the protocol of docs/speech.md on the socket that
          systemd passes. `package`, `model`, `languages` and `idleMinutes` are not used then.
        '';
      };

      socket = mkOption {
        type = types.str;
        default = "/run/tmux-harness-speech.sock";
        description = "Where it listens, for `user` alone; the same on this host and `web.speechHost`.";
      };
    };

    web = {
      enable = lib.mkEnableOption ''
        the web UI, on a Unix socket. Whoever gets in can run commands as `user`, here and on
        all `remotes`'';

      hostNames = mkOption {
        type = types.listOf types.str;
        default = [ ];
        example = [ "agents.example.org" ];
        description = "Names the page is opened under; requests for others are refused. Loopback names always work.";
      };

      socket = mkOption {
        type = types.str;
        default = "/run/tmux-harness-web.sock";
        description = "The Unix socket it listens on, for a reverse proxy.";
      };

      socketUser = mkOption {
        type = types.str;
        default = if web.nginx.enable then config.services.nginx.user else cfg.user;
        defaultText = lib.literalMD "nginx's user with `web.nginx.enable`, else `user`";
        example = lib.literalExpression "config.services.caddy.user";
        description = "Who may open the socket: the user of the reverse proxy.";
      };

      auth = mkOption {
        type = types.enum [
          "oidc"
          "proxy"
          "none"
        ];
        default = "oidc";
        description = ''
          Who signs people in:

          - `oidc`: the web UI itself, with the OpenID Connect provider of `web.oidc`.
          - `proxy`: a login proxy of yours in front, which must set `Remote-User` itself so
            that no client can.
          - `none`: nobody. Only `user` may open the socket then, for instance through
            `ssh -L`.
        '';
      };

      allowedUsers = mkOption {
        type = types.listOf types.str;
        default = [ cfg.user ];
        defaultText = lib.literalExpression "[ config.services.tmux-harness.user ]";
        description = ''
          Users let in, by `preferred_username` (`oidc`) or `Remote-User` (`proxy`). Empty lets
          in everybody of the group.
        '';
      };

      oidc = {
        issuer = mkOption {
          type = types.nullOr types.str;
          default = null;
          example = "https://id.example.org";
          description = "URL of the provider.";
        };
        clientId = mkOption {
          type = types.str;
          default = "tmux-harness";
          description = "A public client with PKCE and the redirect URI `https://HOSTNAME/auth/callback`.";
        };
        group = mkOption {
          type = types.nullOr types.str;
          default = null;
          example = "tmux-harness-users";
          description = "The group a user must be in.";
        };
        groupScope = mkOption {
          type = types.str;
          default = "groups";
          description = "The scope that puts the groups into the ID token (Kanidm's short names: `groups_name`).";
        };
      };

      sessionDays = mkOption {
        type = types.ints.between 1 365;
        default = 30;
        description = ''
          How many days a sign-in lasts, with `auth = "oidc"`. Whoever loses the group at the
          provider keeps the page for as long, unless `allowedUsers` names them no more.
        '';
      };

      appSignIn = mkOption {
        type = types.bool;
        default = false;
        description = ''
          Whether the Android app (docs/android.md) may sign in, through the phone's browser and
          the provider. It gets the whole page, terminals included. Needs `auth = "oidc"`.
        '';
      };

      sessionKeyFile = secret ''
        File with the key that signs the sessions: 32 random bytes. Without one, it is made
        in `/var/lib/tmux-harness-web`. Two gateways need the same.
      '';

      remotes = mkOption {
        type = types.attrsOf (
          types.submodule (
            { name, ... }:
            {
              options = {
                destination = mkOption {
                  type = types.str;
                  default = name;
                  example = "alice@build.example.org";
                  description = "What `ssh` takes.";
                };
                fallbacks = mkOption {
                  type = types.listOf (types.strMatching "([A-Za-z0-9._-]+@)?[A-Za-z0-9.:_-]+");
                  default = [ ];
                  example = [ "build.vpn.example.org" ];
                  description = ''
                    Other addresses of the same host, `HOST` or `USER@HOST`, for when
                    `destination` does not answer within three seconds: the first that does is
                    taken, the last one unasked. Its key is looked up as that of `destination`.
                  '';
                };
                mosh = lib.mkEnableOption "mosh for the terminals of this host (it needs mosh and open UDP ports there)";
              };
            }
          )
        );
        default = { };
        example = lib.literalExpression ''{ build.destination = "build.example.org"; }'';
        description = "Other hosts to show, each with a tmux-harnessd of its own. Reached with SSH.";
      };

      ssh = {
        keyFile = secret ''
          File with the private SSH key for `remotes`, without a passphrase. The hosts take its
          public key with `gatewayKeys`, and theirs must be in `programs.ssh.knownHosts`.
        '';
        extraConfig = mkOption {
          type = types.lines;
          default = "";
          description = "`ssh_config` lines that come before the module's own, and so win.";
        };
      };

      name = mkOption {
        type = types.nullOr types.str;
        default = if config.networking.hostName == "" then null else config.networking.hostName;
        defaultText = lib.literalExpression "config.networking.hostName";
        description = "What the page calls this host.";
      };

      unnamed = mkOption {
        type = types.nullOr types.str;
        default = null;
        description = "With two gateways: the preferred one, `name` or `peer`, the same on both (docs/web.md, \"Two gateways\").";
      };

      peer = mkOption {
        type = types.nullOr types.str;
        default = null;
        description = "With two gateways: the one of `remotes` that has the other.";
      };

      speechHost = mkOption {
        type = types.nullOr types.str;
        default = null;
        example = "build";
        description = "The one of `remotes` that turns speech into text, with `speech.enable` there. Not needed for this host.";
      };

      looks = mkOption {
        type = types.attrsOf (
          types.submodule {
            options = {
              color = mkOption {
                type = types.nullOr types.str;
                default = null;
                description = "`#rrggbb`, the number of a terminal colour or its name.";
              };
              icon = mkOption {
                type = types.nullOr types.str;
                default = null;
                description = "A name such as `laptop` or `server`, or a character of a Nerd Font.";
              };
            };
          }
        );
        default = { };
        example = {
          desk = {
            color = "#0b87ca";
            icon = "desktop";
          };
        };
        description = "Icons and colours of the hosts, by `name` and the names in `remotes`.";
      };

      terminal = {
        fonts = lib.genAttrs [ "regular" "bold" "italic" "bold-italic" ] (
          style:
          mkOption {
            type = types.nullOr types.path;
            default = null;
            description = "Font file for ${style} text in terminals (woff2, woff, otf or ttf).";
          }
        );
        keys = mkOption {
          type = types.nullOr json.type;
          default = null;
          example = {
            keys = [
              [
                "ESC"
                "CTRL"
                "TAB"
              ]
            ];
          };
          description = "Keys below a terminal on a touch screen (docs/web.md).";
        };
      };

      extraArgs = mkOption {
        type = types.listOf types.str;
        default = [ ];
        description = "Further arguments of `tmux-harness-web`. They are not checked: `--user` for example lets in more people.";
      };

      nginx.enable = lib.mkEnableOption ''
        a virtual host of nginx for `hostNames`. It serves HTTPS only: set `enableACME`,
        `useACMEHost` or a certificate in `services.nginx.virtualHosts` for the first name'';
    };
  };

  config = lib.mkIf cfg.enable (
    lib.mkMerge [
      {
        assertions = [
          {
            # The module itself mentions them, so they are always in the set
            assertion =
              let
                user = config.users.users.${cfg.user};
              in
              user.isNormalUser || user.isSystemUser || cfg.user == "root";
            message = "services.tmux-harness.user: there is no user `${cfg.user}` in users.users.";
          }
        ];

        environment = {
          systemPackages = [ cfg.package ];
          # `tmux-harness pick` and `resume` read it as well
          etc."tmux-harness/config.toml" = lib.mkIf configured { source = common.configFile cfg; };
          sessionVariables = lib.mkIf configured {
            TMUX_HARNESS_CONFIG = "/etc/tmux-harness/config.toml";
          };
        };

        users.users.${cfg.user} = {
          openssh.authorizedKeys.keys = map (
            { key, from }:
            lib.optionalString (from != [ ]) ''from="${lib.concatStringsSep "," from}",''
            + "restrict,pty,port-forwarding ${key}"
          ) cfg.gatewayKeys;
          # The web UI needs the daemon also while nobody is logged in
          linger = lib.mkIf (web.enable || cfg.gatewayKeys != [ ]) (lib.mkDefault true);
        };

        systemd.user.services.tmux-harnessd = {
          description = "tmux-harness agent daemon";
          wantedBy = [ "default.target" ];
          unitConfig.ConditionUser = cfg.user;
          environment =
            lib.mapAttrs (_: lib.mkForce) (
              common.environment cfg [
                "/run/wrappers/bin"
                "%h/.nix-profile/bin"
                "%h/.local/state/nix/profile/bin"
                "/etc/profiles/per-user/%u/bin"
                "%h/.local/bin"
                "/run/current-system/sw/bin"
              ]
            )
            // lib.optionalAttrs configured {
              TMUX_HARNESS_CONFIG = "${common.configFile cfg}";
            };
          serviceConfig = common.service // {
            ExecStart = common.command cfg;
          };
        };
      }

      (lib.mkIf speech.enable {
        systemd = {
          sockets.tmux-harness-speech = {
            description = "Speech to text for tmux-harness, socket";
            wantedBy = [ "sockets.target" ];
            socketConfig = {
              ListenStream = speech.socket;
              SocketUser = cfg.user;
              SocketMode = "0600";
            };
          };
          # Started by the socket, and gone again when nobody speaks
          services.tmux-harness-speech = {
            description = "Speech to text for tmux-harness";
            requires = [ "tmux-harness-speech.socket" ];
            after = [ "tmux-harness-speech.socket" ];
            serviceConfig = {
              ExecStart = lib.escapeShellArgs (
                if speech.command != null then
                  speech.command
                else
                  [
                    (lib.getExe speech.package)
                    "--model"
                    "${speech.model}"
                    "--threads"
                    (toString speech.threads)
                    "--idle"
                    (toString speech.idleMinutes)
                  ]
                  ++ flags "--language" speech.languages
              );
              # All else on the host comes first
              Nice = 10;
              CPUWeight = 20;
              CPUQuota = "${toString (speech.threads * 100)}%";
              MemoryMax = speech.memoryMax;
              # What is said must not get to a disk
              MemorySwapMax = 0;
              LimitCORE = 0;
              DynamicUser = true;
              PrivateNetwork = true;
              RestrictAddressFamilies = [ "AF_UNIX" ];
              ProtectSystem = "strict";
              ProtectHome = true;
              PrivateTmp = true;
              PrivateDevices = true;
              ProtectProc = "invisible";
              ProtectClock = true;
              ProtectHostname = true;
              ProtectKernelLogs = true;
              ProtectKernelTunables = true;
              ProtectKernelModules = true;
              ProtectControlGroups = true;
              RestrictNamespaces = true;
              RestrictRealtime = true;
              NoNewPrivileges = true;
              CapabilityBoundingSet = "";
              LockPersonality = true;
              MemoryDenyWriteExecute = true;
              SystemCallArchitectures = "native";
              SystemCallFilter = [ "@system-service" ];
            };
          };
        };
      })

      (lib.mkIf web.enable {
        assertions = [
          {
            assertion = web.speechHost != null -> lib.elem web.speechHost remotes;
            message = "services.tmux-harness.web.speechHost has to be one of web.remotes. For this host set speech.enable.";
          }
          {
            assertion = oidc -> web.oidc.issuer != null && web.oidc.group != null;
            message = ''
              services.tmux-harness.web: whoever reaches the page can run commands as `${cfg.user}`, so somebody has to sign people in.
              Set web.oidc.issuer and web.oidc.group. With a login proxy of your own in front use web.auth = "proxy"; for yourself alone, over the Unix socket, web.auth = "none".'';
          }
          {
            assertion = web.appSignIn -> oidc;
            message = "services.tmux-harness.web.appSignIn needs web.auth = \"oidc\".";
          }
          {
            assertion = oidc && web.oidc.issuer != null -> lib.hasPrefix "https://" web.oidc.issuer;
            message = "services.tmux-harness.web.oidc.issuer has to be an https:// URL.";
          }
          {
            assertion = web.auth != "none" -> web.hostNames != [ ];
            message = "services.tmux-harness.web.hostNames is empty: name what the page is opened under.";
          }
          {
            assertion = web.auth == "proxy" -> web.allowedUsers != [ ];
            message = "services.tmux-harness.web.allowedUsers is empty: with web.auth = \"proxy\" that would let in everybody without a look at Remote-User.";
          }
          {
            assertion = web.nginx.enable -> oidc;
            message = "services.tmux-harness.web.nginx.enable needs web.auth = \"oidc\": this virtual host signs nobody in. With a login proxy, write your own.";
          }
          {
            assertion = web.auth == "none" -> web.socketUser == cfg.user;
            message = "services.tmux-harness.web.auth = \"none\" lets in whoever opens the socket, so web.socketUser has to stay `${cfg.user}`.";
          }
          {
            assertion = remotes != [ ] -> web.ssh.keyFile != null;
            message = "services.tmux-harness.web.remotes needs web.ssh.keyFile: the service does not see ~/.ssh.";
          }
          {
            assertion = lib.all (
              r: builtins.match "([A-Za-z0-9._-]+@)?[A-Za-z0-9.:_-]+" r.destination != null
            ) (lib.attrValues withFallbacks);
            message = "services.tmux-harness.web.remotes: with fallbacks, destination has to be HOST or USER@HOST.";
          }
          {
            assertion = !lib.elem web.name remotes;
            message = "services.tmux-harness.web.remotes: `${toString web.name}` is this host itself (web.name).";
          }
          {
            assertion = web.peer != null -> lib.elem web.peer remotes;
            message = "services.tmux-harness.web.peer has to be one of web.remotes.";
          }
          {
            assertion =
              web.peer != null
              ->
                lib.elem web.unnamed [
                  web.name
                  web.peer
                ]
                && web.unnamed != null;
            message = "services.tmux-harness.web.unnamed has to be web.name or web.peer, the same on both gateways.";
          }
          {
            assertion = web.peer != null -> web.sessionKeyFile != null;
            message = "services.tmux-harness.web.peer needs web.sessionKeyFile, with the same key on both gateways.";
          }
        ]
        ++ lib.mapAttrsToList (name: file: {
          assertion = lib.hasPrefix "/" file && !lib.hasPrefix builtins.storeDir file;
          message = "services.tmux-harness.web: the file of the ${name} is ${file}. It has to be an absolute path outside of the Nix store, which everybody can read.";
        }) secrets;

        systemd.sockets.tmux-harness-web = {
          description = "tmux-harness web UI socket";
          wantedBy = [ "sockets.target" ];
          socketConfig = {
            ListenStream = web.socket;
            SocketUser = web.socketUser;
            SocketMode = "0600";
          };
        };

        systemd.services.tmux-harness-web = {
          description = "tmux-harness web UI";
          # The terminals are clients of the user's tmux server, or over ssh of another host's
          path = [
            config.programs.ssh.package
            cfg.tmuxPackage
          ]
          ++ lib.optional (mosh != [ ]) pkgs.mosh;
          # Also without a visitor: it sends the notifications
          wantedBy = [ "multi-user.target" ];
          requires = [ "tmux-harness-web.socket" ];
          after = [ "tmux-harness-web.socket" ];
          serviceConfig = {
            ExecStart = lib.escapeShellArgs ([ start ] ++ args);
            LoadCredential = lib.mapAttrsToList (name: file: "${name}:${file}") secrets;
            User = cfg.user;
            # The ssh connections' sockets, and the one for the other gateway
            RuntimeDirectory = "tmux-harness-web";
            RuntimeDirectoryMode = "0700";
            # Session key, paired apps, notifications, moves
            StateDirectory = "tmux-harness-web";
            StateDirectoryMode = "0700";
            Restart = "on-failure";
            RestartSec = "5s";
            # Unix sockets (the proxy's, the daemon's, tmux's), the provider and ssh
            RestrictAddressFamilies = [
              "AF_UNIX"
              "AF_INET"
              "AF_INET6"
            ];
            InaccessiblePaths = [ "-/home" ];
            ProtectSystem = "strict";
            # tmux's socket may be in /tmp
            PrivateTmp = cfg.tmuxTmpdir == null;
            PrivateDevices = true;
            ProtectKernelTunables = true;
            ProtectKernelModules = true;
            ProtectControlGroups = true;
            NoNewPrivileges = true;
            CapabilityBoundingSet = "";
            LockPersonality = true;
            MemoryDenyWriteExecute = true;
            SystemCallArchitectures = "native";
          };
        };
      })

      (lib.mkIf (web.enable && web.nginx.enable && web.hostNames != [ ]) {
        services.nginx = {
          enable = true;
          virtualHosts.${lib.head web.hostNames} = {
            serverAliases = lib.tail web.hostNames;
            # The session's cookie must not travel in the clear
            forceSSL = lib.mkDefault true;
            locations = {
              "/" = {
                proxyPass = "http://unix:${web.socket}";
                proxyWebsockets = true;
                recommendedProxySettings = true;
                extraConfig = ''
                  # Live conversations stay open
                  proxy_read_timeout 1h;
                  proxy_send_timeout 1h;
                  proxy_buffering off;
                  # Files for the agents
                  client_max_body_size 250m;
                ''
                + lib.optionalString (web.peer != null) ''
                  # The gateway is gone, unlike its own 502 for a host that is off: tells the
                  # load balancer to ask the other one
                  error_page 502 504 =504 /gone;
                '';
              };
              "= /gone" = lib.mkIf (web.peer != null) {
                return = "504";
                extraConfig = "internal;";
              };
            };
          };
        };
      })
    ]
  );
}
