# What the agents need to work with the daemon, as plain values: `lib` of the
# flake, and the integrations of ./home-manager.nix.
{ lib }:
let
  # The blocks of the page, which a test compares with what `tmux-harness doctor` wants
  page = builtins.readFile ../docs/claude-hooks.md;
  blocks =
    language:
    map (part: lib.head (lib.splitString "\n```" part)) (
      lib.tail (lib.splitString "```${language}\n" page)
    );
  documented = {
    claude = (builtins.fromJSON (lib.head (blocks "json"))).hooks;
    codex = (fromTOML (lib.head (blocks "toml"))).hooks;
    agy = builtins.fromJSON (lib.last (blocks "json"));
  };

  # `command` in place of the `tmux-harness` on the page
  running =
    command:
    lib.mapAttrsRecursiveCond (_: true) (
      _: value: if lib.isList value then map (runningIn command) value else rename command value
    );
  runningIn = command: value: if lib.isAttrs value then running command value else value;
  rename =
    command: value:
    if lib.isString value && lib.hasPrefix "tmux-harness " value then
      command + lib.removePrefix "tmux-harness" value
    else
      value;
in
rec {
  # `hooks` of Claude Code's settings.json. `allowBashInBypass`: the hook says yes to Bash that
  # Claude asks about although permissions are bypassed (docs/claude-hooks.md)
  claudeHooks =
    {
      command ? "tmux-harness",
      allowBashInBypass ? false,
    }:
    let
      hooks = running command documented.claude;
      allowing = hook: hook // { command = "${hook.command} --allow-bash-in-bypass"; };
    in
    hooks
    // lib.optionalAttrs allowBashInBypass {
      PermissionRequest = map (
        group: group // { hooks = map allowing group.hooks; }
      ) hooks.PermissionRequest;
    };

  # `statusLine` of the same file, around the user's own one, if any
  claudeStatusLine =
    {
      command ? "tmux-harness",
      own ? { },
    }:
    own
    // {
      type = "command";
      command =
        lib.optionalString (
          own ? command
        ) "TMUX_HARNESS_STATUSLINE_COMMAND=${lib.escapeShellArg own.command} "
        + "${command} statusline";
    };

  # `hooks` of Codex's hooks.json or config.toml
  codexHooks =
    {
      command ? "tmux-harness",
    }:
    running command documented.codex;

  # agy's ~/.gemini/config/hooks.json
  agyHooks =
    {
      command ? "tmux-harness",
    }:
    running command documented.agy;

  # Hooks of one event after those that are there already
  mergeHooks = lib.zipAttrsWith (_: lib.concatLists);

  # Lines for tmux.conf, `""" when nothing is chosen. The hooks have an index, so that reading
  # the file again replaces them, and are quiet when tmux-harness is gone.
  tmuxConfig =
    {
      command ? "tmux-harness",
      passthrough ? false,
      pickKey ? null,
      kittyFocus ? false,
    }:
    let
      mark =
        event: arguments:
        "set-hook -g ${event}[70] 'run-shell -b \"! command -v ${command} >/dev/null || ${command} kitty-mark --tty #{q:hook_client}${arguments}\"'\n";
      host = " --host #{q:host_short}";
    in
    lib.optionalString passthrough "set -g allow-passthrough on\n"
    + lib.optionalString (pickKey != null) ''
      bind-key ${pickKey} run-shell -C 'display-popup -w 90% -h 90% -E "${command} pick --client #{client_name}"'
    ''
    + lib.optionalString kittyFocus (
      mark "client-attached" host + mark "client-focus-in" host + mark "client-detached" ""
    );

  # agy that reports its state in tmux (OSC 7501), and whose server lets the daemon in: with a
  # token that is new for every start. Nothing else about it changes.
  wrapAgy =
    { pkgs, package }:
    pkgs.symlinkJoin {
      name = "${lib.getName package}-tmux-harness-${lib.getVersion package}";
      pname = lib.getName package;
      version = lib.getVersion package;
      paths = [ package ];
      nativeBuildInputs = [ pkgs.makeWrapper ];
      postBuild = ''
        wrapProgram $out/bin/agy \
          --set-default AGY_CLI_OSC7501 on \
          --run 'ANTIGRAVITY_SERVER_CSRF_TOKEN=$(${pkgs.coreutils}/bin/head -c 24 /dev/urandom | ${pkgs.coreutils}/bin/base64 -w0); export ANTIGRAVITY_SERVER_CSRF_TOKEN'
      '';
      meta = (package.meta or { }) // {
        mainProgram = "agy";
      };
    };
}
