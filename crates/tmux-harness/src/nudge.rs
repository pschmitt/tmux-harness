//! The panel nudge of `tmux-harness hook`: when an agent starts work that runs
//! for minutes and has no panel, a `PostToolUse` hook prints a short reminder
//! as the agent's "additional context", once per user turn.
//!
//! Claude Code and Codex accept `hookSpecificOutput.additionalContext` from a
//! `PostToolUse` hook. agy's hook results can only allow or deny a tool, so it
//! gets no nudge (and its shell tool is not named `Bash` anyway). Everything
//! here is best effort: any error prints nothing.
//!
//! `TMUX_HARNESS_NO_PANEL_NUDGE=1` turns it off (an environment switch: the
//! hook runs on every tool call and must not parse the config file).

use serde_json::{Value, json};

use crate::pick::tmux::Tmux;

const NUDGED: &str = "@harness_panel_nudged";

const REMINDER: &str = "This starts work that runs for minutes. Open a panel so the user can watch it: `tmux-harness panel open --title '…' -- <live log command>` (or `panel progress --steps …` for multi-step work). Skip if the user closed your panel for this work.";

/// One detection rule. A command matches when its program is `prog` (its
/// basename), the first non-flag argument is one of `sub` (any when empty) and,
/// if `then` is not empty, a later argument starts with one of `then`.
struct Rule {
    prog: &'static str,
    sub: &'static [&'static str],
    then: &'static [&'static str],
}

const RULES: &[Rule] = &[
    Rule {
        prog: "rworker",
        sub: &["start", "wait", "exec", "up"],
        then: &[],
    },
    Rule {
        prog: "rworker",
        sub: &["logs"],
        then: &["-f", "--follow"],
    },
    Rule {
        prog: "nixpp",
        sub: &["upgrade"],
        then: &[],
    },
    Rule {
        prog: "systemctl",
        sub: &["restart", "start"],
        then: &["nixos-upgrade"],
    },
    Rule {
        prog: "gh",
        sub: &["run"],
        then: &["watch"],
    },
    Rule {
        prog: "nix",
        sub: &["build"],
        then: &[],
    },
    Rule {
        prog: "deploy-input.sh",
        sub: &[],
        then: &[],
    },
    Rule {
        prog: "nixos-rebuild",
        sub: &[],
        then: &[],
    },
];

/// Flags (before the subcommand) that take a separate value.
const VALUE_FLAGS: &[&str] = &["--agent-id", "--topic", "--agent", "--profile", "--ttl"];

/// Words that run what follows them.
const WRAPPERS: &[&str] = &["sudo", "env", "time", "nohup", "exec", "command"];

/// Whether the tool call of a `PostToolUse` event starts long-running work.
pub(crate) fn long_running(event: &Value) -> bool {
    if event["hook_event_name"] != "PostToolUse"
        || event["tool_name"] != "Bash"
        || event.get("agent_id").is_some_and(|a| !a.is_null())
    {
        return false;
    }
    let input = &event["tool_input"];
    input["run_in_background"] == true
        || input["command"]
            .as_str()
            .is_some_and(command_is_long_running)
}

pub(crate) fn command_is_long_running(command: &str) -> bool {
    command
        .split(['\n', ';', '&', '|', '(', ')'])
        .any(segment_is_long_running)
}

fn segment_is_long_running(segment: &str) -> bool {
    let words: Vec<&str> = segment
        .split_whitespace()
        .map(|w| w.trim_matches(['\'', '"']))
        .collect();
    let mut i = 0;
    while let Some(w) = words.get(i) {
        let assignment = w.split_once('=').is_some_and(|(k, _)| {
            !k.is_empty() && k.chars().all(|c| c.is_alphanumeric() || c == '_')
        });
        if assignment || WRAPPERS.contains(w) {
            i += 1;
        } else {
            break;
        }
    }
    let Some(prog) = words.get(i) else {
        return false;
    };
    let prog = prog.rsplit('/').next().unwrap_or(prog);
    let args = &words[i + 1..];
    RULES.iter().any(|rule| {
        if rule.prog != prog {
            return false;
        }
        if rule.sub.is_empty() {
            return true;
        }
        let mut at = 0;
        while let Some(a) = args.get(at).filter(|a| a.starts_with('-')) {
            at += if VALUE_FLAGS.contains(a) { 2 } else { 1 };
        }
        let Some(first) = args.get(at) else {
            return false;
        };
        rule.sub.contains(first)
            && (rule.then.is_empty()
                || args[at + 1..]
                    .iter()
                    .any(|a| rule.then.iter().any(|t| a.starts_with(t))))
    })
}

/// The hook output: the reminder as additional context.
pub(crate) fn output() -> String {
    json!({"hookSpecificOutput": {
        "hookEventName": "PostToolUse",
        "additionalContext": REMINDER,
    }})
    .to_string()
}

/// Whether the pane may be nudged, from `list-panes -a` rows of
/// `pane_id|@follow_owner|@harness_panel_nudged`: it has no panel of any kind
/// and was not nudged this turn.
fn wants_nudge(listing: &str, pane: &str) -> bool {
    for row in listing.lines() {
        let mut f = row.splitn(3, '|');
        let (Some(id), Some(owner), Some(nudged)) = (f.next(), f.next(), f.next()) else {
            continue;
        };
        if owner == pane || (id == pane && !nudged.is_empty()) {
            return false;
        }
    }
    true
}

fn disabled() -> bool {
    std::env::var("TMUX_HARNESS_NO_PANEL_NUDGE").is_ok_and(|v| !v.is_empty() && v != "0")
}

/// Handles the nudge for one hook event; returns what to print.
pub(crate) fn handle(pane: &str, event: &Value) -> Option<String> {
    if disabled() {
        return None;
    }
    match event["hook_event_name"].as_str()? {
        "UserPromptSubmit" => {
            let _ = Tmux::default().run(&["set-option", "-p", "-u", "-t", pane, NUDGED]);
            None
        }
        "PostToolUse" if long_running(event) => {
            let tmux = Tmux::default();
            let listing = tmux
                .run(&[
                    "list-panes",
                    "-a",
                    "-F",
                    "#{pane_id}|#{@follow_owner}|#{@harness_panel_nudged}",
                ])
                .ok()?;
            if !wants_nudge(&listing, pane) {
                return None;
            }
            tmux.run(&["set-option", "-p", "-t", pane, NUDGED, "1"])
                .ok()?;
            Some(output())
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bash(command: &str) -> Value {
        json!({"hook_event_name": "PostToolUse", "tool_name": "Bash",
               "tool_input": {"command": command}})
    }

    #[test]
    fn detects_long_running_commands() {
        for c in [
            "rworker start w --topic x -- 'cargo test'",
            "rworker --agent-id a:b wait w job",
            "rworker exec -- 'make'",
            "rworker up --ttl 2h",
            "rworker logs -f",
            "rworker logs w --follow",
            "nixpp upgrade",
            "sudo systemctl restart nixos-upgrade.service",
            "systemctl --user restart nixos-upgrade",
            "gh run watch 123 --exit-status",
            "nix build .#apk",
            "cd x && ./scripts/deploy-input.sh foo",
            "FOO=1 nixos-rebuild switch",
            "echo hi; time nix build",
            "ls |\nnixpp upgrade",
        ] {
            assert!(command_is_long_running(c), "{c}");
        }
    }

    #[test]
    fn ignores_everything_else() {
        for c in [
            "",
            "ls -la",
            "rworker ls",
            "rworker logs w",
            "rworker ssh w 'echo start'",
            "nix flake check",
            "nix develop -c cargo test",
            "gh run view 1",
            "gh pr checks",
            "systemctl restart sshd",
            "systemctl status nixos-upgrade",
            "nixpp status",
            "git commit -m 'nix build'",
            "grep nixos-rebuild notes.md",
        ] {
            assert!(!command_is_long_running(c), "{c}");
        }
    }

    #[test]
    fn events_are_gated() {
        assert!(long_running(&bash("nix build")));
        assert!(!long_running(&bash("ls")));
        let mut bg = bash("sleep 600");
        bg["tool_input"]["run_in_background"] = json!(true);
        assert!(long_running(&bg));
        bg["tool_input"]["run_in_background"] = json!(false);
        assert!(!long_running(&bg));
        let mut pre = bash("nix build");
        pre["hook_event_name"] = json!("PreToolUse");
        assert!(!long_running(&pre));
        let mut sub = bash("nix build");
        sub["agent_id"] = json!("a1");
        assert!(!long_running(&sub));
        let mut other = bash("nix build");
        other["tool_name"] = json!("run_command");
        assert!(!long_running(&other));
        assert!(!long_running(&json!({})));
    }

    #[test]
    fn once_and_only_without_a_panel() {
        let rows = "%1||\n%2||\n%3|%1|\n";
        assert!(wants_nudge("%1||\n%2||\n", "%1"));
        assert!(!wants_nudge(rows, "%1"));
        assert!(wants_nudge(rows, "%2"));
        assert!(!wants_nudge("%1||1\n", "%1"));
        // a panel of another kind or a dead one still counts
        assert!(!wants_nudge("%1||\n%4|%1|\n", "%1"));
    }

    #[test]
    fn output_is_claude_additional_context() {
        let v: Value = serde_json::from_str(&output()).unwrap();
        assert_eq!(v["hookSpecificOutput"]["hookEventName"], "PostToolUse");
        let text = v["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap();
        assert!(text.chars().count() < 300, "{}", text.chars().count());
        assert!(text.contains("tmux-harness panel open"));
    }
}
