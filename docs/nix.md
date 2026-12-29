# Nix

The flake has the package, a NixOS module and a Home Manager module. Both
modules call themselves `services.tmux-harness` and share their options for the
daemon; the web UI needs NixOS.

## Which one

| | NixOS module | Home Manager module |
| --- | --- | --- |
| Daemon and command-line tools | for the user you name | for you |
| Settings (`config.toml`) | `/etc/tmux-harness/config.toml` | `~/.config/tmux-harness/config.toml` |
| Web UI, behind nginx or another proxy | yes | no |
| Other distributions | no | yes |

Use one of them for a user, not both: there is one daemon per tmux server.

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

The agents' [hooks](claude-hooks.md) are yours to add; `tmux-harness doctor` says
which are missing.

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

`nix flake check` evaluates what the modules accept and refuse, and boots two
virtual machines that use them (`nix/test.nix`), which needs KVM to be quick.
