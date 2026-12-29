# Resume

`resume` finds a recorded conversation of any configured agent and opens it
again with the agent it belongs to, in the folder it was recorded in.

```console
$ resume                 # pick one in a full-screen terminal UI
$ resume ID              # open one: its id, a part of it, or its number in the list
$ resume --list          # print the list
```

`resume --help` lists the options, among them the filters for an agent and a
folder. A conversation that is open in a tmux pane is shown instead of started
a second time.

## Where conversations are found

The agents come from the [configuration](design.md#configuration) that the
daemon and the session picker use. Each needs a command and a folder:

| Agent | Folder without `config-dir` |
| --- | --- |
| Claude Code | `$CLAUDE_CONFIG_DIR`, else `~/.claude` |
| Codex | `$CODEX_HOME`, else `~/.codex` |
| Antigravity | `~/.gemini/antigravity-cli` |
| OpenCode | `$XDG_DATA_HOME/opencode`, else `~/.local/share/opencode` |

A variant (an entry whose `id` is not the name of the agent) needs `config-dir`;
without it, its conversations are not listed, because they cannot be told from
those of the plain agent:

```toml
[[agents]]
id = "claude-team"
kind = "claude"
command = "claude-team"
config-dir = "~/.config/claude-team"
```

When several Claude variants share one `projects` folder, the conversation
belongs to the variant whose own files mention it.

They are listed under the names given to them in a client and the
[topics](design.md#topics) their agents set, else under the agent's own title.

Conversations that [Atuin](https://atuin.sh) synced from other machines are
listed too; resuming one fetches it first.
