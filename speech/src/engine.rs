//! transcribe.cpp. Written for Parakeet, and good for each of its models that
//! gives words their times.

use std::path::PathBuf;

use transcribe_cpp::{
    Backend, Feature, Model, ModelOptions, RunOptions, SessionOptions, TimestampKind,
};

use crate::hearing::RATE;
use crate::{Ask, Engine, Heard, Recognizer, Word};

pub struct Parakeet {
    path: PathBuf,
    threads: u16,
    /// For those who name none.
    languages: Vec<String>,
    model: Option<Model>,
}

impl Parakeet {
    pub fn new(path: PathBuf, threads: u16, languages: Vec<String>) -> Result<Self, String> {
        // The library must not write down what it hears
        transcribe_cpp::disable_logging();
        transcribe_cpp::init_backends_default().map_err(|e| e.to_string())?;
        Ok(Self {
            path,
            threads,
            languages,
            model: None,
        })
    }
}

impl Engine for Parakeet {
    fn recognizer(&mut self, ask: &Ask) -> Result<Box<dyn Recognizer>, String> {
        let model = match &self.model {
            Some(model) => model.clone(),
            None => {
                let options = ModelOptions {
                    backend: Backend::Cpu,
                    ..Default::default()
                };
                let model = Model::load_with(&self.path, &options).map_err(|e| e.to_string())?;
                self.model.insert(model).clone()
            }
        };
        let options = SessionOptions {
            n_threads: i32::from(self.threads),
            ..Default::default()
        };
        let session = model.session_with(&options).map_err(|e| e.to_string())?;
        let known = model.capabilities().map_err(|e| e.to_string())?.languages;
        let asked = if ask.languages.is_empty() {
            &self.languages
        } else {
            &ask.languages
        };
        let language = match &asked[..] {
            // "de-DE" is "de" to a model
            [one] => one.split('-').next().map(str::to_lowercase),
            _ => None,
        };
        let vocabulary = if model.supports(Feature::Vocabulary) {
            ask.terms.clone()
        } else {
            Vec::new()
        };
        Ok(Box::new(Ear {
            session,
            options: RunOptions {
                timestamps: TimestampKind::Word,
                language: language.filter(|l| known.contains(l)),
                vocabulary,
                ..Default::default()
            },
        }))
    }

    fn unload(&mut self) {
        self.model = None;
    }
}

struct Ear {
    session: transcribe_cpp::Session,
    options: RunOptions,
}

impl Recognizer for Ear {
    fn hear(&mut self, audio: &[f32]) -> Result<Heard, String> {
        // Models refuse less than some tenths of a second
        let mut padded = Vec::new();
        let audio = if audio.len() < RATE {
            padded.extend_from_slice(audio);
            padded.resize(RATE, 0.0);
            &padded
        } else {
            audio
        };
        let heard = match self.session.run(audio, &self.options) {
            Ok(heard) => heard,
            Err(error) => return Err(error.kind_name()),
        };
        let at = |ms: i64| (ms.max(0) as usize) * RATE / 1000;
        let words = heard.words.into_iter().map(|w| Word {
            text: w.text,
            start: at(w.t0_ms),
            end: at(w.t1_ms),
        });
        Ok(Heard {
            words: words.collect(),
            text: heard.text,
        })
    }
}

/// An error's text could carry what was heard; its kind does not.
trait KindName {
    fn kind_name(&self) -> String;
}

impl KindName for transcribe_cpp::Error {
    fn kind_name(&self) -> String {
        format!("the engine failed ({:?})", self.kind())
    }
}
