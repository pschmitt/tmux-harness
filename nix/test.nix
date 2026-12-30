# Boots two machines with the module: `desk` serves the page with sign-in behind
# nginx, `build` shows desk's windows over SSH to its own user.
#   nix build -L .#checks.x86_64-linux.nixos
{ self, pkgs }:
let
  # The published throwaway keys of nixpkgs' tests
  keys = import "${pkgs.path}/nixos/tests/ssh-keys.nix" pkgs;
  cert = pkgs.runCommand "test-cert" { nativeBuildInputs = [ pkgs.openssl ]; } ''
    mkdir $out
    openssl req -x509 -newkey rsa:2048 -nodes -days 3650 -subj /CN=agents.example.org \
      -addext subjectAltName=DNS:agents.example.org -keyout $out/key.pem -out $out/cert.pem
  '';
  key = {
    mode = "0400";
    source = keys.snakeOilEd25519PrivateKey;
  };
  # Stands in for the recognizer, on systemd's socket: says how much audio it got, and as whom
  recognizer = pkgs.writers.writePython3 "recognizer" { flakeIgnore = [ "E501" ]; } ''
    import json
    import os
    import socket

    listener = socket.socket(fileno=3)
    while True:
        connection, _ = listener.accept()
        with connection, connection.makefile("rwb") as stream:
            ask = json.loads(stream.readline())
            stream.write(b'{"type":"ready"}\n')
            stream.flush()
            text = f"{ask['terms'][0]} {len(stream.read())} {os.getuid() != 0} {os.path.exists('/home/alice')}"
            for line in {"type": "final", "text": text}, {"type": "end"}:
                stream.write(json.dumps(line).encode() + b"\n")
  '';
  dictate =
    pkgs.writers.writePython3Bin "dictate"
      {
        libraries = [ pkgs.python3Packages.websockets ];
        flakeIgnore = [ "E501" ];
      }
      ''
        import asyncio
        from websockets.asyncio.client import unix_connect


        # The other client of this library can lose what came right before the end
        async def main():
            async with unix_connect("/run/tmux-harness-web.sock", "ws://localhost/speech/ws", origin="http://localhost") as ws:
                await ws.send('{"terms": ["tmux"]}')
                await ws.send(bytes(32000))
                await ws.send("stop")
                async for line in ws:
                    print(line)


        asyncio.run(main())
      '';
  common = {
    imports = [ self.nixosModules.default ];
    users.users.alice = {
      isNormalUser = true;
      uid = 1000;
    };
    programs.tmux.enable = true;
    services.tmux-harness = {
      enable = true;
      user = "alice";
    };
  };
in
pkgs.testers.runNixOSTest {
  name = "tmux-harness";

  nodes = {
    desk = {
      imports = [ common ];
      environment.etc."host-key" = key;
      services = {
        openssh = {
          enable = true;
          hostKeys = [
            {
              type = "ed25519";
              path = "/etc/host-key";
            }
          ];
        };
        tmux-harness = {
          gatewayKeys = [
            {
              key = keys.snakeOilEd25519PublicKey;
              # The network of the test, not of its machines' other interface
              from = [
                "192.168.1.0/24"
                "2001:db8:1::/64"
              ];
            }
          ];
          speech = {
            enable = true;
            command = [ "${recognizer}" ];
          };
          agents.claude-team = {
            kind = "claude";
            label = "Claude Team";
            command = "claude-team";
            env.CLAUDE_CONFIG_DIR = "*/team";
          };
          web = {
            enable = true;
            hostNames = [ "agents.example.org" ];
            oidc = {
              issuer = "https://id.example.org";
              group = "agents";
            };
            looks.desk.icon = "desktop";
            nginx.enable = true;
          };
        };
        nginx.virtualHosts."agents.example.org" = {
          sslCertificate = "${cert}/cert.pem";
          sslCertificateKey = "${cert}/key.pem";
        };
      };
    };

    build = {
      imports = [ common ];
      environment = {
        etc."gateway-key" = key;
        systemPackages = [ dictate ];
      };
      programs.ssh.knownHosts = {
        desk.publicKey = keys.snakeOilEd25519PublicKey;
        "gone.example.org".publicKey = keys.snakeOilEd25519PublicKey;
      };
      services.tmux-harness.web = {
        enable = true;
        auth = "none";
        speechHost = "desk";
        remotes = {
          desk = { };
          # The same one, by a way that is not there
          far = {
            destination = "gone.example.org";
            fallbacks = [ "desk" ];
          };
        };
        ssh.keyFile = "/etc/gateway-key";
      };
    };
  };

  testScript = ''
    import json

    start_all()
    web = "curl -sS --max-time 20 --unix-socket /run/tmux-harness-web.sock"

    for machine in desk, build:
        machine.wait_for_unit("tmux-harness-web.service")
        machine.wait_until_succeeds(
            "curl -fsS --unix-socket /run/user/1000/tmux-harness/default.sock http://h/v1/health"
        )
        machine.succeed("su -l alice -c 'tmux new-session -d -s main -n here-$(hostname)'")

    with subtest("the settings are used"):
        agents = desk.succeed("curl -fsS --unix-socket /run/user/1000/tmux-harness/default.sock http://h/v1/agents")
        assert "Claude Team" in agents, agents
        assert "/etc/tmux-harness/config.toml" in desk.succeed("su -l alice -c 'echo $TMUX_HARNESS_CONFIG'")

    with subtest("nginx serves HTTPS only, and leads to the sign-in"):
        desk.wait_for_unit("nginx.service")
        page = "curl -sS --cacert ${cert}/cert.pem --resolve agents.example.org:443:127.0.0.1 -o /dev/null -w '%{http_code} %{redirect_url}'"
        got = desk.succeed(f"{page} https://agents.example.org/")
        assert got.startswith("303 https://agents.example.org/auth/login"), got
        got = desk.succeed(f"{page} https://agents.example.org/v1/sessions")
        assert got.startswith("401"), got
        got = desk.succeed("curl -sS -o /dev/null -w '%{http_code}' -H 'Host: agents.example.org' http://127.0.0.1/")
        assert got == "301", got

    with subtest("only the proxy may open the socket"):
        desk.fail(f"su -l alice -c '{web} http://localhost/'")
        got = desk.succeed(f"{web} -o /dev/null -w '%{{http_code}}' http://other.example.org/")
        assert got == "403", got

    with subtest("without sign-in the user alone gets in"):
        build.succeed("useradd -m mallory")
        build.fail(f"su -l mallory -c '{web} http://localhost/'")
        windows = json.loads(build.succeed(f"su -l alice -c '{web} -f http://localhost/term/windows'"))
        assert "here-build" in json.dumps(windows), windows

    with subtest("the other host over ssh"):
        got = build.wait_until_succeeds(f"su -l alice -c '{web} -f http://localhost/h/desk/term/windows'", timeout=120)
        assert "here-desk" in got, got
        got = build.succeed(f"su -l alice -c '{web} -f http://localhost/h/desk/v1/agents'")
        assert "Claude Team" in got, got

    with subtest("the other host by its second address"):
        got = build.wait_until_succeeds(f"su -l alice -c '{web} -f http://localhost/h/far/term/windows'", timeout=120)
        assert "here-desk" in got, got

    with subtest("speech becomes text on the other host"):
        assert '"speech":true' in build.succeed(f"su -l alice -c '{web} -f http://localhost/hosts'")
        desk.succeed("systemctl is-active tmux-harness-speech.socket")
        desk.fail("systemctl is-active tmux-harness-speech.service")
        got = build.succeed("su -l alice -c dictate")
        assert '"text": "tmux 32000 True False"' in got and '"end"' in got and "error" not in got, got
        build.fail("systemctl cat tmux-harness-speech.service")

    with subtest("health"):
        for machine in desk, build:
            machine.succeed("su -l alice -c 'tmux-harness health'")
            machine.succeed("tmux-harness health --socket /run/user/1000/tmux-harness/default.sock")
            machine.succeed("tmux-harness health --web")
        desk.succeed("systemctl --user --machine=alice@.host kill -s STOP tmux-harnessd")
        desk.fail("su -l alice -c 'tmux-harness health --timeout 2'")
        desk.succeed("systemctl --user --machine=alice@.host kill -s CONT tmux-harnessd")
        desk.succeed("su -l alice -c 'tmux-harness health'")

    with subtest("a restart keeps the key of the sessions"):
        before = desk.succeed("sha256sum /var/lib/tmux-harness-web/session.key")
        desk.succeed("systemctl restart tmux-harness-web.service")
        desk.wait_for_unit("tmux-harness-web.service")
        assert before == desk.succeed("sha256sum /var/lib/tmux-harness-web/session.key")
  '';
}
