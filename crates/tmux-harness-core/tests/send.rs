//! The send path against an isolated tmux server (`tmux -S`, never the user's own) and a
//! stand-in for Claude's composer, `fixtures/stubs/fake_claude.sh` (Bash builtins read bytes without
//! spawning subprocesses per byte).
//!
//! `send_prompt` reaches tmux through `$TMUX`, so this file sets it once, to the private
//! server, before it starts any tmux command; the scenarios run in one test for that reason.

mod common;

use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

use tmux_harness_core::model::AgentKind;
use tmux_harness_core::send::{
    Phase, SendError, SendOptions, SendReport, Timing, Took, send_prompt, send_queued_now,
    shows_end, take_queued,
};
use tmux_harness_core::tmux::read_composer;

struct Server {
    dir: PathBuf,
    sock: PathBuf,
    count: u32,
}

struct Stub {
    pane: String,
    log: PathBuf,
}

impl Server {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("thc-send-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("tmux.sock");
        // Safe here: nothing else runs yet in this test binary.
        unsafe {
            std::env::set_var("TMUX", format!("{},0,0", sock.display()));
        }
        std::fs::write(
            dir.join("fake_claude.sh"),
            include_str!("fixtures/stubs/fake_claude.sh"),
        )
        .unwrap();
        Self {
            dir,
            sock,
            count: 0,
        }
    }

    fn tmux(&self, args: &[&str]) -> String {
        let out = Command::new("tmux")
            .arg("-S")
            .arg(&self.sock)
            .args(["-f", "/dev/null"])
            .args(args)
            .env_remove("TMUX")
            .output()
            .unwrap();
        assert!(out.status.success(), "tmux {args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn capture(&self, pane: &str) -> String {
        self.tmux(&["capture-pane", "-p", "-t", pane])
    }

    /// A pane running the stub, with `env` set, waiting until it drew its screen.
    fn stub(&mut self, env: &[&str], working: bool) -> Stub {
        self.count += 1;
        let log = self.dir.join(format!("log{}", self.count));
        if working {
            std::fs::write(format!("{}.working", log.display()), "").unwrap();
        }
        let cmd = format!(
            "env {} bash {} {}",
            env.join(" "),
            self.dir.join("fake_claude.sh").display(),
            log.display()
        );
        let pane = self
            .tmux(&[
                "new-session",
                "-d",
                "-x",
                "100",
                "-y",
                "30",
                "-s",
                &format!("s{}", self.count),
                "-P",
                "-F",
                "#{pane_id}",
                &cmd,
            ])
            .trim()
            .to_string();
        let stub = Stub { pane, log };
        self.wait_for(&stub, "? for shortcuts");
        stub
    }

    fn wait_for(&self, stub: &Stub, needle: &str) {
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            if self.capture(&stub.pane).contains(needle) {
                return;
            }
            assert!(
                Instant::now() < end,
                "no {needle:?} in the pane:\n{}",
                self.capture(&stub.pane)
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Types `text` as a person would (not as a paste).
    fn type_text(&self, stub: &Stub, text: &str) {
        self.tmux(&["send-keys", "-t", &stub.pane, "-l", text]);
        self.wait_for(stub, text);
    }
}

fn submitted(stub: &Stub) -> Vec<String> {
    std::fs::read_to_string(&stub.log)
        .unwrap_or_default()
        .split("\n---\n")
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect()
}

/// Until the stub's log has `entry`.
fn wait_submitted(stub: &Stub, entry: &str) {
    let end = Instant::now() + Duration::from_secs(10);
    while !submitted(stub).iter().any(|s| s == entry) {
        assert!(Instant::now() < end, "no {entry:?}: {:?}", submitted(stub));
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn wait_gone(srv: &Server, stub: &Stub, needle: &str) {
    let end = Instant::now() + Duration::from_secs(10);
    while srv.capture(&stub.pane).contains(needle) {
        assert!(Instant::now() < end, "still {needle:?} in the pane");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn fast() -> Timing {
    Timing {
        settle: Duration::from_millis(30),
        paste_timeout: Duration::from_secs(12),
        // Long for a build server that is busy: half of it is what the second Enter waits
        submit_timeout: Duration::from_secs(8),
        poll: Duration::from_millis(60),
    }
}

fn opts(submit: bool, clear_first: bool) -> SendOptions {
    SendOptions {
        timing: fast(),
        ..SendOptions::new(AgentKind::Claude, submit, clear_first)
    }
}

fn send(stub: &Stub, text: &str, submit: bool, clear_first: bool) -> Result<SendReport, SendError> {
    send_prompt(&stub.pane, text, &opts(submit, clear_first))
}

fn expect_err(r: Result<SendReport, SendError>, code: &str, phase: Phase, dup: bool) {
    let e = r.expect_err("the send should fail");
    assert_eq!(
        (e.code.as_str(), e.phase, e.duplicate_risk),
        (code, phase, dup),
        "{e}"
    );
}

#[test]
fn verified_send_scenarios() {
    let mut srv = Server::new();

    // A prompt, several lines with a tab: pasted as typed, submitted once.
    let s = srv.stub(&[], false);
    let r = send(&s, "fix the\n\tfailing test", true, false).unwrap();
    assert!(r.verified && !r.queued && !r.steered, "{r:?}");
    assert_eq!(submitted(&s), ["fix the\n\tfailing test"]);

    // A long paste collapses into a marker; it is still verified and sent whole.
    let long = (1..=40)
        .map(|n| format!("log line {n}"))
        .collect::<Vec<_>>()
        .join("\n");
    let r = send(&s, &format!("summarise:\n{long}"), true, false).unwrap();
    assert!(r.verified, "{r:?}");
    assert_eq!(submitted(&s)[1], format!("summarise:\n{long}"));

    // Bash mode: the leading `!` switches the composer.
    let r = send(&s, "!ls -la", true, false).unwrap();
    assert!(r.verified, "{r:?}");
    assert_eq!(submitted(&s)[2], "!ls -la");

    // Control bytes never reach the pane.
    expect_err(
        send(&s, "rm -rf\x1b[2J", true, false),
        "invalid_prompt",
        Phase::BeforeWrite,
        false,
    );
    assert_eq!(submitted(&s).len(), 3);

    // An agent that still starts is not typed at when the client says so; one that is up is.
    let ready = |agent| SendOptions {
        when_ready: true,
        agent,
        ..opts(true, true)
    };
    let starting = srv
        .tmux(&[
            "new-window",
            "-d",
            "-P",
            "-F",
            "#{pane_id}",
            "stty -echo; exec cat >/dev/null",
        ])
        .trim()
        .to_string();
    for agent in [AgentKind::Claude, AgentKind::Opencode] {
        expect_err(
            send_prompt(&starting, "too early", &ready(agent)),
            "not_ready",
            Phase::BeforeWrite,
            false,
        );
    }
    assert!(!srv.capture(&starting).contains("too early"));
    send_prompt(&s.pane, "just in time", &ready(AgentKind::Claude)).unwrap();
    assert_eq!(submitted(&s)[3], "just in time");
    // OpenCode's composer cannot be read, but it asks for bracketed paste
    let up = srv
        .tmux(&[
            "new-window",
            "-d",
            "-P",
            "-F",
            "#{pane_id}",
            "printf '\\033[?2004h'; exec cat",
        ])
        .trim()
        .to_string();
    let end = Instant::now() + Duration::from_secs(10);
    while srv
        .tmux(&["display-message", "-p", "-t", &up, "#{bracket_paste_flag}"])
        .trim()
        == "0"
    {
        assert!(Instant::now() < end, "no bracketed paste");
        std::thread::sleep(Duration::from_millis(50));
    }
    let sent = send_prompt(&up, "hello opencode", &ready(AgentKind::Opencode));
    // Only a tmux that tells about bracketed paste can say so; else it is the client's to keep
    if srv
        .tmux(&["display-message", "-p", "-t", &up, "#{bracket_paste_flag}"])
        .trim()
        == "1"
    {
        sent.unwrap();
        assert!(srv.capture(&up).contains("hello opencode"));
    } else {
        expect_err(sent, "not_ready", Phase::BeforeWrite, false);
    }

    // The terminal shows a subagent: the prompt goes to the main agent all the same.
    let v = srv.stub(&["VIEW=1"], false);
    srv.wait_for(&v, "● general-purpose");
    let r = send(&v, "for the main agent", true, false).unwrap();
    assert!(r.verified, "{r:?}");
    assert_eq!(submitted(&v), ["for the main agent"]);
    assert!(srv.capture(&v.pane).contains("● main"));
    // A draft that a person typed there is still theirs, and not sent to anyone
    let v = srv.stub(&["VIEW=1"], false);
    srv.type_text(&v, "my own draft");
    expect_err(
        send(&v, "from the app", true, false),
        "foreign_draft",
        Phase::BeforeWrite,
        false,
    );
    assert!(srv.capture(&v.pane).contains("my own draft"));
    assert_eq!(submitted(&v), [""; 0]);
    // Where the view does not change nothing is typed.
    let v = srv.stub(&["VIEW=stuck"], false);
    expect_err(
        send(&v, "for the main agent", true, false),
        "subagent_view",
        Phase::BeforeWrite,
        false,
    );
    assert_eq!(submitted(&v), [""; 0]);

    // A draft a person typed is left alone, also with clearFirst.
    let h = srv.stub(&[], false);
    srv.type_text(&h, "my own draft");
    expect_err(
        send(&h, "from the app", true, false),
        "foreign_draft",
        Phase::BeforeWrite,
        false,
    );
    expect_err(
        send(&h, "from the app", true, true),
        "foreign_draft",
        Phase::BeforeWrite,
        false,
    );
    expect_err(
        send(&h, "from the app", false, true),
        "foreign_draft",
        Phase::BeforeWrite,
        false,
    );
    assert!(srv.capture(&h.pane).contains("my own draft"));
    assert!(!srv.capture(&h.pane).contains("from the app"));
    assert!(submitted(&h).is_empty());

    // Late answers of a terminal are nobody's draft: they go, with a name in the rule or without,
    // whether they stand there before, or around what the harness typed, or come with the paste.
    let replies = "?64;1;2;4;6;9;15;18;21;22c>41;320;0c8;50;53t4;0;0t";
    for env in [&[][..], &["TITLE=my-topic"][..]] {
        let g = srv.stub(env, false);
        srv.type_text(&g, replies);
        let r = send(&g, "/model haiku", true, false).unwrap();
        assert!(r.verified, "{r:?}");
        assert_eq!(submitted(&g), ["/model haiku"]);
        send(&g, "a draft", false, false).unwrap();
        srv.type_text(&g, replies);
        send(&g, " goes on", true, false).unwrap();
        assert_eq!(submitted(&g)[1], "a draft goes on");
        // A person's draft stays, with a name in the rule as well
        srv.type_text(&g, "my own words");
        expect_err(
            send(&g, "/model haiku", true, false),
            "foreign_draft",
            Phase::BeforeWrite,
            false,
        );
        srv.type_text(&g, replies);
        expect_err(
            send(&g, "/model haiku", true, false),
            "foreign_draft",
            Phase::BeforeWrite,
            false,
        );
        assert!(srv.capture(&g.pane).contains("my own words"));
        // ... unless it is what the app shows as the draft and sends
        let r = send(&g, "my own words", true, false).unwrap();
        assert!(r.verified, "{r:?}");
        assert_eq!(submitted(&g)[2], "my own words");
    }
    let once = srv.stub(&["REPLIES=once"], false);
    let r = send(&once, "/effort high", true, false).unwrap();
    assert!(r.verified, "{r:?}");
    assert_eq!(submitted(&once), ["/effort high"]);
    let always = srv.stub(&["REPLIES=always"], false);
    expect_err(
        send(&always, "/effort high", true, false),
        "foreign_draft",
        Phase::AfterWriteBeforeEnter,
        false,
    );
    assert!(submitted(&always).is_empty());
    assert!(!srv.capture(&always.pane).contains("/effort"));
    // Where the composer cannot be read, Enter is not pressed behind them either
    let blind = srv
        .tmux(&[
            "new-window",
            "-d",
            "-P",
            "-F",
            "#{pane_id}",
            &format!("printf '%s' '{replies}'; exec cat"),
        ])
        .trim()
        .to_string();
    std::thread::sleep(Duration::from_millis(300));
    expect_err(
        send_prompt(&blind, "/model haiku", &opts(true, false)),
        "foreign_draft",
        Phase::AfterWriteBeforeEnter,
        false,
    );

    // Sending exactly what that draft says (the app shows the pane's draft) submits it as
    // it is: nothing is typed, Enter goes once.
    let r = send(&h, "my own draft", true, false).unwrap();
    assert!(r.verified, "{r:?}");
    assert_eq!(submitted(&h), ["my own draft"]);

    // The app showed a draft typed in the terminal and the user edited it there: with
    // `replaces` naming what was shown, the composer is cleared and the edit sent.
    let e = srv.stub(&[], false);
    srv.type_text(&e, "typed at the desk");
    let with = |replaces: &str| SendOptions {
        replaces: Some(replaces.to_string()),
        ..opts(true, true)
    };
    // Not what the composer shows: left alone
    expect_err(
        send_prompt(&e.pane, "edited on the phone", &with("something else")),
        "foreign_draft",
        Phase::BeforeWrite,
        false,
    );
    assert!(submitted(&e).is_empty());
    let r = send_prompt(&e.pane, "edited on the phone", &with("typed at the desk")).unwrap();
    assert!(r.verified, "{r:?}");
    assert_eq!(submitted(&e), ["edited on the phone"]);

    // Forced, it goes over any draft, wherever its cursor is, and says what it erased.
    let f = srv.stub(&[], false);
    let force = SendOptions {
        force: true,
        ..opts(true, true)
    };
    let r = send_prompt(&f.pane, "nothing in the way", &force).unwrap();
    assert_eq!(r.erased, None, "{r:?}");
    wait_submitted(&f, "nothing in the way");
    srv.type_text(&f, "half a thought");
    srv.tmux(&["send-keys", "-N", "7", "-t", &f.pane, "Left"]);
    let r = send_prompt(&f.pane, "sent from the phone", &force).unwrap();
    assert!(r.verified, "{r:?}");
    assert_eq!(r.erased.as_deref(), Some("half a thought"));
    assert_eq!(submitted(&f), ["nothing in the way", "sent from the phone"]);
    // A paste that never shows: the error has the draft
    let f = srv.stub(&["NOECHO=1"], false);
    srv.tmux(&["send-keys", "-t", &f.pane, "-l", "!only a command"]);
    srv.wait_for(&f, "! only a command");
    let e = send_prompt(&f.pane, "lost on the way", &force).unwrap_err();
    assert_eq!(e.code, "paste_unverified", "{e}");
    assert_eq!(e.erased.as_deref(), Some("!only a command"));
    let f = srv.stub(&[], false);
    // Several lines, from within the first of them
    send(&f, "one\ntwo\nthree", false, false).unwrap();
    srv.type_text(&f, " and four");
    srv.tmux(&["send-keys", "-N", "18", "-t", &f.pane, "Left"]);
    let r = send_prompt(&f.pane, "instead of it", &force).unwrap();
    assert_eq!(r.erased.as_deref(), Some("one\ntwo\nthree and four"));
    assert_eq!(submitted(&f), ["instead of it"]);

    // The daemon's own leftover is cleared by clearFirst, once, and replaced.
    let o = srv.stub(&[], false);
    send(&o, "first version of the draft", false, false).unwrap();
    srv.wait_for(&o, "first version");
    send(&o, "second version", false, true).unwrap();
    let screen = srv.capture(&o.pane);
    assert!(
        screen.contains("second version") && !screen.contains("first version"),
        "{screen}"
    );
    let r = send(&o, "final prompt", true, true).unwrap();
    assert!(r.verified);
    assert_eq!(submitted(&o), ["final prompt"]);

    // Without clearFirst an own draft stays and the prompt follows it. The stub must
    // show the draft first: on a loaded builder the next send could otherwise read a
    // composer that had not caught up yet and take the draft for someone else's
    send(&o, "part one, ", false, false).unwrap();
    srv.wait_for(&o, "part one,");
    send(&o, "part two", true, false).unwrap();
    assert_eq!(submitted(&o)[1], "part one, part two");

    // The user has scrolled up (copy mode): the keys must reach the agent, not tmux. Clearing a
    // leftover needs them too, and with the first Enter lost the send would press it twice.
    // With vi keys, the mode keeps Escape to itself; emacs keys would let it end the mode.
    let c = srv.stub(&[], false);
    srv.tmux(&["set-option", "-w", "-t", &c.pane, "mode-keys", "vi"]);
    send(&c, "left over", false, false).unwrap();
    srv.wait_for(&c, "left over");
    srv.tmux(&["copy-mode", "-t", &c.pane]);
    let r = send(&c, "sent while scrolled", true, true).unwrap();
    assert!(r.verified, "{r:?}");
    assert_eq!(submitted(&c), ["sent while scrolled"]);
    srv.tmux(&["copy-mode", "-t", &c.pane]);
    tmux_harness_core::tmux::send_keys(&c.pane, &["x"]).unwrap();
    srv.wait_for(&c, "❯ x");

    // An Enter the agent swallowed is sent once more; the prompt arrives once.
    let w = srv.stub(&["SWALLOW_ENTER=once"], false);
    let r = send(&w, "only once please", true, false).unwrap();
    assert!(r.verified);
    assert_eq!(submitted(&w), ["only once please"]);

    // Enter that never takes: the prompt stays in the composer; a retry could duplicate.
    let n = srv.stub(&["SWALLOW_ENTER=always"], false);
    expect_err(
        send(&n, "stuck", true, false),
        "submit_unconfirmed",
        Phase::AfterEnterUnknown,
        true,
    );

    // A paste that does not show up: no Enter.
    let d = srv.stub(&["NOECHO=1"], false);
    expect_err(
        send(&d, "lost", true, false),
        "paste_unverified",
        Phase::AfterWriteBeforeEnter,
        false,
    );
    assert!(submitted(&d).is_empty());

    // Steering a running turn: the prompt goes in and is reported queued.
    let q = srv.stub(&[], true);
    let r = send(&q, "also add a --quiet flag", true, false).unwrap();
    assert!(r.verified && r.steered && r.queued, "{r:?}");
    assert_eq!(submitted(&q), ["also add a --quiet flag"]);
    // The queued banner is not a draft: the next send is not refused.
    let r = send(&q, "and update the docs", true, false).unwrap();
    assert!(r.queued, "{r:?}");
    assert_eq!(submitted(&q).len(), 2);

    // Right away: the queue with its key, and a new prompt with it instead of Enter.
    let keys = ["C-x".to_string(), "C-s".to_string()];
    let refused = |pane: &str| send_queued_now(pane, &keys, false).unwrap_err().code;
    srv.type_text(&q, "half a thought");
    srv.wait_for(&q, "half a thought");
    assert_eq!(refused(&q.pane), "foreign_draft");
    srv.tmux(&["send-keys", "-t", &q.pane, "C-u"]);
    srv.wait_for(&q, "Press up to edit");
    send_queued_now(&q.pane, &keys, false).unwrap();
    wait_submitted(&q, "[send now]");
    // The log comes before the redraw.
    wait_gone(&srv, &q, "Press up to edit");
    assert_eq!(refused(&q.pane), "nothing_queued");
    let now = SendOptions {
        submit_keys: keys.to_vec(),
        ..opts(true, false)
    };
    let r = send_prompt(&q.pane, "and hurry", &now).unwrap();
    assert!(r.verified && !r.queued, "{r:?}");
    wait_submitted(&q, "and hurry");

    taking_the_queue_back(&mut srv);

    // An open picker refuses the send.
    let fixture = common::fixtures_dir().join("screens/regressions/claude_model_picker_cursor.txt");
    let screen = srv.dir.join("picker.txt");
    std::fs::write(
        &screen,
        std::fs::read_to_string(&fixture)
            .unwrap()
            .replace("\\e", "\x1b"),
    )
    .unwrap();
    let pk = srv.dir.join("picker.sh");
    std::fs::write(&pk, format!("cat {}; sleep 60\n", screen.display())).unwrap();
    let pane = srv
        .tmux(&[
            "new-session",
            "-d",
            "-x",
            "100",
            "-y",
            "30",
            "-s",
            "picker",
            "-P",
            "-F",
            "#{pane_id}",
            &format!("sh {}", pk.display()),
        ])
        .trim()
        .to_string();
    let p = Stub {
        pane,
        log: srv.dir.join("none"),
    };
    srv.wait_for(&p, "Select model");
    expect_err(
        send(&p, "hello", true, false),
        "modal_open",
        Phase::BeforeWrite,
        false,
    );

    let _ = Command::new("tmux")
        .arg("-S")
        .arg(&srv.sock)
        .arg("kill-server")
        .env_remove("TMUX")
        .status();
    let _ = std::fs::remove_dir_all(&srv.dir);
}

/// The agent's Up on its empty composer, and what it holds then out of there again.
fn taking_the_queue_back(srv: &mut Server) {
    let up = ["Up".to_string()];
    let q = srv.stub(&[], true);
    let take = |waiting: bool, outcome: &mut dyn FnMut(Option<&str>) -> Option<Took>| {
        take_queued(&q.pane, &up, waiting, &fast(), outcome)
    };
    let code = |r: Result<Vec<String>, SendError>| r.unwrap_err().code;
    assert_eq!(code(take(false, &mut |_| None)), "nothing_queued");

    let prompts = ["the first one", "and a second\nof two lines"];
    for p in prompts {
        assert!(send(&q, p, true, false).unwrap().queued);
    }
    srv.type_text(&q, "half a thought");
    assert_eq!(code(take(true, &mut |_| None)), "foreign_draft");
    srv.tmux(&["send-keys", "-t", &q.pane, "C-u"]);
    srv.wait_for(&q, "Press up to edit");

    let all = prompts.join("\n");
    let got = take(false, &mut |shown| {
        shows_end(shown?, &all).then(|| Took::Back(prompts.map(String::from).to_vec()))
    });
    assert_eq!(got.unwrap(), prompts);
    // Nothing is left in the composer, nothing was sent, and the turn still runs
    let screen = srv.capture(&q.pane);
    assert!(
        !screen.contains("first one") && screen.contains("esc to interrupt"),
        "{screen}"
    );
    assert_eq!(submitted(&q), prompts);
    let interrupted = PathBuf::from(format!("{}.interrupted", q.log.display()));
    assert!(!interrupted.exists());

    // Too late: the key brings back the last prompt of the history, which goes out again
    let mut asked = 0;
    let gone = take(true, &mut |shown| {
        asked += 1;
        shown.map(|s| {
            assert!(s.starts_with("and a second"), "{s}");
            Took::Gone
        })
    });
    assert_eq!(code(gone), "nothing_queued");
    assert!(asked > 0);
    let screen = srv.capture(&q.pane);
    assert!(!screen.contains("and a second"), "{screen}");

    // Nobody knows: what is there stays there
    let unknown = take(true, &mut |_| None).unwrap_err();
    assert_eq!(
        (unknown.code.as_str(), unknown.phase),
        ("outcome_unknown", Phase::AfterEnterUnknown)
    );
    assert!(srv.capture(&q.pane).contains("and a second"));
    assert!(!interrupted.exists());
}

#[test]
fn the_end_of_a_long_text() {
    // agy 1.6.4 after Up, with a prompt of 30 lines and two short ones before it
    let screen = common::fixtures_dir().join("screens/agy/composer_scrolled_1_6_4.txt");
    let raw = std::fs::read_to_string(screen)
        .unwrap()
        .replace("\\e", "\x1b");
    let shown = read_composer(&raw, None, 40).unwrap().text;
    let line = |i| {
        format!(
            "long line {i} with some more words so that it wraps around the pane, which is a hundred and forty columns wide, at least once, I would say\n"
        )
    };
    let long: String = (0..30).map(line).collect();
    let last = "/home/user/pic.png\nwhat colour is this";
    assert!(
        shows_end(&shown, &format!("first queued\n{long}{last}")),
        "{shown}"
    );
    assert!(!shows_end(
        &shown,
        &format!("first queued\n{long}{last}, exactly")
    ));
    // A short one has to be there as a whole
    assert!(shows_end("three\nfour", "three\nfour"));
    assert!(!shows_end("three\nfour", "one\ntwo\nthree\nfour"));
}
