//! What is said while it is said. The recognizer only takes finished audio, so
//! the sentence that is being spoken is recognized again and again as it
//! grows. A pause closes it, or the next one: then its words are final and its
//! audio is dropped.

use crate::{Heard, Recognizer};

/// Samples a second, of one channel.
pub const RATE: usize = 16_000;
/// New audio that is worth another look.
const STEP: usize = RATE * 6 / 10;
/// A silence this long after the last word ends a sentence.
const PAUSE: usize = RATE * 9 / 10;
/// The recognizer's work grows with the audio, and so does how long the last
/// words take to show.
const LONGEST: usize = RATE * 20;
/// Nothing is cut in what was said last: its words may still change.
const FRESH: usize = RATE * 2;
/// How loudness is measured: over a twentieth of a second.
const PART: usize = RATE / 20;
/// Between two sentences it is quieter than this part of the whole.
const CALM: f32 = 0.25;
/// Of a silence, so that a word's beginning is not lost with it.
const BEFORE: usize = RATE / 2;
/// Silence is not recognized: that would be work for nothing, and models make up
/// words for it.
const FAINT: f32 = 0.002;

#[derive(Debug, PartialEq)]
pub enum News {
    /// The sentence so far; replaces what was said of it before.
    Partial(String),
    /// The sentence is over.
    Final(String),
}

#[derive(Default)]
pub struct Hearing {
    /// Of the sentence that is not over.
    audio: Vec<f32>,
    /// How much of it was recognized.
    seen: usize,
    /// To wait for before the next look: more after a slow one.
    wait: usize,
    partial: String,
}

impl Hearing {
    /// How much more audio is taken before the next look.
    pub fn room(&self) -> usize {
        (LONGEST + STEP).saturating_sub(self.audio.len())
    }

    pub fn add(&mut self, audio: &[f32]) {
        self.audio.extend_from_slice(audio);
    }

    /// Whether there is enough new audio for a look.
    pub fn due(&self) -> bool {
        self.audio.len() - self.seen >= self.wait.max(STEP) || self.room() == 0
    }

    /// Recognizes what there is. `over`: nothing more comes.
    pub fn look(
        &mut self,
        recognizer: &mut dyn Recognizer,
        over: bool,
    ) -> Result<Vec<News>, String> {
        if self.partial.is_empty() && faint(&self.audio) {
            self.forget();
            return Ok(Vec::new());
        }
        let start = std::time::Instant::now();
        let heard = recognizer.hear(&self.audio)?;
        // At most a third of the time goes into looks, however slow the machine
        self.wait = (start.elapsed().as_secs_f32() * 2.0 * RATE as f32) as usize;
        self.seen = self.audio.len();

        let text = heard.text.trim().to_string();
        let Some(end) = heard
            .words
            .last()
            .map(|w| w.end)
            .filter(|_| !text.is_empty())
        else {
            let gone = !std::mem::take(&mut self.partial).is_empty();
            self.forget();
            // What was shown was no speech after all
            return Ok(if gone {
                vec![News::Partial(String::new())]
            } else {
                Vec::new()
            });
        };
        if over || self.audio.len() >= end + PAUSE {
            self.partial.clear();
            self.forget();
            if over {
                // The rest was spoken, too
                self.audio.clear();
                self.seen = 0;
            }
            return Ok(vec![News::Final(text)]);
        }
        let mut news = Vec::new();
        let mut rest = text;
        let long = self.audio.len() >= LONGEST;
        let split =
            full_stop(&heard, &self.audio).or_else(|| long.then(|| cut(&heard, &self.audio)));
        if let Some((words, at)) = split {
            let join = |words: &[crate::Word]| {
                let words: Vec<&str> = words.iter().map(|w| w.text.trim()).collect();
                words.join(" ")
            };
            news.push(News::Final(join(&heard.words[..words])));
            rest = join(&heard.words[words..]);
            self.audio.drain(..at);
            self.seen = self.audio.len();
            self.partial.clear();
        }
        if rest != self.partial {
            self.partial.clone_from(&rest);
            news.push(News::Partial(rest));
        }
        Ok(news)
    }

    fn forget(&mut self) {
        self.audio.drain(..self.audio.len().saturating_sub(BEFORE));
        self.seen = self.audio.len();
    }
}

/// Behind the last sentence that another one follows already: how many words go,
/// and how much audio.
fn full_stop(heard: &Heard, audio: &[f32]) -> Option<(usize, usize)> {
    let calm = loudness(audio) * CALM;
    breaks(heard, audio)
        .filter(|(at, ..)| {
            let word = heard.words[at - 1].text.trim_end();
            word.ends_with(['.', '?', '!'])
        })
        .rfind(|(.., loud)| *loud < calm)
        .map(|(at, place, _)| (at, place))
}

/// Where to cut a sentence that does not end: where it is quietest between two
/// words, or before all that is fresh.
fn cut(heard: &Heard, audio: &[f32]) -> (usize, usize) {
    breaks(heard, audio)
        .min_by(|a, b| a.2.total_cmp(&b.2))
        .map_or((heard.words.len(), audio.len()), |(at, place, _)| {
            (at, place)
        })
}

/// Between two words, but not in what is fresh: how many words are before it, the
/// quietest place there, and how loud that is. The times of the words alone do
/// not tell: to a model, one may last until the next begins.
fn breaks(heard: &Heard, audio: &[f32]) -> impl DoubleEndedIterator<Item = (usize, usize, f32)> {
    let settled = audio.len().saturating_sub(FRESH);
    let pairs = heard.words.windows(2).enumerate();
    pairs
        .filter(move |(_, pair)| pair[1].start <= settled)
        .map(|(at, pair)| {
            // From the middle of the word, but no longer than a pause may be
            let from = usize::midpoint(pair[0].start, pair[1].start);
            let from = from.max(pair[1].start.saturating_sub(PAUSE));
            let places = (from..=pair[1].start).step_by(PART / 5);
            let (place, loud) = places
                .map(|at| (at + PART / 2, loudness(&audio[at..at + PART])))
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .unwrap_or((pair[1].start, f32::MAX));
            (at + 1, place, loud)
        })
}

/// Full scale is 1.
fn loudness(audio: &[f32]) -> f32 {
    let power: f32 = audio.iter().map(|s| s * s).sum();
    (power / audio.len().max(1) as f32).sqrt()
}

fn faint(audio: &[f32]) -> bool {
    audio.chunks(PART).all(|part| loudness(part) < FAINT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Word;

    /// "Hears" a word wherever it is loud: its loudness says which.
    pub struct Parrot(pub Vec<usize>);

    impl Recognizer for Parrot {
        fn hear(&mut self, audio: &[f32]) -> Result<Heard, String> {
            self.0.push(audio.len());
            let mut words: Vec<Word> = Vec::new();
            let mut before = 0.0;
            for (at, &level) in audio.iter().enumerate() {
                if level > 0.0 && level != before {
                    let level = (level * 10.0).round();
                    // The ninth ends a sentence
                    let stop = if level == 9.0 { "." } else { "" };
                    words.push(Word {
                        text: format!("w{level}{stop}"),
                        start: at,
                        end: at,
                    });
                }
                if level > 0.0 {
                    words.last_mut().unwrap().end = at + 1;
                }
                before = level;
            }
            // As Parakeet does: a word lasts until the next one
            for at in 1..words.len() {
                words[at - 1].end = words[at].start;
            }
            let texts: Vec<&str> = words.iter().map(|w| w.text.as_str()).collect();
            Ok(Heard {
                text: texts.join(" "),
                words,
            })
        }
    }

    fn tone(word: u8, seconds: f32) -> Vec<f32> {
        vec![f32::from(word) / 10.0; (seconds * RATE as f32) as usize]
    }

    /// Feeds it a tenth of a second at a time.
    fn say(hearing: &mut Hearing, parrot: &mut Parrot, audio: &[f32]) -> Vec<News> {
        let mut news = Vec::new();
        for part in audio.chunks(RATE / 10) {
            hearing.add(part);
            if hearing.due() {
                news.extend(hearing.look(parrot, false).unwrap());
            }
        }
        news
    }

    #[test]
    fn a_pause_ends_a_sentence() {
        let (mut hearing, mut parrot) = (Hearing::default(), Parrot(Vec::new()));
        let audio = [tone(1, 1.0), tone(2, 1.0), tone(0, 2.0), tone(3, 1.0)].concat();
        let news = say(&mut hearing, &mut parrot, &audio);
        let ends = |n: &&News| matches!(n, News::Final(_));
        assert_eq!(news.first(), Some(&News::Partial("w1".into())));
        assert_eq!(
            news.iter().filter(ends).collect::<Vec<_>>(),
            [&News::Final("w1 w2".into())]
        );
        assert_eq!(
            hearing.look(&mut parrot, true).unwrap(),
            [News::Final("w3".into())]
        );
        // Nothing is said twice
        assert_eq!(hearing.look(&mut parrot, true).unwrap(), []);
    }

    #[test]
    fn the_next_sentence_ends_one() {
        let (mut hearing, mut parrot) = (Hearing::default(), Parrot(Vec::new()));
        let audio = [
            tone(1, 1.0),
            tone(9, 0.5),
            tone(0, 0.4),
            tone(2, 1.0),
            tone(3, 1.4),
        ]
        .concat();
        let news = say(&mut hearing, &mut parrot, &audio);
        let at = news.iter().position(|n| *n == News::Final("w1 w9.".into()));
        let after = &news[at.unwrap() + 1..];
        assert_eq!(after.first(), Some(&News::Partial("w2 w3".into())));
        assert_eq!(
            hearing.look(&mut parrot, true).unwrap(),
            [News::Final("w2 w3".into())]
        );
    }

    #[test]
    fn silence_costs_nothing() {
        let (mut hearing, mut parrot) = (Hearing::default(), Parrot(Vec::new()));
        assert_eq!(say(&mut hearing, &mut parrot, &tone(0, 60.0)), []);
        assert_eq!(parrot.0, [] as [usize; 0]);
        assert!(hearing.audio.len() <= BEFORE + STEP);
    }

    #[test]
    fn who_does_not_pause_is_cut_between_words() {
        let (mut hearing, mut parrot) = (Hearing::default(), Parrot(Vec::new()));
        let mut audio = Vec::new();
        let mut said = Vec::new();
        for n in 0..60 {
            let word = 1 + n % 7;
            audio.extend([tone(word, 0.8), tone(0, 0.2)].concat());
            said.push(format!("w{word}"));
        }
        let mut news = say(&mut hearing, &mut parrot, &audio);
        news.extend(hearing.look(&mut parrot, true).unwrap());
        let finals: Vec<&str> = news
            .iter()
            .filter_map(|n| match n {
                News::Final(text) => Some(text.as_str()),
                News::Partial(_) => None,
            })
            .collect();
        assert!(finals.len() >= 3, "{finals:?}");
        assert_eq!(finals.join(" "), said.join(" "));
        assert!(
            parrot.0.iter().all(|&n| n <= LONGEST + STEP),
            "{:?}",
            parrot.0
        );
    }
}
