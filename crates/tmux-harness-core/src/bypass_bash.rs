//! Claude's question about a Bash command in bypass mode, answered without the user.
//!
//! In `bypassPermissions` Claude still asks before commands it cannot parse (zsh's `${(f)x}`) and
//! removals it takes for critical or cannot analyze (`rm -f build/*`, `rm -rf "$(…)"`). With
//! `hook --allow-bash-in-bypass` these run, except when the command itself names an obvious wipe
//! with `rm`: `/`, a directory right below it, the home, one of its parents, or something right in
//! the home. What a variable or a substitution expands to is not known here and is not asked about.
//! The event does not say why Claude asks, so a Bash `ask` rule is answered as well.

use serde_json::Value;

/// Whether to answer this hook event with "allow".
pub fn allows(event: &Value, home: &str) -> bool {
    let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
    if text(&event["hook_event_name"]) != "PermissionRequest"
        || text(&event["permission_mode"]) != "bypassPermissions"
        || text(&event["tool_name"]) != "Bash"
    {
        return false;
    }
    let command = text(&event["tool_input"]["command"]);
    !command.is_empty() && !wipes(&command, &text(&event["cwd"]), home, 0)
}

/// Whether an `rm` in `command` names an obvious wipe.
fn wipes(command: &str, cwd: &str, home: &str, depth: usize) -> bool {
    if depth > 8 {
        return true;
    }
    // Where a relative path starts; unknown after a `cd` to something not known here
    let mut dir = Some(cwd.to_string()).filter(|d| d.starts_with('/'));
    for words in simple_commands(command) {
        for word in &words {
            // `sh -c 'rm …'`, `ssh host "rm …"`, "$(rm …)"
            if word.contains(char::is_whitespace)
                && word.contains("rm")
                && wipes(word, dir.as_deref().unwrap_or(""), home, depth + 1)
            {
                return true;
            }
        }
        if words[0] == "cd" {
            dir = match words.iter().skip(1).find(|w| !w.starts_with('-')) {
                Some(to) => absolute(to, dir.as_deref(), home),
                None => Some(home.to_string()),
            };
            continue;
        }
        // Also behind `sudo`, `env`, `xargs`, `then`, …
        let Some(at) = words
            .iter()
            .position(|w| matches!(w.rsplit('/').next(), Some("rm" | "rmdir")))
        else {
            continue;
        };
        let args = &words[at + 1..];
        let recursive = args.iter().any(|a| {
            a == "--recursive"
                || (a.starts_with('-') && !a.starts_with("--") && a.contains(['r', 'R']))
        });
        if args
            .iter()
            .filter(|a| !a.starts_with('-'))
            .any(|a| is_wipe(a, dir.as_deref(), home, recursive))
        {
            return true;
        }
    }
    false
}

fn is_wipe(target: &str, dir: Option<&str>, home: &str, recursive: bool) -> bool {
    // `~other`: somebody's home
    if target.starts_with('~') && !target.starts_with("~/") && target != "~" {
        return !target.trim_end_matches('/').contains('/');
    }
    let Some(path) = absolute(target, dir, home) else {
        return false;
    };
    // `DIR/*` and `DIR/.*` are all of DIR
    let (path, contents) = match path.rsplit_once('/') {
        Some((parent, "*" | ".*" | ".[!.]*" | "{*,.*}" | "{,.}*")) => {
            (if parent.is_empty() { "/" } else { parent }, true)
        }
        _ => (path.as_str(), false),
    };
    let home = home.trim_end_matches('/');
    let below = |parent: &str| {
        path.strip_prefix(parent)
            .and_then(|p| p.strip_prefix('/'))
            .is_some_and(|p| !p.contains('/'))
    };
    path == "/"
        || below("")
        || (!home.is_empty()
            && (path == home
                || home.starts_with(&format!("{path}/"))
                || ((recursive || contents) && below(home))))
}

/// `path` without `.`, `..` and double slashes; `None` when where it is cannot be told.
fn absolute(path: &str, dir: Option<&str>, home: &str) -> Option<String> {
    let full = ["~", "$HOME", "${HOME}"]
        .iter()
        .find_map(|h| {
            path.strip_prefix(h)
                .filter(|rest| rest.is_empty() || rest.starts_with('/'))
                .map(|rest| format!("{home}{rest}"))
        })
        .or_else(|| path.starts_with('/').then(|| path.to_string()))
        .or_else(|| {
            let unknown = path.starts_with(['$', '`', '~']) || path == "-";
            (!unknown).then(|| dir.map(|d| format!("{d}/{path}")))?
        })?;
    let mut parts: Vec<&str> = Vec::new();
    for part in full.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            _ => parts.push(part),
        }
    }
    Some(format!("/{}", parts.join("/")))
}

/// The words of each simple command, quotes removed. Not a shell: substitutions and subshells
/// become commands of their own.
fn simple_commands(command: &str) -> Vec<Vec<String>> {
    split(command, true)
        // Unbalanced quotes (an apostrophe in a here-document): take them for blanks
        .or_else(|| split(&command.replace(['\'', '"'], " "), false))
        .unwrap_or_default()
}

fn split(command: &str, quotes: bool) -> Option<Vec<Vec<String>>> {
    let mut commands = Vec::new();
    let mut words: Vec<String> = Vec::new();
    let mut word: Option<String> = None;
    let mut quote: Option<char> = None;
    let mut chars = command.chars().peekable();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (Some('"') | None, '\\') => match chars.next() {
                Some('\n') | None => {}
                Some(next) => word.get_or_insert_default().push(next),
            },
            (Some(_), _) => word.get_or_insert_default().push(c),
            (None, '\'' | '"') if quotes => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            (None, ' ' | '\t') => words.extend(word.take()),
            // A redirection does not end the command: its file is read as one more word
            (None, '<' | '>') => {
                words.extend(word.take());
                chars.next_if_eq(&'&');
            }
            (None, ';' | '&' | '|' | '\n' | '(' | ')' | '`') => {
                words.extend(word.take());
                if !words.is_empty() {
                    commands.push(std::mem::take(&mut words));
                }
            }
            (None, _) => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    if !words.is_empty() {
        commands.push(words);
    }
    quote.is_none().then_some(commands)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn event(command: &str) -> Value {
        json!({"hook_event_name": "PermissionRequest", "permission_mode": "bypassPermissions",
            "tool_name": "Bash", "cwd": "/home/me/src/app", "tool_input": {"command": command}})
    }

    fn runs(command: &str) -> bool {
        allows(&event(command), "/home/me")
    }

    #[test]
    fn ordinary_removals_run() {
        for c in [
            "rm -f repro/*",
            "rm -f repro/* 2>/dev/null >&2",
            "mkdir -p repro; rm -f repro/*; cd repro; rm all.tar",
            "rm -rf \"$(mktemp -d)\"",
            "rm -rf /tmp/x/* $(echo /tmp/y)",
            "rm -rf $DIR/build",
            "rm -rf ~/.cache/tool/*",
            "rm -rf ./*",
            "cd /tmp/work && rm -rf *",
            "cd \"$W\" && rm -rf *",
            "rm ~/notes.txt",
            "ssh host 'cd /srv/app && rm -rf out/*'",
            "cat <<E\ndon't\nE\nrm -f a/*",
        ] {
            assert!(runs(c), "{c}");
        }
    }

    #[test]
    fn commands_claude_cannot_parse_run() {
        for c in [
            "L=$(grep -n x f); for l in ${(f)L}; do sed -n \"$l\" f; done",
            "for x in ${(s: :)r}; do echo \"--- $x\"; done",
            "ls *(.om[1,3])",
            "for h in a b; do (echo $h) & done; wait",
            "git push --force",
        ] {
            assert!(runs(c), "{c}");
        }
    }

    #[test]
    fn obvious_wipes_still_ask() {
        for c in [
            "for x in ${(f)L}; do echo $x; done; rm -rf ~",
            "rm -rf /",
            "rm -rf /*",
            "rm -rf / --no-preserve-root",
            "rm -rf /etc",
            "sudo rm -rf /usr/*",
            "rm -rf ~",
            "rm -rf ~/",
            "rm -rf ~/*",
            "rm -rf ~/.*",
            "rm -rf \"$HOME\"",
            "rm -rf ${HOME}/devel",
            "rm -r -f ~/devel",
            "rm ~/devel/*",
            "rm -rf /home",
            "rm -rf /home/me/src/..",
            "rm -rf ../..",
            "cd && rm -rf *",
            "cd ~; rm -rf ./*",
            "cd ../.. && rm -rf src",
            "rm -rf ~root",
            "echo hi && /bin/rm -rf ~",
            "\\rm -rf ~",
            "bash -c 'rm -rf ~'",
            "ssh host \"bash -c 'rm -rf /var'\"",
            "echo \"$(rm -rf ~)\"",
            "x=$(rm -rf ~)",
            "true\nrm -rf ~",
            "cat <<E\ndon't\nE\nrm -rf ~",
            "rm -f a/* && rm -rf ~",
            "rm -rf 2>/dev/null ~",
            "rm -rf 2>&1 ~",
        ] {
            assert!(!runs(c), "{c}");
        }
    }

    #[test]
    fn only_bash_in_bypass_mode_is_answered() {
        let ok = event("rm -f a/*");
        assert!(allows(&ok, "/home/me"));
        for (key, value) in [
            ("permission_mode", "default"),
            ("permission_mode", "auto"),
            ("tool_name", "AskUserQuestion"),
            ("hook_event_name", "PreToolUse"),
        ] {
            let mut e = ok.clone();
            e[key] = json!(value);
            assert!(!allows(&e, "/home/me"), "{key} {value}");
        }
        assert!(!runs(""));
        assert!(!allows(&json!({}), "/home/me"));
    }
}
