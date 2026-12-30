# Nix

The flake has the package, a NixOS module and a Home Manager module. Both
modules call themselves `services.tmux-harness` and share their options for the
daemon; the web UI needs NixOS.

## Which one

| | NixOS module | Home Manager module |
| --- | --- | --- |
| Daemon and command-line tools | for the user you name | for you |
| Settings (`config.toml`) | `/etc/tmux-harness/config.toml` | `~/.config/tmux-harness/config.toml` |
| Hooks and the like of the agents | add them [yourself](#without-home-manager) | [set up](#integrations) |
| Web UI, behind nginx or another proxy | yes | no |
| Other distributions | no | yes |

There is one daemon per tmux server. With both modules (NixOS for the web UI, Home
Manager for the [integrations](#integrations)), the user service of Home Manager
takes the place of the system's, which has the same name. Put `settings` only in
Home Manager then.

## The daemon

On NixOS:

```nix
{
  inputs.tmux-harness.url = "github:pschmitt/tmux-harness";

  outputs = { nixpkgs, tmux-harness, ... }: {
    nixosConfigurations.desk = nixpkgs.lib.nixosSystem {
      modules = [
        ./configuration.nix
        tmux-harness.nixosModules.default
        {
          services.tmux-harness = {
            enable = true;
            user = "alice";
          };
        }
      ];
    };
  };
}
```

With Home Manager, import `tmux-harness.homeManagerModules.default`:

```nix
{
  services.tmux-harness.enable = true;
}
```

That also connects the agents you have enabled there, see
[Integrations](#integrations). `tmux-harness doctor` says what is missing.

**The tmux server.** The daemon has to look for it in the right directory. With
`programs.tmux.enable` in the same configuration that is worked out. If your
tmux comes from somewhere else and `echo $TMUX_TMPDIR` prints your runtime
directory (`/run/user/…`), set `tmuxTmpdir = null`.

**Agents** are found in the profiles of the user, in `~/.local/bin` and in
`extraPackages`.

### Agents, models and usage

Variants of agents and how agents look, by id:

```nix
services.tmux-harness = {
  agents = {
    claude-team = {
      order = 1; # variants before their plain agent
      kind = "claude";
      label = "Claude Team";
      color = "#8b5cf6";
      command = "claude-team";
      env.CLAUDE_CONFIG_DIR = "*/team";
      configDir = "~/.config/claude-team";
      models = [ { id = "opus"; label = "Opus"; } ];
      usage.pace.homeassistant = "sensor.claude_team_pace";
    };
    codex.color = "#48cdb9"; # the rest stays as it is
  };
  homeAssistant = {
    url = "https://ha.example.org";
    tokenFile = "/run/secrets/home-assistant-token";
  };
};
```

An agent has `enable`, `order`, `kind`, `label`, `icon`, `color`, `processes`,
`paneAgent`, `args`, `env`, `command`, `configDir`, `models`, `defaultModel` and
`usage.{pace,weekly}.homeassistant`; what they mean is in
[Design](design.md#configuration). Several modules can add to one agent, and
`enable = false` leaves it out. All other settings of `config.toml` go into
`settings`, which wins; `settings.agents` still works and comes last.

### Is it well?

`tmux-harness health` asks the daemon and `tmux-harness health --web` the web UI,
each for ten seconds at most (`--timeout`): one line, and 0 or 1. systemd restarts what
ends; a monitor with these also notices what hangs. With Monit on NixOS:

```nix
{ config, lib, ... }:
let
  health = "${lib.getExe' config.services.tmux-harness.package "tmux-harness"} health";
in
{
  services.monit.config = ''
    check program tmux-harness-web with path "${health} --web"
      if status != 0 for 3 cycles then alert
    check program tmux-harnessd with path "${health} --socket /run/user/1000/tmux-harness/default.sock"
      if status != 0 for 3 cycles then alert
  '';
}
```

It runs as root here, which may open both sockets. The module sets up no monitor itself.

## The web UI

**Whoever reaches the page can run commands as `user`.** So it does not start
without a way to sign in, listens on a Unix socket only, and the module refuses
combinations that would let in others.

For yourself alone, without a proxy:

```nix
services.tmux-harness.web = {
  enable = true;
  auth = "none"; # only `user` may open the socket
};
```

From another machine, `ssh -L 8080:/run/tmux-harness-web.sock desk` and open
`http://localhost:8080`.

A full setup, with OpenID Connect, nginx and a second host:

```nix
# On desk
{
  services.tmux-harness = {
    enable = true;
    user = "alice";

    web = {
      enable = true;
      hostNames = [ "agents.example.org" ];
      oidc = {
        issuer = "https://id.example.org";
        group = "tmux-harness-users";
      };
      nginx.enable = true;

      remotes.build.destination = "build.example.org";
      ssh.keyFile = "/run/secrets/tmux-harness-ssh-key";
      looks = {
        desk.icon = "desktop";
        build = {
          icon = "server";
          color = "#0b87ca";
        };
      };
    };
  };

  services.nginx.virtualHosts."agents.example.org".enableACME = true;
  networking.firewall.allowedTCPPorts = [ 80 443 ];
  # From /etc/ssh/ssh_host_ed25519_key.pub of build
  programs.ssh.knownHosts."build.example.org".publicKey = "ssh-ed25519 AAAA…";
}

# On build
{
  services.openssh.enable = true;
  services.tmux-harness = {
    enable = true;
    user = "alice";
    gatewayKeys = [
      {
        key = "ssh-ed25519 AAAA… tmux-harness-web@desk";
        from = [ "10.0.0.0/8" ]; # optional: only from there
      }
    ];
  };
}
```

- **The provider** needs a public client `tmux-harness` with PKCE and the
  redirect URI `https://agents.example.org/auth/callback`, and the groups in the
  ID token. The name there (`preferred_username`) has to be `alice`, or set
  `web.allowedUsers`.
- **The SSH key** has no passphrase: `ssh-keygen -t ed25519 -N ''`. On the other
  host it opens terminals and reaches sockets, nothing else, and with `from` only
  from those addresses.
- **A second way** to a host, for instance through another VPN:
  `web.remotes.build.fallbacks = [ "build.other.example.org" ]`. A destination that
  does not answer on its SSH port within three seconds is skipped, and the last one
  is taken unasked. The host key is looked up under the first name for all of them.
- **Reach.** The module opens no firewall port. Keep the page on a private
  network or VPN, for instance with `allow` and `deny` in the virtual host's
  `extraConfig`.
- **Another proxy** than nginx: set `web.socketUser` to its user and pass on to
  the Unix socket as [Web UI](web.md#running-it) says.

**Secrets** are paths of files outside of the Nix store, from sops-nix, agenix or
by hand, and may belong to root. systemd gives them to the service.

**Two gateways** under one address ([Web UI](web.md#two-gateways)) need, on
both hosts, `web.peer`, the same `web.unnamed` and the same
`web.sessionKeyFile` (`head -c 32 /dev/urandom`). The nginx virtual host then
answers 504 when its gateway is gone.

**Speech to text** for the page's dictation, on a processor of yours instead of the
phone's service: `speech.enable = true`. It is off by default, and then nothing of it is fetched. See
[Speech to text](speech.md).

## Integrations

The Home Manager module connects the agents and tmux to the daemon. It touches
only programs that are enabled there (`programs.claude-code`, `programs.codex`,
`programs.antigravity-cli`, `programs.tmux` or a [file for tmux](#your-own-tmuxconf)), adds to your own hooks and
settings, and leaves no trace of what is switched off. Everything is below
`services.tmux-harness.integrations`; `enable = false` switches all of it off.

| Switch | Default | What it does | Without it |
| --- | --- | --- | --- |
| `claude.hooks` | on | [Hooks](claude-hooks.md) in `programs.claude-code.settings` | states and dialogs are read from the screen and the transcript, less exactly |
| `claude.statusline` | on | passes the status line's data to the daemon; your own command still draws the line | no context, limits and cost from Claude's status line |
| `claude.allowBashInBypass` | off | the hook **answers for you** when Claude asks about Bash in bypass mode ([details](claude-hooks.md#bash-questions-in-bypass-mode)) | you are asked |
| `codex.hooks` | on | hooks in `programs.codex.hooks`; trust them once with `/hooks` in Codex | states come from Codex's app-server alone, or from its files |
| `codex.appServer` | off | the app-server starts from `programs.codex.package`, not from a store path that Codex remembers | after a garbage collection Codex may say "daemon executable not found" |
| `agy.hooks` | on | hooks in `~/.gemini/config/hooks.json`, also one at the start of a session | states come from its server or its reports (next line), and an agy that was only opened may show late |
| `agy.wrapper` | on | `agy` starts with `AGY_CLI_OSC7501=on` and a new `ANTIGRAVITY_SERVER_CSRF_TOKEN`; no other flag or variable changes | questions and permissions are read from the screen and answered with keys |
| `tmux.passthrough` | off | `allow-passthrough on`: images in terminals. Output of programs can then reach your terminal past tmux | no images from programs in tmux |
| `tmux.pickKey` | `null` | the key after the prefix that opens the [session picker](pick.md), such as `"b"` | bind it yourself |
| `tmux.kittyFocus` | off | three hooks that mark the kitty window of each client, so that the picker of another host can [focus it](pick.md#focusing-a-kitty-window) | the picker opens a window for the host |
| `tmux.configFile` | `null` | where the lines of `tmux.*` go instead of `programs.tmux.extraConfig` | with `programs.tmux.enable`, there |

- **Files you keep yourself** are not overwritten. With an empty
  `programs.claude-code.settings` the module leaves `settings.json` alone and
  warns. If `~/.codex/hooks.json` or `~/.gemini/config/hooks.json` exists, Home
  Manager stops and names it: move it away (`home-manager switch -b backup`) or
  switch the integration off. The exception is `codex.appServer`: it replaces
  `~/.codex/packages/standalone/current/codex`, which Codex writes itself.
- **OpenCode** needs nothing: the daemon finds its server.
- **`resume`** and the variants of agents read `settings.agents`, as the daemon does.
- **[Topics](design.md#topics)** need a line in your agents' instructions, for
  instance: "Set the topic of the conversation with `tmux-harness topic TEXT`".

### Your own tmux.conf

Without `programs.tmux`, let the module write a file and read it from yours:

```nix
services.tmux-harness.integrations.tmux = {
  pickKey = "b";
  kittyFocus = true;
  configFile = "tmux/tmux-harness.conf";
};
```

```tmux
source-file -q ~/.config/tmux/tmux-harness.conf
```

### Without Home Manager

The flake's `lib` has the same pieces:

```nix
{
  # The hooks as attribute sets, for settings.json, hooks.json or requirements.toml
  claude = tmux-harness.lib.claudeHooks { };
  codex = tmux-harness.lib.codexHooks { };
  agy = tmux-harness.lib.agyHooks { };
  # One of them beside your own hooks, for instance in Codex's requirements.toml
  both = tmux-harness.lib.mergeHooks [ myHooks (tmux-harness.lib.codexHooks { }) ];
  # Lines for tmux.conf
  tmux = tmux-harness.lib.tmuxConfig { pickKey = "b"; kittyFocus = true; };
  # Around a status line of your own
  statusLine = tmux-harness.lib.claudeStatusLine { own.command = "my-status-line"; };
  # The wrapped agy, for environment.systemPackages
  package = tmux-harness.lib.wrapAgy {
    inherit pkgs;
    package = pkgs.antigravity-cli;
  };
}
```

For all but `wrapAgy` and `mergeHooks`, `command` names another `tmux-harness` than the one in
`PATH`.

## Options

All below `services.tmux-harness`. What is empty, `null` or off leaves no trace in what the
modules write. The modules' source has their full
descriptions.

| Option | Default | |
| --- | --- | --- |
| `enable` | `false` | the daemon |
| `user` | | whose tmux it watches (NixOS only) |
| `package`, `tmuxPackage` | the flake's, nixpkgs' | the programs |
| `tmuxTmpdir` | from `programs.tmux` | `$TMUX_TMPDIR` of the tmux server; `null` is the runtime directory |
| `agents` | `{ }` | variants of agents, looks, models and usage sensors ([above](#agents-models-and-usage)) |
| `agents.NAME.enable` | `true` | `false` leaves the entry out |
| `homeAssistant.url`, `.urlFile`, `.tokenFile` | `null` | where the sensors are read |
| `settings` | `{ }` | the rest of `config.toml` ([Design](design.md#configuration)) |
| `extraPackages`, `environment`, `extraArgs` | | more for the daemon's `PATH`, environment and command line |
| `integrations` | see [above](#integrations) | hooks, wrappers and tmux settings (Home Manager only) |
| `gatewayKeys` | `[ ]` | SSH keys of web UIs elsewhere that show this host: a string, or `{ key; from; }` (NixOS only, as all below) |
| `gatewayKeys.*.from` | `[ ]` | addresses the key is limited to; empty: none |
| `speech.enable` | `false` | [speech to text](speech.md) on this host, for dictation; fetches a model of 740 MB |
| `speech.threads`, `.memoryMax`, `.idleMinutes` | `4`, `"3G"`, `10` | the most it takes, and for how long after the last dictation |
| `speech.languages` | `[ ]` | the language when the page names none |
| `speech.package`, `.model`, `.command` | the flake's, Parakeet Ultra, `null` | another build, another model, or another program instead |
| `speech.socket` | `/run/tmux-harness-speech.sock` | where it listens, for `user` alone |
| `web.enable` | `false` | the web UI |
| `web.hostNames` | `[ ]` | names the page is opened under |
| `web.auth` | `"oidc"` | `"oidc"`, `"proxy"` (a login proxy sets `Remote-User`) or `"none"` |
| `web.oidc.issuer`, `.group` | | needed with `"oidc"` |
| `web.oidc.clientId`, `.groupScope` | `"tmux-harness"`, `"groups"` | |
| `web.appSignIn` | `false` | whether the [Android app](android.md) may sign in |
| `web.allowedUsers` | `[ user ]` | who is let in; empty: the whole group |
| `web.socket`, `web.socketUser` | `/run/tmux-harness-web.sock`, nginx or `user` | where it listens, and who may open it |
| `web.sessionDays` | `30` | how many days a sign-in lasts |
| `web.sessionKeyFile` | made at the first start | the key that signs the sessions |
| `web.remotes.NAME.destination`, `.mosh` | `NAME`, `false` | other hosts to show |
| `web.remotes.NAME.fallbacks` | `[ ]` | other addresses of the host, for when `destination` does not answer |
| `web.ssh.keyFile`, `web.ssh.extraConfig` | | how it reaches them |
| `web.name`, `web.unnamed`, `web.peer` | the host name | names, and two gateways |
| `web.speechHost` | `null` | the one of `web.remotes` that has `speech.enable`; not needed for this host |
| `web.looks.NAME.color`, `.icon` | | how the hosts look |
| `web.terminal.fonts.STYLE`, `web.terminal.keys` | | `regular`, `bold`, `italic`, `bold-italic`; the keys on a touch screen |
| `web.nginx.enable` | `false` | an HTTPS virtual host for `hostNames` |
| `web.extraArgs` | `[ ]` | more arguments, unchecked |

## Checks

`nix flake check` evaluates what the modules accept and refuse, tries every
integration with Home Manager and `tmux-harness doctor`, and boots two virtual
machines that use the NixOS module (`nix/test.nix`), which needs KVM to be quick.
