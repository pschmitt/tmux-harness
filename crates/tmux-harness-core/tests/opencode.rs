//! Replays a recorded OpenCode 2.5.1 event stream (scrubbed: home path
//! replaced) through the SSE parser, the event parser and the tracker.

mod common;

use std::fs;

use tmux_harness_core::opencode::{Event, SseParser, Tracker, parse_event};

fn recorded() -> Vec<String> {
    let raw = fs::read(common::fixtures_dir().join("opencode/events.sse")).unwrap();
    // Feed it in odd pieces, like a socket would.
    let mut sse = SseParser::default();
    raw.chunks(97).flat_map(|piece| sse.feed(piece)).collect()
}

#[test]
fn the_recording_is_split_into_events() {
    let events = recorded();
    assert!(events.len() > 40, "got {}", events.len());
    assert!(events[0].contains("server.connected"));
    assert!(
        events
            .iter()
            .all(|e| serde_json::from_str::<serde_json::Value>(e).is_ok())
    );
}

#[test]
fn replaying_the_recording_tracks_the_turns() {
    let mut tracker = Tracker::default();
    let mut asked = Vec::new();
    let mut prompts = Vec::new();
    for data in recorded() {
        let Some(event) = parse_event(&data) else {
            continue;
        };
        match &event {
            Event::PermissionAsked(r) => asked.push((r.action.clone(), r.resources.clone())),
            Event::PromptQueued { text, .. } => prompts.push(text.clone()),
            _ => {}
        }
        if let Some(session) = tracker.apply(&event)
            && let Some(track) = tracker.get(&session)
            && !track.pending.is_empty()
        {
            // While a request is open the turn is running and a dialog shows.
            assert!(track.running);
            let dialog = track.dialog().unwrap();
            assert_eq!(dialog.title.as_deref(), Some("Shell command"));
            assert_eq!(dialog.options.len(), 3);
        }
    }
    assert_eq!(
        asked,
        [
            (
                "shell".to_string(),
                vec!["echo spike-one > out1.txt".to_string()]
            ),
            (
                "shell".to_string(),
                vec!["echo spike-two > out2.txt".to_string()]
            ),
        ]
    );
    assert_eq!(prompts.len(), 6);
    assert_eq!(
        prompts[0],
        "Reply with just the word pong. Do not use tools."
    );

    let sessions: Vec<_> = tracker.sessions().collect();
    assert_eq!(sessions.len(), 2);
    for (id, track) in sessions {
        assert!(id.starts_with("ses_"));
        assert!(!track.running, "{id}: the recording ends idle");
        assert!(!track.failed, "{id}: an interrupt is not an error");
        assert!(track.pending.is_empty());
        assert_eq!(track.directory.as_deref(), Some("/home/user/project"));
    }
}

#[test]
fn unknown_events_are_ignored() {
    assert_eq!(
        parse_event(r#"{"type":"mcp.status.changed","data":{}}"#),
        None
    );
    assert_eq!(
        parse_event(r#"{"type":"session.text.delta","data":{"sessionID":"s"}}"#),
        None
    );
    assert_eq!(parse_event("not json"), None);
    // Permission events with a changed shape do not panic.
    assert_eq!(
        parse_event(r#"{"type":"permission.asked","data":{"id":1}}"#),
        None
    );
}

/// The 2.5.1 recording has usage updates and prompts that were never
/// delivered (that version sent no delivery event): the tracker folds the
/// usage into the session's totals, and the queue stays unknown until the
/// server's inbox was read.
#[test]
fn the_recording_gives_session_totals_and_an_unknown_queue() {
    let mut tracker = Tracker::default();
    for data in recorded() {
        if let Some(event) = parse_event(&data) {
            tracker.apply(&event);
        }
    }
    // The session that used the most (the recording has two)
    let (_, track) = tracker
        .sessions()
        .filter(|(_, t)| t.tokens.is_some())
        .max_by_key(|(_, t)| t.tokens.as_ref().map_or(0, |t| t.total))
        .expect("a session with usage");
    let facts = track.facts();
    // The last `session.usage.updated` of the recording
    let tokens = facts.tokens.unwrap();
    assert!(tokens.total > 35_000, "{tokens:?}");
    assert_eq!(facts.queue, None);
    // Every prompt of the recording was enqueued and (in 2.5.1) never delivered
    assert!(!track.inbox.is_empty());
}
