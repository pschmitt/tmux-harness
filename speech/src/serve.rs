//! The socket's side. See `docs/speech.md` for what goes over it.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::json;

use crate::hearing::{Hearing, News, RATE};
use crate::{Ask, Engine, Recognizer};

/// At the same time. They share the processor, so more would only wait.
const MOST: usize = 4;
/// The first line, with the terms.
const MAX_ASK: u64 = 64 << 10;
const TERMS: usize = 200;
const TERM: usize = 80;
/// Without a sound from the other side, which sends silence too.
const DEAD: Duration = Duration::from_secs(30);
/// Of audio over one connection.
const LONGEST: usize = RATE * 60 * 30;

/// Serves until nobody came for `idle`, then ends (`once`) or gives the model's memory back.
pub fn run<E: Engine>(
    listener: &UnixListener,
    engine: E,
    idle: Duration,
    once: bool,
) -> io::Result<()> {
    let engine = Arc::new(Mutex::new(engine));
    let open = Arc::new(AtomicUsize::new(0));
    listener.set_nonblocking(true)?;
    loop {
        if !wait(listener, idle)? {
            if open.load(SeqCst) > 0 {
                continue;
            }
            if once {
                return Ok(());
            }
            engine.lock().unwrap_or_else(|e| e.into_inner()).unload();
            wait(listener, Duration::MAX)?;
        }
        let stream = match listener.accept() {
            Ok((stream, _)) => stream,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
            // Such as one that hung up already, or no descriptors left
            Err(_) => {
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
        };
        stream.set_nonblocking(false)?;
        if open.fetch_add(1, SeqCst) >= MOST {
            open.fetch_sub(1, SeqCst);
            let _ = say(&stream, &json!({ "type": "error", "code": "busy" }));
            continue;
        }
        let (engine, open) = (engine.clone(), open.clone());
        std::thread::spawn(move || {
            // Also when it panics
            let _open = Open(open);
            if let Err(why) = talk(&stream, &engine) {
                let error = json!({ "type": "error", "code": "failed", "message": why });
                eprintln!("dictation ended: {why}");
                let _ = say(&stream, &error);
            }
        });
    }
}

struct Open(Arc<AtomicUsize>);

impl Drop for Open {
    fn drop(&mut self) {
        self.0.fetch_sub(1, SeqCst);
    }
}

/// Whether somebody came within `time`.
fn wait(listener: &UnixListener, time: Duration) -> io::Result<bool> {
    let mut poll = libc::pollfd {
        fd: listener.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    let ms = i32::try_from(time.as_millis()).unwrap_or(-1);
    // SAFETY: one valid pollfd.
    match unsafe { libc::poll(&mut poll, 1, ms) } {
        -1 => match io::Error::last_os_error() {
            e if e.kind() == io::ErrorKind::Interrupted => Ok(true),
            e => Err(e),
        },
        n => Ok(n > 0),
    }
}

fn say(mut stream: &UnixStream, what: &serde_json::Value) -> io::Result<()> {
    stream.write_all(format!("{what}\n").as_bytes())
}

/// One dictation. The error is why it ended, without a word of what was said.
fn talk<E: Engine>(stream: &UnixStream, engine: &Mutex<E>) -> Result<(), String> {
    let gone = |e: io::Error| format!("the connection: {}", e.kind());
    stream.set_read_timeout(Some(DEAD)).map_err(gone)?;
    stream.set_write_timeout(Some(DEAD)).map_err(gone)?;
    let mut from = BufReader::new(stream);
    let mut line = String::new();
    let read = (&mut from).take(MAX_ASK).read_line(&mut line);
    if read.map_err(gone)? == 0 {
        // Somebody only looked whether we are there
        return Ok(());
    }
    let mut ask: Ask = serde_json::from_str(&line).map_err(|_| "a first line that is no JSON")?;
    ask.terms
        .retain(|t| !t.trim().is_empty() && t.len() <= TERM);
    ask.terms.truncate(TERMS);
    say(stream, &json!({ "type": "ready" })).map_err(gone)?;

    // Audio waits in the socket meanwhile
    let recognizer = {
        let mut engine = engine.lock().unwrap_or_else(|e| e.into_inner());
        engine.recognizer(&ask)
    };
    listen(stream, from, recognizer?.as_mut())
}

fn listen(
    stream: &UnixStream,
    mut from: impl Read,
    recognizer: &mut dyn Recognizer,
) -> Result<(), String> {
    let gone = |e: io::Error| format!("the connection: {}", e.kind());
    let mut hearing = Hearing::default();
    let mut bytes = Vec::new();
    let mut buffer = vec![0; 64 << 10];
    let mut left = LONGEST * 2;
    loop {
        // A sample may come in two halves
        let room = (hearing.room() * 2 - bytes.len())
            .min(buffer.len())
            .min(left);
        let n = if room == 0 {
            0
        } else {
            from.read(&mut buffer[..room]).map_err(gone)?
        };
        left -= n;
        bytes.extend_from_slice(&buffer[..n]);
        let whole = bytes.len() / 2 * 2;
        let samples: Vec<f32> = bytes[..whole]
            .as_chunks()
            .0
            .iter()
            .map(|b| f32::from(i16::from_le_bytes(*b)) / 32768.0)
            .collect();
        bytes.drain(..whole);
        hearing.add(&samples);
        let over = n == 0;
        if !over && !hearing.due() {
            continue;
        }
        for news in hearing.look(recognizer, over)? {
            let news = match news {
                News::Partial(text) => json!({ "type": "partial", "text": text }),
                News::Final(text) => json!({ "type": "final", "text": text }),
            };
            say(stream, &news).map_err(gone)?;
        }
        if over {
            return say(stream, &json!({ "type": "end" })).map_err(gone);
        }
    }
}

/// Where there is no engine.
#[cfg(not(feature = "engine"))]
pub enum Nobody {}

#[cfg(not(feature = "engine"))]
impl Engine for Nobody {
    fn recognizer(&mut self, _: &Ask) -> Result<Box<dyn Recognizer>, String> {
        match *self {}
    }

    fn unload(&mut self) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Heard, Word};
    use std::net::Shutdown;
    use std::time::Instant;

    /// Says how much it heard, and what it was asked.
    struct Count(Vec<String>);

    impl Recognizer for Count {
        fn hear(&mut self, audio: &[f32]) -> Result<Heard, String> {
            if self.0 == ["fail"] {
                return Err("no".into());
            }
            let end = audio.iter().rposition(|s| *s != 0.0).unwrap_or(0);
            let text = format!("{}s {}", (end + 1) / RATE, self.0.join("+"));
            Ok(Heard {
                words: vec![Word {
                    text: text.clone(),
                    start: 0,
                    end,
                }],
                text,
            })
        }
    }

    #[derive(Clone, Default)]
    struct Fake(Arc<AtomicUsize>);

    impl Engine for Fake {
        fn recognizer(&mut self, ask: &Ask) -> Result<Box<dyn Recognizer>, String> {
            Ok(Box::new(Count(ask.terms.clone())))
        }

        fn unload(&mut self) {
            self.0.fetch_add(1, SeqCst);
        }
    }

    fn start(idle: Duration, once: bool) -> (tempfile::TempDir, Fake, std::thread::JoinHandle<()>) {
        let dir = tempfile::tempdir().unwrap();
        let listener = UnixListener::bind(dir.path().join("s")).unwrap();
        let fake = Fake::default();
        let engine = fake.clone();
        let runs = std::thread::spawn(move || run(&listener, engine, idle, once).unwrap());
        (dir, fake, runs)
    }

    fn lines(stream: &UnixStream) -> Vec<String> {
        BufReader::new(stream)
            .lines()
            .map_while(Result::ok)
            .collect()
    }

    fn pcm(value: i16, seconds: usize) -> Vec<u8> {
        value.to_le_bytes().repeat(seconds * RATE)
    }

    #[test]
    fn audio_goes_in_and_text_comes_out() {
        let (dir, ..) = start(Duration::from_secs(60), true);
        let mut stream = UnixStream::connect(dir.path().join("s")).unwrap();
        let long = "x".repeat(TERM + 1);
        writeln!(stream, r#"{{"terms":["tmux"," ","{long}","Nix"],"new":1}}"#).unwrap();
        // An odd piece first: samples are put together again
        let audio = [pcm(9000, 3), pcm(0, 2)].concat();
        stream.write_all(&audio[..1001]).unwrap();
        stream.write_all(&audio[1001..]).unwrap();
        stream.shutdown(Shutdown::Write).unwrap();
        let lines = lines(&stream);
        assert_eq!(lines[0], r#"{"type":"ready"}"#);
        assert!(lines[1].contains(r#""type":"partial""#), "{lines:?}");
        let finals: Vec<_> = lines.iter().filter(|l| l.contains("final")).collect();
        assert_eq!(finals, [r#"{"text":"3s tmux+Nix","type":"final"}"#]);
        assert_eq!(lines.last().unwrap(), r#"{"type":"end"}"#);
    }

    #[test]
    fn what_fails_is_said() {
        let (dir, ..) = start(Duration::from_secs(60), true);
        for (ask, audio, why) in [
            ("nonsense", vec![], "no JSON"),
            (r#"{"terms":["fail"]}"#, pcm(9000, 1), r#""message":"no""#),
        ] {
            let mut stream = UnixStream::connect(dir.path().join("s")).unwrap();
            writeln!(stream, "{ask}").unwrap();
            let _ = stream.write_all(&audio);
            let _ = stream.shutdown(Shutdown::Write);
            let last = lines(&stream).pop().unwrap();
            assert!(last.contains(why) && last.contains("error"), "{last}");
        }
    }

    #[test]
    fn only_some_at_a_time() {
        let (dir, ..) = start(Duration::from_secs(60), true);
        let open: Vec<_> = (0..MOST)
            .map(|_| {
                let mut stream = UnixStream::connect(dir.path().join("s")).unwrap();
                writeln!(stream, "{{}}").unwrap();
                let mut answer = String::new();
                BufReader::new(&stream).read_line(&mut answer).unwrap();
                stream
            })
            .collect();
        let path = dir.path().join("s");
        let more = || lines(&UnixStream::connect(&path).unwrap());
        assert_eq!(more(), [r#"{"code":"busy","type":"error"}"#]);
        drop(open);
        let start = Instant::now();
        loop {
            let mut stream = UnixStream::connect(&path).unwrap();
            let _ = writeln!(stream, "{{}}");
            let _ = stream.shutdown(Shutdown::Write);
            if lines(&stream).last().is_some_and(|l| l.contains("end")) {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(10));
        }
    }

    #[test]
    fn gives_its_memory_back_when_nobody_comes() {
        let short = Duration::from_millis(100);
        let (_dir, _, runs) = start(short, true);
        runs.join().unwrap();

        let (dir, fake, _) = start(short, false);
        let start = Instant::now();
        while fake.0.load(SeqCst) == 0 {
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(short);
        }
        // Still there
        let mut stream = UnixStream::connect(dir.path().join("s")).unwrap();
        writeln!(stream, "{{}}").unwrap();
        stream.shutdown(Shutdown::Write).unwrap();
        assert_eq!(lines(&stream).last().unwrap(), r#"{"type":"end"}"#);
    }
}
