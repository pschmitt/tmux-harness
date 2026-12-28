# Golden fixtures

Synthetic transcripts and pane captures with the output the parsers must produce for them.
A change in how a parser reads an agent format shows up as a failing test with a diff, instead
of as a broken chat view.

```sh
cargo test -p tmux-harness-core                 # compare against the goldens
UPDATE_GOLDEN=1 cargo test -p tmux-harness-core # rewrite every *.expected.json
```

After `UPDATE_GOLDEN=1`, read `git diff` on the goldens: a golden that records a wrong result
is worse than none. A parser bug is not recorded as a golden: it gets a test that fails until
the bug is fixed (`#[ignore = "bug: ..."]` meanwhile), with its input under `regressions/`.

## Layout

| Path | Parsed by | Test |
| --- | --- | --- |
| `transcripts/<agent>/<case>.jsonl` and `.expected.json` | `TranscriptParser` | `tests/transcripts.rs` |
| `screens/<agent>/<case>.txt` and `.expected.json` | `snapshot_from_capture` | `tests/screens.rs` |
| `quick_options/cases.json` and `cases.expected.json` | `detect_quick_options` | `tests/screens.rs` |

A transcript golden holds the final `items`, everything emitted by one read from offset 0,
a replay from the middle line boundary (`read_new_after`), the byte offsets, and the
summary (`SummaryFold` and `apply_summary`; title, last snippet, quick options) for four session states.
Two more tests run over every Claude, Codex and agy fixture: replay after every line boundary
must equal the items of the later lines, and a file that grows in 13, 64 or 1000 byte steps
must end with the items of a single read.

## Transcript cases

Present for Claude, Codex and agy unless noted.

| Case | Covers |
| --- | --- |
| `plain_turns` | user and assistant turns, thinking, empty and meta records dropped (Codex: developer role, empty reasoning; agy: `USER_REQUEST` wrapper, non-explicit input) |
| `system_reminders` (Claude) | injected `<system-reminder>`, `<task-notification>` and command tags stripped, unterminated tags |
| `tools` | tool calls with results, results arriving later, still-running calls, results for unknown ids, MCP name shortening, array and string results |
| `diffs` (Claude, agy), `apply_patch` (Codex) | Edit / edit_file / apply_patch turned into diff items, failed and pending edits, edits missing their arguments |
| `images` | base64 and data-URL images in user messages and tool results, malformed image data, remote URLs, paths of images that do not exist |
| `compaction` | compaction summaries shown as a system divider |
| `compact_boundary` (Claude), `compacted_records` (Codex), `compaction` (OpenCode) | the agent's own compaction record: one notice with trigger and token count where known, no duplicate for the summary or for Codex's two records |
| `subagent` (Claude) | a `Task` tool call and its result. Sidechain records themselves, which are skipped: `regressions/` |
| `errors` | error tool results, malformed lines, blank lines, records without content |
| `unknown_records` | record and block types the parser does not know, which must be skipped without disturbing the rest |
| `truncated` | the last line is cut off (file being written): it is not parsed and `byteOffset` stays before it |

OpenCode keeps its transcript in SQLite and reads it with `sqlite3`. Its fixtures
(`plain_turns`, `tools`, `unknown_records`) are the joined rows as JSON lines (`part_id`,
`message_id`, `time_created`, `msg_type`, `msg_data`, `part_data`, the last two as JSON strings,
exactly as the query returns them), fed through `ingest_value`. They have no offset replay or
summary golden.

## Screen cases

`screens/<agent>/*.txt` are `capture-pane -e -p` output; write the ESC byte as the two
characters `\e` (for example `\e[2m` for the dim style of Claude's ghost placeholder). The golden
holds `modal`, `paneError`, `draft` and `attachments`, and `dialog` when the capture shows an approval dialog (`dialog_*` are real Claude Code 2.1.346 captures, with the working directory replaced by `/home/user/project`). Cases: permission prompts, selection
menus with numbered options, model and resume pickers, settings menus, rate-limit, API and
auth errors, an idle composer with a typed draft, a ghost placeholder, pending image
attachments, and plain output (including one that mentions an error in the prompt line).

## Adding a fixture from a real session

Never commit a real transcript or capture. The repository is public.

1. Look at the structure of a real file (`jq -c 'keys' file.jsonl`, or `jq -c '{type, subtype}'`)
   and find the record kinds you want to cover.
2. Write the fixture by hand: copy the shape of one record and replace every value. Prompts and
   answers are invented, paths are below `/home/user/project`, ids are made up (`toolu_01`,
   `call_1`), timestamps are `2026-01-01T00:00:NNZ`, images are the one-pixel PNG already
   used in `images.jsonl`. Drop fields the parser does not read.
3. Keep it to tens of lines. One behaviour per file.
4. Run `UPDATE_GOLDEN=1 cargo test -p tmux-harness-core`, review the new `*.expected.json`
   by hand against what the agent really shows, and commit fixture and golden together.
5. For a truncated-file case end the file without a newline (`printf %s line > file`).

A new agent version gets new fixture files next to the old ones; do not edit old fixtures to
match a new format.

## Hook payloads

`hooks/claude/*.json` are `PermissionRequest` hook payloads recorded from Claude Code 2.1.346
(paths scrubbed to `/home/user`; the Edit, MCP and multi-select cases are derived from them).
`tests/permission.rs` builds the dialog and the hook output from each.

## tmux fault injection

`stubs/fake_tmux.sh` is a controllable executable for runner and registry tests.
Copy or symlink it as `tmux` in a test-private `PATH`. It never uses the user's
server. Set `TMUX_STUB_MODE` for a single invocation or `TMUX_STUB_MODE_FILE` to
a file containing a mode that can be changed while the daemon runs.

| Mode | Behaviour |
| --- | --- |
| `success` | Exit successfully, output `TMUX_STUB_RESPONSE` file if set |
| `slow` | Sleep `TMUX_STUB_DELAY` seconds (default 1), then succeed |
| `hang` | Hold both output pipes open until killed |
| `flood` | Write `TMUX_STUB_STDOUT_BYTES` (default 10 MiB) and `TMUX_STUB_STDERR_BYTES` (default 128 KiB) |
| `flood-hang` | Flood both pipes, then hang |
| `no-server`, `no-socket`, `refused` | tmux's different missing-server messages with exit 1 |
| `fail` | Other tmux failure with exit 1 |
| `write-then-hang` | Append invocation arguments to `TMUX_STUB_WRITE_FILE`, then hang |
| `echo-stdin` | Echo bytes from stdin to stdout |
| `real` | Delegate to `TMUX_STUB_REAL` using the required private `TMUX_STUB_SOCKET` |

`TMUX_STUB_LOG` appends one tab-separated PID and argument line per invocation.
`TMUX_STUB_PID_FILE` writes the latest PID, including for hanging invocations
that `exec` a sleeping process, so tests can verify that the runner reaps it.

## Saved resets

`agy/quota-summary-1.6.4.json` is a real answer of agy's server, of an account without saved
resets. `agy/quota-banked-resets-1.6.4.json` is the same with resets made up after the schema in
the program, and `codex_appserver/reset-credits-0.180.json` is made up after the app-server's
schema. Replace them with recorded ones when an account has some.
