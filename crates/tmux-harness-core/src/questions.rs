//! Checking the answers a client gives to the structured questions of a
//! dialog (`{"action":"answers"}`), for the backends that build their own
//! reply from them (Codex app-server, OpenCode server). Claude's hook has its
//! own, label-based encoding in [`crate::permission`].

use crate::model::{Dialog, DialogQuestion, QuestionAnswer, QuestionOption};

/// What one answer chose.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Picked {
    /// Indices into the question's options, in option order, without
    /// duplicates.
    Options(Vec<usize>),
    /// Free text ("Other", or a question without options).
    Text(String),
}

/// What the dialog's questions allow beyond their options.
#[derive(Clone, Copy, Debug, Default)]
pub struct Rules {
    /// Free text is accepted on a question that has options.
    pub other: bool,
    /// The question may stay unanswered.
    pub optional: bool,
}

/// The answer to `q`, checked: options by key, or text, never both.
pub fn pick(q: &DialogQuestion, a: &QuestionAnswer, other: bool) -> Result<Picked, String> {
    let n = a.question;
    let text = a.text.as_deref().map(str::trim).unwrap_or_default();
    if !a.options.is_empty() && !text.is_empty() {
        return Err(format!("question {n}: options or text, not both"));
    }
    if !text.is_empty() {
        if !q.options.is_empty() && !other {
            return Err(format!("question {n} takes an option"));
        }
        return Ok(Picked::Text(text.to_string()));
    }
    if a.options.is_empty() {
        return Err(format!("question {n} has no answer"));
    }
    if !q.multi_select && a.options.len() > 1 {
        return Err(format!("question {n} takes one option"));
    }
    let mut chosen = vec![false; q.options.len()];
    for key in &a.options {
        match q.options.iter().position(|o| o.key == *key) {
            Some(i) => chosen[i] = true,
            None => return Err(format!("question {n}: no option {key}")),
        }
    }
    Ok(Picked::Options(
        (0..chosen.len()).filter(|&i| chosen[i]).collect(),
    ))
}

/// The answers to all `questions`: each answered at most once, every
/// question that is not optional answered. `None` marks an optional question
/// left unanswered.
pub fn pick_all(
    questions: &[DialogQuestion],
    given: &[QuestionAnswer],
    rules: &[Rules],
) -> Result<Vec<Option<Picked>>, String> {
    let mut out: Vec<Option<Picked>> = vec![None; questions.len()];
    let mut seen = vec![false; questions.len()];
    for a in given {
        let Some(q) = questions.get(a.question) else {
            return Err(format!("no question {}", a.question));
        };
        if std::mem::replace(&mut seen[a.question], true) {
            return Err(format!("question {} answered twice", a.question));
        }
        let other = rules.get(a.question).is_none_or(|r| r.other);
        out[a.question] = Some(pick(q, a, other)?);
    }
    for (i, picked) in out.iter().enumerate() {
        if picked.is_none() && !rules.get(i).is_some_and(|r| r.optional) {
            return Err(format!("question {i} has no answer"));
        }
    }
    Ok(out)
}

/// Gives a dialog read from the screen (numbered options) the one
/// single-select question its answer takes, for agents that offer no
/// structured channel (agy). Dialogs without numbered options stay as they are.
pub fn add_screen_question(dialog: &mut Dialog) {
    let numbered = dialog.numbered
        && dialog.options.len() >= 2
        && dialog
            .options
            .iter()
            .all(|o| matches!(o.key.as_bytes(), [b'1'..=b'9']));
    if !numbered || !dialog.questions.is_empty() {
        return;
    }
    dialog.questions = vec![DialogQuestion {
        header: dialog.title.clone(),
        question: dialog.question.clone(),
        multi_select: false,
        options: dialog
            .options
            .iter()
            .map(|o| QuestionOption {
                key: o.key.clone(),
                label: o.label.clone(),
                description: String::new(),
                recommended: false,
            })
            .collect(),
    }];
}

/// The response action that answers a dialog read from the screen, which has
/// one single-select question: the keys of the chosen option (`option:N`).
pub fn screen_action(dialog: &Dialog, given: &[QuestionAnswer]) -> Result<String, String> {
    if dialog.questions.len() != 1 {
        return Err("the dialog has no single question to answer".into());
    }
    let q = &dialog.questions[0];
    let picked = pick_all(&dialog.questions, given, &[Rules::default()])?;
    match picked.into_iter().next().flatten() {
        Some(Picked::Options(i)) => match q.options[i[0]].key.as_str() {
            key @ ("1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9") => {
                Ok(format!("option:{key}"))
            }
            key => Err(format!("option {key} cannot be typed")),
        },
        _ => Err("this question takes an option, not text".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::DialogOption;

    fn q(multi: bool, n: usize) -> DialogQuestion {
        DialogQuestion {
            header: None,
            question: "?".into(),
            multi_select: multi,
            options: (1..=n)
                .map(|i| QuestionOption {
                    key: i.to_string(),
                    label: format!("o{i}"),
                    description: String::new(),
                    recommended: false,
                })
                .collect(),
        }
    }

    fn a(question: usize, keys: &[&str], text: Option<&str>) -> QuestionAnswer {
        QuestionAnswer {
            question,
            options: keys.iter().map(|k| k.to_string()).collect(),
            text: text.map(str::to_string),
        }
    }

    #[test]
    fn picks_in_option_order() {
        assert_eq!(
            pick(&q(true, 3), &a(0, &["3", "1", "3"], None), true),
            Ok(Picked::Options(vec![0, 2]))
        );
        assert_eq!(
            pick(&q(false, 3), &a(0, &[], Some(" hi ")), true),
            Ok(Picked::Text("hi".into()))
        );
    }

    #[test]
    fn a_numbered_screen_dialog_becomes_a_question() {
        let opt = |key: &str, label: &str| DialogOption {
            key: key.into(),
            label: label.into(),
            selected: false,
        };
        let mut d = Dialog {
            question: "Allow this command?".into(),
            options: vec![opt("1", "Allow once"), opt("2", "Deny")],
            ..Default::default()
        };
        add_screen_question(&mut d);
        assert_eq!(d.questions.len(), 1);
        assert_eq!(d.questions[0].question, "Allow this command?");
        assert_eq!(d.questions[0].options[1].label, "Deny");
        assert_eq!(
            screen_action(&d, &[a(0, &["2"], None)]),
            Ok("option:2".into())
        );
        // A chooser without digits, or one option: left alone
        for mut d in [
            Dialog {
                numbered: false,
                options: vec![opt("1", "a"), opt("2", "b")],
                ..Default::default()
            },
            Dialog {
                options: vec![opt("1", "a")],
                ..Default::default()
            },
        ] {
            add_screen_question(&mut d);
            assert!(d.questions.is_empty());
        }
    }

    #[test]
    fn a_screen_dialog_is_answered_with_its_option_key() {
        let dialog = Dialog {
            questions: vec![q(false, 3)],
            ..Default::default()
        };
        assert_eq!(
            screen_action(&dialog, &[a(0, &["2"], None)]),
            Ok("option:2".into())
        );
        for bad in [
            a(0, &[], Some("free")),
            a(0, &["1", "2"], None),
            a(0, &["7"], None),
            a(1, &["1"], None),
        ] {
            assert!(screen_action(&dialog, &[bad]).is_err());
        }
        assert!(screen_action(&Dialog::default(), &[a(0, &["1"], None)]).is_err());
    }

    #[test]
    fn refuses_what_does_not_fit() {
        for (question, answer, other) in [
            (q(false, 2), a(0, &["1", "2"], None), true),
            (q(false, 2), a(0, &["3"], None), true),
            (q(false, 2), a(0, &["1"], Some("x")), true),
            (q(false, 2), a(0, &[], Some("x")), false),
            (q(false, 2), a(0, &[], None), true),
        ] {
            assert!(pick(&question, &answer, other).is_err(), "{answer:?}");
        }
    }

    #[test]
    fn all_questions_need_an_answer_unless_optional() {
        let qs = [q(false, 2), q(false, 0)];
        let rules = [
            Rules::default(),
            Rules {
                other: true,
                optional: true,
            },
        ];
        let one = [a(0, &["2"], None)];
        assert_eq!(
            pick_all(&qs, &one, &rules),
            Ok(vec![Some(Picked::Options(vec![1])), None])
        );
        assert!(pick_all(&qs, &one, &[Rules::default(), Rules::default()]).is_err());
        assert!(pick_all(&qs, &[a(0, &["1"], None), a(0, &["2"], None)], &rules).is_err());
        assert!(pick_all(&qs, &[a(5, &["1"], None)], &rules).is_err());
    }
}
