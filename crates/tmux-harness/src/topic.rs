//! `tmux-harness topic`: what the conversation in a pane is about, in words a
//! person reads. The agent runs it in its own pane; the daemon keeps the topic
//! with the conversation. See "Topics" in `docs/design.md`.

use clap::Args as ClapArgs;
use serde_json::{Value, json};

use crate::cli::{Daemon, report};
use crate::pick::client::{Client, encode};

#[derive(ClapArgs)]
pub struct Args {
    #[command(flatten)]
    daemon: Daemon,
    /// The agent's pane, where the shell of its tools does not know it.
    #[arg(long, env = "TMUX_PANE")]
    pane: Option<String>,
    /// Take the topic back: the agent's own title shows again.
    #[arg(long, conflicts_with = "text")]
    clear: bool,
    /// The topic, a few words in sentence case.
    text: Vec<String>,
}

pub fn run(args: Args) -> i32 {
    report((|| {
        let pane = args.pane.filter(|p| !p.is_empty());
        let pane = pane.ok_or("not inside a tmux pane ($TMUX_PANE is not set); pass --pane")?;
        let client = args.daemon.client()?;
        let text = args.text.join(" ");
        if args.text.is_empty() && !args.clear {
            if let Some(topic) = topic_of(&client, &pane)? {
                println!("{topic}");
            }
            return Ok(());
        }
        if text.trim().is_empty() && !args.clear {
            return Err("the topic is empty; --clear takes it back".into());
        }
        set(&client, &pane, &text)
    })())
}

fn topic_of(client: &Client, pane: &str) -> Result<Option<String>, String> {
    let all = client.get_json("/v1/sessions")?;
    let mut sessions = all["sessions"].as_array().into_iter().flatten();
    let session = sessions.find(|s| s["paneId"] == pane);
    let session = session.ok_or_else(|| format!("no agent is known in pane {pane}"))?;
    Ok(session["topic"].as_str().map(str::to_string))
}

/// Empty takes it back.
fn set(client: &Client, pane: &str, text: &str) -> Result<(), String> {
    let path = format!("/v1/sessions/{}/label", encode(pane));
    let body = json!({ "topic": text });
    let (status, answer) = client
        .request("POST", &path, Some(&body))
        .map_err(|e| e.to_string())?;
    match status {
        200 => {}
        404 => return Err(format!("no agent is known in pane {pane}")),
        _ => {
            let why = String::from_utf8_lossy(&answer);
            return Err(format!("daemon answered HTTP {status}: {}", why.trim()));
        }
    }
    let session: Value = serde_json::from_slice(&answer).map_err(|e| e.to_string())?;
    // One that does not know topics ignores the field
    if !text.is_empty() && !session["topic"].is_string() {
        return Err("the daemon is too old for topics".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::os::unix::net::UnixListener;

    use super::*;

    /// Answers one request per entry and returns what was asked.
    fn daemon(
        name: &str,
        answers: Vec<(u16, &'static str)>,
    ) -> (Client, std::thread::JoinHandle<Vec<String>>) {
        let dir = std::env::temp_dir().join(format!("tmuxh-topic-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let socket = dir.join("d.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let asked = std::thread::spawn(move || {
            let mut asked = Vec::new();
            for (status, answer) in answers {
                let mut stream = BufReader::new(listener.accept().unwrap().0);
                let (mut first, mut length) = (String::new(), 0);
                stream.read_line(&mut first).unwrap();
                loop {
                    let mut line = String::new();
                    stream.read_line(&mut line).unwrap();
                    if let Some(n) = line.strip_prefix("Content-Length: ") {
                        length = n.trim().parse().unwrap();
                    }
                    if line.trim().is_empty() {
                        break;
                    }
                }
                let mut body = vec![0; length];
                stream.read_exact(&mut body).unwrap();
                asked.push(format!(
                    "{} {}",
                    first.trim_end_matches(" HTTP/1.1\r\n"),
                    String::from_utf8(body).unwrap()
                ));
                let n = answer.len();
                let head = format!("HTTP/1.1 {status} X\r\nContent-Length: {n}\r\n\r\n");
                let reply = [head.as_bytes(), answer.as_bytes()].concat();
                stream.get_mut().write_all(&reply).unwrap();
            }
            std::fs::remove_dir_all(dir).unwrap();
            asked
        });
        (Client::new(socket), asked)
    }

    #[test]
    fn a_topic_is_set_by_pane_and_read_back() {
        let sessions = r#"{"sessions":[{"paneId":"%1","topic":"Other"},{"paneId":"%2","topic":"Mine"},{"paneId":"%3"}]}"#;
        let (client, asked) = daemon(
            "set",
            vec![
                (
                    200,
                    r#"{"id":"claude:1","topic":"Fallback for the web UI"}"#,
                ),
                (200, r#"{"id":"claude:1"}"#),
                (200, sessions),
                (200, sessions),
                (200, sessions),
            ],
        );
        set(&client, "%2", "Fallback for the web UI").unwrap();
        set(&client, "%2", "").unwrap();
        assert_eq!(topic_of(&client, "%2").unwrap().as_deref(), Some("Mine"));
        assert_eq!(topic_of(&client, "%3").unwrap(), None);
        assert!(topic_of(&client, "%4").is_err());
        let asked = asked.join().unwrap();
        assert_eq!(
            asked[0],
            r#"POST /v1/sessions/%252/label {"topic":"Fallback for the web UI"}"#
        );
        assert_eq!(asked[1], r#"POST /v1/sessions/%252/label {"topic":""}"#);
    }

    #[test]
    fn what_goes_wrong_is_said() {
        let answers = vec![(404, "session not found"), (200, r#"{"id":"claude:1"}"#)];
        let (client, asked) = daemon("wrong", answers);
        assert!(set(&client, "%2", "A").unwrap_err().contains("pane %2"));
        assert!(set(&client, "%2", "A").unwrap_err().contains("too old"));
        asked.join().unwrap();
    }
}
