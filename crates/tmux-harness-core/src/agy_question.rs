//! agy's `ask_question` tool: the questions as its `PreToolUse` hook carries them, and the
//! answer, given with the keys of agy's own form.
//!
//! The hook payload has every question with its options, so nothing about them is read from the
//! screen. The answer has no channel in a TUI with its embedded server (a hook's result can only
//! allow or deny the tool), so [`answer`] types it. It never types blind: each key is sent only
//! after the screen shows the question it is for, and a toggle is checked before the next one.
//! Recorded with agy 1.6.1 (`tests/fixtures/agy/`).

use serde_json::Value;

use crate::model::{Dialog, DialogOption, DialogQuestion, QuestionAnswer, QuestionOption};
use crate::questions::{Picked, Rules, pick_all};

/// The form takes the digits 1 to 9, and one of them is "Write-in...".
const MAX_KEYS: usize = 9;

fn text<'a>(v: &'a Value, keys: &[&str]) -> &'a str {
    keys.iter()
        .find_map(|k| v.get(k).and_then(Value::as_str))
        .unwrap_or_default()
}

fn event_name(event: &Value) -> &str {
    text(event, &["hookEventName", "hook_event_name"])
}

/// Whether the hook event is about a call of agy's question tool.
pub fn is_question(event: &Value) -> bool {
    event.pointer("/toolCall/name").and_then(Value::as_str) == Some("ask_question")
}

/// The id of the event's tool call: its own, else the step.
fn call_id(event: &Value) -> Option<String> {
    event
        .pointer("/toolCall/id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .map(str::to_string)
        .or_else(|| {
            let step = event.get("stepIdx")?.as_u64()?;
            Some(format!("{}-{step}", text(event, &["conversationId"])))
        })
}

/// The dialog of a `PreToolUse` of the question tool.
pub fn parse(event: &Value) -> Option<Dialog> {
    if event_name(event) != "PreToolUse" || !is_question(event) {
        return None;
    }
    let questions: Vec<DialogQuestion> = event
        .pointer("/toolCall/args/questions")?
        .as_array()?
        .iter()
        .map(|q| DialogQuestion {
            header: None,
            question: text(q, &["question"]).to_string(),
            multi_select: q.get("is_multi_select").and_then(Value::as_bool) == Some(true),
            options: q
                .get("options")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .enumerate()
                .map(|(i, label)| QuestionOption {
                    key: (i + 1).to_string(),
                    label: label.to_string(),
                    description: String::new(),
                    recommended: false,
                })
                .collect(),
        })
        .collect();
    let first = questions.first()?;
    Some(Dialog {
        id: Some(format!("agy-{}", call_id(event)?)),
        title: Some("Question".into()),
        question: first.question.clone(),
        options: first
            .options
            .iter()
            .enumerate()
            .map(|(i, o)| DialogOption {
                key: o.key.clone(),
                label: o.label.clone(),
                selected: i == 0,
            })
            .collect(),
        questions,
        ..Default::default()
    })
}

/// Whether the hook event means that the question `dialog` is over: its call returned, or the
/// model runs again.
pub fn ended_by(dialog: &Dialog, event: &Value) -> bool {
    match event_name(event) {
        "PostToolUse" => {
            is_question(event)
                && call_id(event).is_some_and(|id| dialog.id == Some(format!("agy-{id}")))
        }
        "PreInvocation" | "Stop" | "SessionStart" | "SessionEnd" => true,
        _ => false,
    }
}

/// What the form shows.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Form {
    /// `Question 1/2`: from 1.
    current: usize,
    total: usize,
    /// The options' check marks; `None` on a single-select question.
    checked: Vec<Option<bool>>,
    /// `Your answer:` is open.
    writing: bool,
}

/// The form at the bottom of a plain capture.
fn read_form(screen: &str) -> Option<Form> {
    let lines: Vec<&str> = screen.lines().collect();
    let (at, current, total) = lines.iter().enumerate().rev().find_map(|(i, line)| {
        let rest = line.trim_start().strip_prefix("Question ")?;
        let (numbers, _) = rest.split_once(':')?;
        let (current, total) = numbers.split_once('/')?;
        Some((i, current.parse().ok()?, total.parse().ok()?))
    })?;
    let below = &lines[at + 1..];
    // An answered form that scrolled up has the composer's rules below it
    if below.iter().any(|l| l.trim_start().starts_with("───")) {
        return None;
    }
    let mut checked = Vec::new();
    for line in below {
        let line = line.trim_start().trim_start_matches('>').trim_start();
        let Some(rest) = line.strip_prefix(&format!("{}. ", checked.len() + 1)) else {
            continue;
        };
        checked.push(if rest.starts_with("[x]") {
            Some(true)
        } else {
            rest.starts_with("[ ]").then_some(false)
        });
    }
    Some(Form {
        current,
        total,
        checked,
        writing: below.iter().any(|l| {
            l.trim_start() == "Your answer:" || l.trim_start().starts_with("Your answer: ")
        }),
    })
}

/// The pane the answer is typed into.
pub trait Port {
    fn screen(&mut self) -> Option<String>;
    fn keys(&mut self, keys: &[&str]) -> Result<(), String>;
    fn paste(&mut self, text: &str) -> Result<(), String>;
    fn wait(&mut self);
}

/// How often the screen is read for one expected change (with [`Port::wait`] in between).
const TRIES: usize = 60;

fn wait_for(
    port: &mut impl Port,
    what: &str,
    ok: impl Fn(Option<&Form>) -> bool,
) -> Result<Option<Form>, String> {
    for _ in 0..TRIES {
        if let Some(screen) = port.screen() {
            let form = read_form(&screen);
            if ok(form.as_ref()) {
                return Ok(form);
            }
        }
        port.wait();
    }
    Err(format!(
        "agy's form did not show {what}; look at the terminal"
    ))
}

/// The answers, checked against the questions before anything is typed.
pub fn check(dialog: &Dialog, given: &[QuestionAnswer]) -> Result<Vec<Picked>, String> {
    let rules = vec![
        Rules {
            other: true,
            optional: false,
        };
        dialog.questions.len()
    ];
    let picked: Vec<Picked> = pick_all(&dialog.questions, given, &rules)?
        .into_iter()
        .flatten()
        .collect();
    for (q, p) in dialog.questions.iter().zip(&picked) {
        let last = match p {
            Picked::Options(chosen) => chosen.iter().max().map_or(0, |i| i + 1),
            Picked::Text(_) => q.options.len() + 1,
        };
        if last > MAX_KEYS {
            return Err("agy's form takes only the digits 1 to 9; answer in the terminal".into());
        }
    }
    Ok(picked)
}

/// Answers all questions of the open form.
pub fn answer(
    port: &mut impl Port,
    dialog: &Dialog,
    given: &[QuestionAnswer],
) -> Result<(), String> {
    let picked = check(dialog, given)?;
    let total = dialog.questions.len();
    let at =
        |n: usize| move |f: Option<&Form>| f.is_some_and(|f| f.current == n && f.total == total);

    // Somebody may have begun in the terminal
    let shown = wait_for(port, "the question", |f| {
        f.is_some_and(|f| f.total == total)
    })?;
    let mut current = shown.as_ref().map_or(1, |f| f.current);
    if shown.is_some_and(|f| f.writing) {
        return Err("an answer is being typed in the terminal".into());
    }
    while current > 1 {
        port.keys(&["Left"])?;
        current -= 1;
        wait_for(port, "the question before", at(current))?;
    }

    for (i, (question, picked)) in dialog.questions.iter().zip(&picked).enumerate() {
        let n = i + 1;
        let form = wait_for(port, &format!("question {n}"), |f| {
            f.is_some_and(|f| {
                f.current == n && f.total == total && f.checked.len() > question.options.len()
            })
        })?
        .ok_or("the form is gone")?;
        match picked {
            Picked::Text(answer) => {
                port.keys(&[&(question.options.len() + 1).to_string()])?;
                wait_for(port, "the text field", |f| f.is_some_and(|f| f.writing))?;
                // One line: Enter submits it
                let line = answer.split_whitespace().collect::<Vec<_>>().join(" ");
                port.paste(&line)?;
                port.wait();
                port.keys(&["Enter"])?;
            }
            Picked::Options(chosen) if question.multi_select => {
                for (o, mark) in form.checked.iter().take(question.options.len()).enumerate() {
                    let want = chosen.contains(&o);
                    if mark.unwrap_or(false) == want {
                        continue;
                    }
                    port.keys(&[&(o + 1).to_string()])?;
                    wait_for(port, "the choice", |f| {
                        f.is_some_and(|f| f.current == n && f.checked.get(o) == Some(&Some(want)))
                    })?;
                }
                port.keys(&["Enter"])?;
            }
            Picked::Options(chosen) => port.keys(&[&(chosen[0] + 1).to_string()])?,
        }
        if n < total {
            wait_for(port, "the next question", at(n + 1))?;
        }
    }
    wait_for(port, "that the answers were taken", |f| f.is_none())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn events() -> Vec<Value> {
        include_str!("../tests/fixtures/agy/hooks-1.6.1.jsonl")
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    fn asked() -> Dialog {
        events().iter().find_map(parse).expect("a question")
    }

    fn given(question: usize, keys: &[&str], text: Option<&str>) -> QuestionAnswer {
        QuestionAnswer {
            question,
            options: keys.iter().map(|k| k.to_string()).collect(),
            text: text.map(str::to_string),
        }
    }

    #[test]
    fn the_hook_carries_the_questions_with_their_options() {
        let d = asked();
        assert_eq!(d.question, "Which fruits?");
        assert_eq!(d.questions.len(), 2);
        assert!(d.questions[0].multi_select && !d.questions[1].multi_select);
        let labels: Vec<_> = d.questions[0].options.iter().map(|o| &o.label).collect();
        assert_eq!(labels, ["Apple", "Pear", "Plum"]);
        assert_eq!(d.questions[1].options[1].key, "2");
        assert!(d.id.unwrap().starts_with("agy-call_"));
    }

    #[test]
    fn only_its_own_result_or_the_next_turn_ends_a_question() {
        let d = asked();
        let events = events();
        let of = |name: &str, question: bool| {
            events
                .iter()
                .find(|e| event_name(e) == name && is_question(e) == question)
                .unwrap()
        };
        assert!(ended_by(&d, of("PostToolUse", true)));
        assert!(!ended_by(&d, of("PostToolUse", false)));
        assert!(!ended_by(&d, of("PreToolUse", false)));
        assert!(ended_by(&d, of("Stop", false)));
    }

    #[test]
    fn reads_the_form_of_agy_1_6_1() {
        let form = |s: &str| read_form(s).unwrap();
        let single = form(include_str!("../tests/fixtures/agy/question-single.txt"));
        assert_eq!(
            (single.current, single.total, single.writing),
            (1, 1, false)
        );
        assert_eq!(single.checked, vec![None; 4]);
        let multi = form(include_str!(
            "../tests/fixtures/agy/question-multi-writing.txt"
        ));
        assert_eq!((multi.current, multi.total, multi.writing), (1, 2, true));
        assert_eq!(multi.checked[..3], [Some(true), Some(false), Some(false)]);
        assert_eq!(
            read_form(include_str!("../tests/fixtures/agy/question-answered.txt")),
            None
        );
    }

    /// agy's form as observed: a digit chooses and moves on, or toggles on a multi-select
    /// question; the last answer submits.
    struct Fake {
        questions: Vec<DialogQuestion>,
        at: usize,
        marks: Vec<bool>,
        writing: Option<String>,
        answers: Vec<String>,
        done: bool,
    }

    impl Fake {
        fn new(d: &Dialog) -> Self {
            Self {
                marks: vec![false; d.questions[0].options.len()],
                questions: d.questions.clone(),
                at: 0,
                writing: None,
                answers: vec![String::new(); d.questions.len()],
                done: false,
            }
        }
        fn next(&mut self, answer: String) {
            self.answers[self.at] = answer;
            self.at += 1;
            self.writing = None;
            match self.questions.get(self.at) {
                Some(q) => self.marks = vec![false; q.options.len()],
                None => self.done = true,
            }
        }
    }

    impl Port for Fake {
        fn screen(&mut self) -> Option<String> {
            if self.done {
                return Some("? Which fruits?\n> Apple\n───────\n>\n".into());
            }
            let q = &self.questions[self.at];
            let mut s = format!(
                "Question {}/{}: {}\n",
                self.at + 1,
                self.questions.len(),
                q.question
            );
            for (i, o) in q.options.iter().enumerate() {
                let mark = match (q.multi_select, self.marks[i]) {
                    (false, _) => "",
                    (true, true) => "[x] ",
                    (true, false) => "[ ] ",
                };
                s += &format!("  {}. {mark}{}\n", i + 1, o.label);
            }
            s += &format!("> {}. Write-in...\n", q.options.len() + 1);
            if let Some(w) = &self.writing {
                s += &format!("  Your answer: {w}\n");
            }
            Some(s)
        }
        fn keys(&mut self, keys: &[&str]) -> Result<(), String> {
            let q = self.questions[self.at].clone();
            match keys[0] {
                "Enter" => {
                    let marked = q.options.iter().zip(&self.marks).filter(|(_, m)| **m);
                    let mut all: Vec<String> = marked.map(|(o, _)| o.label.clone()).collect();
                    all.extend(self.writing.take());
                    self.next(all.join(", "));
                }
                "Left" => {
                    self.at -= 1;
                    self.marks = vec![false; self.questions[self.at].options.len()];
                }
                k => {
                    let i = k.parse::<usize>().unwrap() - 1;
                    if i == q.options.len() {
                        self.writing = Some(String::new());
                    } else if q.multi_select {
                        self.marks[i] = !self.marks[i];
                    } else {
                        self.next(q.options[i].label.clone());
                    }
                }
            }
            Ok(())
        }
        fn paste(&mut self, text: &str) -> Result<(), String> {
            self.writing.as_mut().ok_or("not writing")?.push_str(text);
            Ok(())
        }
        fn wait(&mut self) {}
    }

    #[test]
    fn options_and_text_are_typed_into_the_form() {
        let d = asked();
        let mut f = Fake::new(&d);
        answer(
            &mut f,
            &d,
            &[given(0, &["1", "3"], None), given(1, &["2"], None)],
        )
        .unwrap();
        assert_eq!(f.answers, ["Apple, Plum", "Large"]);

        let mut f = Fake::new(&d);
        answer(
            &mut f,
            &d,
            &[given(0, &["2"], None), given(1, &[], Some("medium\nish"))],
        )
        .unwrap();
        assert_eq!(f.answers, ["Pear", "medium ish"]);
    }

    #[test]
    fn a_form_begun_in_the_terminal_is_answered_from_the_start() {
        let d = asked();
        let mut f = Fake::new(&d);
        f.marks = vec![false, true, false];
        answer(
            &mut f,
            &d,
            &[given(0, &["1"], None), given(1, &["1"], None)],
        )
        .unwrap();
        assert_eq!(f.answers, ["Apple", "Small"]);
        let mut f = Fake::new(&d);
        f.next("Pear".into());
        answer(
            &mut f,
            &d,
            &[given(0, &["1"], None), given(1, &["1"], None)],
        )
        .unwrap();
        assert_eq!(f.answers, ["Apple", "Small"]);
    }

    #[test]
    fn nothing_is_typed_without_the_form_or_for_bad_answers() {
        let d = asked();
        let mut f = Fake::new(&d);
        f.done = true;
        let ok = [given(0, &["1"], None), given(1, &["1"], None)];
        assert!(answer(&mut f, &d, &ok).is_err());
        assert_eq!(f.answers, ["", ""]);
        let mut f = Fake::new(&d);
        assert!(answer(&mut f, &d, &ok[..1]).is_err());
        assert!(answer(&mut f, &d, &[given(0, &["7"], None), ok[1].clone()]).is_err());
        assert_eq!(f.at, 0);
    }
}
