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

    settings.agents = [
      {
        id = "claude-team";
        kind = "claude";
        label = "Claude Team";
        command = "claude-team";
        env.CLAUDE_CONFIG_DIR = "*/team";
        config-dir = "~/.config/claude-team";
      }
    ];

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
    gatewayKeys = [ "ssh-ed25519 AAAA… tmux-harness-web@desk" ];
  };
}
```

- **The provider** needs a public client `tmux-harness` with PKCE and the
  redirect URI `https://agents.example.org/auth/callback`, and the groups in the
  ID token. The name there (`preferred_username`) has to be `alice`, or set
  `web.allowedUsers`.
- **The SSH key** has no passphrase: `ssh-keygen -t ed25519 -N ''`.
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

## Integrations

The Home Manager module connects the agents and tmux to the daemon. It touches
only programs that are enabled there (`programs.claude-code`, `programs.codex`,
`programs.antigravity-cli`, `programs.tmux`), adds to your own hooks and
settings, and leaves no trace of what is switched off. Everything is below
`services.tmux-harness.integrations`; `enable = false` switches all of it off.

| Switch | Default | What it does | Without it |
| --- | --- | --- | --- |
| `claude.hooks` | on | [Hooks](claude-hooks.md) in `programs.claude-code.settings` | states and dialogs are read from the screen and the transcript, less exactly |
| `claude.statusline` | on | passes the status line's data to the daemon; your own command still draws the line | no context, limits and cost from Claude's status line |
| `claude.allowBashInBypass` | off | the hook **answers for you** when Claude asks about Bash in bypass mode ([details](claude-hooks.md#bash-questions-in-bypass-mode)) | you are asked |
| `codex.hooks` | on | hooks in `programs.codex.hooks`; trust them once with `/hooks` in Codex | states come from Codex's app-server alone, or from its files |
| `codex.appServer` | off | the app-server starts from `programs.codex.package`, not from a store path that Codex remembers | after a garbage collection Codex may say "daemon executable not found" |
| `agy.hooks` | on | hooks in `~/.gemini/config/hooks.json` | states come from its server or its reports (next line) |
| `agy.wrapper` | on | `agy` starts with `AGY_CLI_OSC7501=on` and a new `ANTIGRAVITY_SERVER_CSRF_TOKEN`; no other flag or variable changes | questions and permissions are read from the screen and answered with keys |
| `tmux.passthrough` | off | `allow-passthrough on`: images in terminals. Output of programs can then reach your terminal past tmux | no images from programs in tmux |
| `tmux.pickKey` | `null` | the key after the prefix that opens the [session picker](pick.md), such as `"b"` | bind it yourself |

- **Files you keep yourself** are not overwritten. With an empty
  `programs.claude-code.settings` the module leaves `settings.json` alone and
  warns. If `~/.codex/hooks.json`, `~/.gemini/config/hooks.json` or, with
  `codex.appServer`, `~/.codex/packages/standalone/current/codex` exists, Home
  Manager stops and names it: move it away (`home-manager switch -b backup`) or
  switch the integration off.
- **OpenCode** needs nothing: the daemon finds its server.
- **`resume`** and the variants of agents read `settings.agents`, as the daemon does.
- **[Topics](design.md#topics)** need a line in your agents' instructions, for
  instance: "Set the topic of the conversation with `tmux-harness topic TEXT`".

### Without Home Manager

The flake's `lib` has the same pieces:

```nix
{
  # The hooks as attribute sets, for settings.json, hooks.json or requirements.toml
  claude = tmux-harness.lib.claudeHooks { };
  codex = tmux-harness.lib.codexHooks { };
  agy = tmux-harness.lib.agyHooks { };
  # Around a status line of your own
  statusLine = tmux-harness.lib.claudeStatusLine { own.command = "my-status-line"; };
  # The wrapped agy, for environment.systemPackages
  package = tmux-harness.lib.wrapAgy {
    inherit pkgs;
    package = pkgs.antigravity-cli;
  };
}
```

For all but `wrapAgy`, `command` names another `tmux-harness` than the one in
`PATH`.

## Options

All below `services.tmux-harness`. The modules' source has their full
descriptions.

| Option | Default | |
| --- | --- | --- |
| `enable` | `false` | the daemon |
| `user` | | whose tmux it watches (NixOS only) |
| `package`, `tmuxPackage` | the flake's, nixpkgs' | the programs |
| `tmuxTmpdir` | from `programs.tmux` | `$TMUX_TMPDIR` of the tmux server; `null` is the runtime directory |
| `settings` | `{ }` | `config.toml`: variants of agents, usage sources ([Design](design.md#configuration)) |
| `extraPackages`, `environment`, `extraArgs` | | more for the daemon's `PATH`, environment and command line |
| `integrations` | see [above](#integrations) | hooks, wrappers and tmux settings (Home Manager only) |
| `gatewayKeys` | `[ ]` | SSH keys of web UIs elsewhere that show this host (NixOS only, as all below) |
| `web.enable` | `false` | the web UI |
| `web.hostNames` | `[ ]` | names the page is opened under |
| `web.auth` | `"oidc"` | `"oidc"`, `"proxy"` (a login proxy sets `Remote-User`) or `"none"` |
| `web.oidc.issuer`, `.group` | | needed with `"oidc"` |
| `web.oidc.clientId`, `.groupScope` | `"tmux-harness"`, `"groups"` | |
| `web.allowedUsers` | `[ user ]` | who is let in; empty: the whole group |
| `web.socket`, `web.socketUser` | `/run/tmux-harness-web.sock`, nginx or `user` | where it listens, and who may open it |
| `web.sessionKeyFile` | made at the first start | the key that signs the sessions |
| `web.remotes.NAME.destination`, `.mosh` | `NAME`, `false` | other hosts to show |
| `web.ssh.keyFile`, `web.ssh.extraConfig` | | how it reaches them |
| `web.name`, `web.unnamed`, `web.peer` | the host name | names, and two gateways |
| `web.looks.NAME.color`, `.icon` | | how the hosts look |
| `web.terminal.fonts.STYLE`, `web.terminal.keys` | | `regular`, `bold`, `italic`, `bold-italic`; the keys on a touch screen |
| `web.nginx.enable` | `false` | an HTTPS virtual host for `hostNames` |
| `web.extraArgs` | `[ ]` | more arguments, unchecked |

## Checks

`nix flake check` evaluates what the modules accept and refuse, tries every
integration with Home Manager and `tmux-harness doctor`, and boots two virtual
machines that use the NixOS module (`nix/test.nix`), which needs KVM to be quick.
