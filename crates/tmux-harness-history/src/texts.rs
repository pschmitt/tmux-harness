//! What was said in the transcripts, as plain text in files of its own, so that a search does not
//! read all of them each time: most of a transcript is what tools printed. See "Searching the
//! messages" in `docs/design.md`.
//!
//! A file is written when a search needs it, and read on from where it ended when its transcript
//! has grown. Whatever else happened to the transcript makes it anew.

use std::{
    env,
    fs::{self, DirBuilder, File, OpenOptions},
    io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write},
    os::unix::fs::{DirBuilderExt, FileExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{Kind, Message, Needle, Role, excerpt, extract, may_contain_message, plain};

/// Counts up when `extract` or `plain` change what they give.
const VERSION: u64 = 1;
/// How much of the start and of the end of what was read is compared before reading on.
const COMPARED: u64 = 4096;
/// Less than this is not worth writing the file again, while the conversation goes on.
const WORTH_WRITING: u64 = 1024 * 1024;
const STILL_GOING: Duration = Duration::from_secs(5 * 60);
/// A transcript that keeps growing is read from its start this often: a change in the middle of
/// it does not show otherwise.
const TRUSTED_FOR: Duration = Duration::from_secs(24 * 60 * 60);
const SWEEP_EVERY: Duration = Duration::from_secs(10 * 60);

/// The directory of these texts.
#[derive(Debug, Default)]
pub struct Texts {
    /// Without one, each search reads the transcripts.
    dir: Option<PathBuf>,
    swept: Mutex<Option<Instant>>,
}

impl Texts {
    /// `~/.cache/tmux-harness/search`.
    pub fn in_cache() -> Self {
        let base = env::var_os("XDG_CACHE_HOME")
            .filter(|dir| !dir.is_empty())
            .map(PathBuf::from)
            .or_else(|| Some(PathBuf::from(env::var_os("HOME")?).join(".cache")));
        match base {
            Some(base) => Self::at(base.join("tmux-harness/search")),
            None => Self::default(),
        }
    }

    pub fn at(dir: PathBuf) -> Self {
        Self {
            dir: Some(dir),
            swept: Mutex::default(),
        }
    }

    /// Removes the texts of transcripts that are gone, from time to time.
    pub fn sweep(&self) {
        let Some(dir) = &self.dir else { return };
        let mut swept = self.swept.lock().unwrap_or_else(PoisonError::into_inner);
        if swept.is_some_and(|at| at.elapsed() < SWEEP_EVERY) {
            return;
        }
        *swept = Some(Instant::now());
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            let stale = if path.extension().is_some_and(|e| e == "txt") {
                let source = File::open(&path)
                    .ok()
                    .and_then(|file| Header::read(&mut BufReader::new(file)))
                    .map(|header| header.path);
                source.is_none_or(|source| {
                    fs::metadata(source).is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
                })
            } else {
                // Left by a process that ended while it wrote
                entry
                    .metadata()
                    .and_then(|m| m.modified())
                    .is_ok_and(|at| at.elapsed().is_ok_and(|age| age > SWEEP_EVERY))
            };
            if stale {
                let _ = fs::remove_file(path);
            }
        }
    }

    /// The latest message of the transcript that has the searched text.
    pub(crate) fn find(
        &self,
        kind: Kind,
        transcript: &Path,
        needle: &Needle,
        cancelled: &dyn Fn() -> bool,
    ) -> Option<Message> {
        let text = self.text(kind, transcript, cancelled)?;
        // One pass over everything first: few conversations have it
        if !needle.pattern.is_match(&text) {
            return None;
        }
        text.lines().rev().find_map(|line| {
            let (role, text) = match line.as_bytes().first()? {
                b'u' => (Role::User, &line[1..]),
                b'a' => (Role::Assistant, &line[1..]),
                _ => return None,
            };
            excerpt(role, text, &needle.pattern)
        })
    }

    /// A line for each message, the first letter being its role.
    fn text(&self, kind: Kind, transcript: &Path, cancelled: &dyn Fn() -> bool) -> Option<String> {
        let mut file = File::open(transcript).ok()?;
        let state = State::of(&file)?;
        let kept = self
            .file_of(transcript)
            .and_then(|path| read_kept(&path))
            .filter(|(header, _)| header.fits(kind, transcript, &state, &file));
        let known = kept.is_some();
        let (mut header, mut text) = kept.unwrap_or_else(|| {
            let header = Header {
                kind: kind.as_str().into(),
                path: transcript.to_string_lossy().into_owned(),
                state,
                read: 0,
                print: String::new(),
                made: now(),
            };
            (header, String::new())
        });

        let from = header.read;
        let mut rest = Vec::new();
        if from < state.size {
            file.seek(SeekFrom::Start(from)).ok()?;
            // Not beyond what `state` tells of
            let mut reader = BufReader::with_capacity(256 * 1024, file.take(state.size - from));
            let mut line = Vec::new();
            loop {
                if cancelled() {
                    return None;
                }
                line.clear();
                let length = reader.read_until(b'\n', &mut line).ok()?;
                if length == 0 {
                    break;
                }
                if line.last() != Some(&b'\n') {
                    // Half written, or without its end
                    rest = line;
                    break;
                }
                header.read += length as u64;
                add(&mut text, kind, &line);
            }
            file = reader.into_inner().into_inner();
        }

        let news = header.read - from;
        let quiet = state.quiet_for().is_none_or(|age| age > STILL_GOING);
        if !known || news >= WORTH_WRITING || (quiet && header.state != state) {
            header.state = state;
            if let Some(print) = print(&file, header.read) {
                header.print = print;
                // The next search tries again
                let _ = self.write(transcript, &header, &text);
            }
        }
        add(&mut text, kind, &rest);
        Some(text)
    }

    fn file_of(&self, transcript: &Path) -> Option<PathBuf> {
        let name = hex(&Sha256::digest(transcript.as_os_str().as_encoded_bytes())[..16]);
        Some(self.dir.as_ref()?.join(name).with_extension("txt"))
    }

    /// In place of the one before, whole: another process may read or write it as well.
    fn write(&self, transcript: &Path, header: &Header, text: &str) -> io::Result<()> {
        static COUNT: AtomicU64 = AtomicU64::new(0);
        let (Some(dir), Some(path)) = (&self.dir, self.file_of(transcript)) else {
            return Ok(());
        };
        DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let new = path.with_extension(format!("{}-{count}.new", std::process::id()));
        let written = (|| {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&new)?;
            file.write_all(header.line(text.len()).as_bytes())?;
            file.write_all(text.as_bytes())?;
            fs::rename(&new, &path)
        })();
        if written.is_err() {
            let _ = fs::remove_file(&new);
        }
        written
    }
}

fn add(text: &mut String, kind: Kind, raw: &[u8]) {
    if !may_contain_message(raw, kind) {
        return;
    }
    let Ok(record) = serde_json::from_slice(raw) else {
        return;
    };
    if let Some(message) = extract(kind, &record) {
        text.push(match message.role {
            Role::User => 'u',
            Role::Assistant => 'a',
        });
        // On one line
        text.push_str(&plain(&message.text));
        text.push('\n');
    }
}

/// What tells whether a transcript is the one that was read, and whether it changed.
#[derive(Clone, Copy, Debug, PartialEq)]
struct State {
    device: u64,
    inode: u64,
    size: u64,
    /// Nanoseconds. Unlike the time of modification, nobody can set it.
    changed: i64,
}

impl State {
    fn of(file: &File) -> Option<Self> {
        let of = file.metadata().ok()?;
        Some(Self {
            device: of.dev(),
            inode: of.ino(),
            size: of.size(),
            changed: of.ctime() * 1_000_000_000 + of.ctime_nsec(),
        })
    }

    fn quiet_for(&self) -> Option<Duration> {
        let changed = UNIX_EPOCH + Duration::from_nanos(self.changed.try_into().ok()?);
        changed.elapsed().ok()
    }
}

/// The first line of a text.
#[derive(Clone, Debug)]
struct Header {
    kind: String,
    path: String,
    state: State,
    /// The transcript up to here is in the text: the end of a line.
    read: u64,
    /// Of the start and the end of what was read.
    print: String,
    /// When the transcript was read from its start, in Unix seconds.
    made: u64,
}

impl Header {
    fn line(&self, length: usize) -> String {
        let header = json!({
            "v": VERSION, "kind": self.kind, "path": self.path,
            "device": self.state.device, "inode": self.state.inode,
            "size": self.state.size, "changed": self.state.changed,
            "read": self.read, "print": self.print, "made": self.made, "length": length,
        });
        format!("{header}\n")
    }

    fn read(from: &mut impl BufRead) -> Option<Self> {
        Self::parse(from).map(|(header, _)| header)
    }

    /// Also how long the text after it is.
    fn parse(from: &mut impl BufRead) -> Option<(Self, u64)> {
        let mut line = Vec::new();
        // A path is not longer than 4 KiB
        from.take(64 * 1024).read_until(b'\n', &mut line).ok()?;
        let of: Value = serde_json::from_slice(&line).ok()?;
        let header = Self {
            kind: of["kind"].as_str()?.into(),
            path: of["path"].as_str()?.into(),
            state: State {
                device: of["device"].as_u64()?,
                inode: of["inode"].as_u64()?,
                size: of["size"].as_u64()?,
                changed: of["changed"].as_i64()?,
            },
            read: of["read"].as_u64()?,
            print: of["print"].as_str()?.into(),
            made: of["made"].as_u64()?,
        };
        (of["v"] == VERSION).then_some((header, of["length"].as_u64()?))
    }

    /// Whether the text is what the transcript says up to `read`.
    fn fits(&self, kind: Kind, transcript: &Path, now_is: &State, file: &File) -> bool {
        if self.kind != kind.as_str() || self.path != transcript.to_string_lossy() {
            return false;
        }
        if self.state == *now_is {
            return true;
        }
        let same_file = (self.state.device, self.state.inode) == (now_is.device, now_is.inode);
        let age = now().checked_sub(self.made);
        same_file
            && now_is.size > self.state.size
            && age.is_some_and(|age| age < TRUSTED_FOR.as_secs())
            && print(file, self.read).is_some_and(|print| print == self.print)
    }
}

fn read_kept(path: &Path) -> Option<(Header, String)> {
    let mut file = BufReader::new(File::open(path).ok()?);
    let (header, length) = Header::parse(&mut file)?;
    let mut text = String::new();
    file.read_to_string(&mut text).ok()?;
    (text.len() as u64 == length).then_some((header, text))
}

/// Of the first and the last bytes of the first `length` ones.
fn print(file: &File, length: u64) -> Option<String> {
    let part = length.min(COMPARED);
    let mut bytes = vec![0; part as usize];
    let mut digest = Sha256::new();
    for at in [0, length - part] {
        file.read_exact_at(&mut bytes, at).ok()?;
        digest.update(&bytes);
    }
    Some(hex(&digest.finalize()[..16]))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    struct Place {
        root: tempfile::TempDir,
        texts: Texts,
    }

    fn line(role: &str, text: &str) -> String {
        format!(
            "{}\n",
            json!({"type": role, "message": {"content": [{"type": "text", "text": text}]}})
        )
    }

    impl Place {
        fn new() -> Self {
            let root = tempfile::tempdir().unwrap();
            let texts = Texts::at(root.path().join("cache/search"));
            Self { root, texts }
        }

        fn transcript(&self) -> PathBuf {
            self.root.path().join("a.jsonl")
        }

        fn append(&self, text: &str) {
            let mut file = OpenOptions::new()
                .append(true)
                .create(true)
                .open(self.transcript())
                .unwrap();
            file.write_all(text.as_bytes()).unwrap();
        }

        fn find(&self, query: &str) -> Option<String> {
            let needle = Needle::new(query).unwrap();
            let never = || false;
            self.texts
                .find(Kind::Claude, &self.transcript(), &needle, &never)
                .map(|message| message.text)
        }

        fn kept(&self) -> Option<(Header, String)> {
            read_kept(&self.texts.file_of(&self.transcript()).unwrap())
        }
    }

    #[test]
    fn only_what_was_said_is_kept_and_only_for_its_owner() {
        let place = Place::new();
        place.append(&line("user", "Bake  a\nCAKE"));
        place.append(&format!(
            "{}\n",
            json!({"type": "user", "message": {"content": [{"type": "tool_result", "content": "secret flour"}]}})
        ));
        place.append(&line("assistant", "The cake is baked"));
        assert_eq!(place.find("cake").unwrap(), "The cake is baked");
        assert_eq!(place.find("a cake").unwrap(), "Bake a CAKE");
        assert_eq!(place.find("flour"), None);
        // The letters of the roles are not part of it
        assert_eq!(place.find("uBake"), None);
        let (_, text) = place.kept().unwrap();
        assert_eq!(text, "uBake a CAKE\naThe cake is baked\n");
        let dir = place.texts.dir.as_ref().unwrap();
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(dir), 0o700);
        assert_eq!(
            mode(&place.texts.file_of(&place.transcript()).unwrap()),
            0o600
        );
        assert_eq!(fs::read_dir(dir).unwrap().count(), 1);
    }

    #[test]
    fn a_transcript_that_grew_is_read_on() {
        let place = Place::new();
        place.append(&line("user", "one"));
        assert!(place.find("one").is_some());
        // What is kept was read once: it is not looked at again
        let path = place.texts.file_of(&place.transcript()).unwrap();
        let (header, _) = place.kept().unwrap();
        fs::write(&path, format!("{}uoak\n", header.line(5))).unwrap();
        place.append(&line("user", "two"));
        assert!(place.find("oak").is_some());
        assert!(place.find("two").is_some());
        // Little news of a conversation that goes on is not written each time
        assert_eq!(place.kept().unwrap().1, "uoak\n");
        place.append(&line("user", &"long ".repeat(300_000)));
        assert!(place.find("long").is_some());
        let (header, text) = place.kept().unwrap();
        assert!(text.starts_with("uoak\nutwo\nulong long"));
        assert_eq!(header.read, fs::metadata(place.transcript()).unwrap().len());
        assert!(place.find("oak").is_some());
    }

    #[test]
    fn a_half_written_line_counts_when_it_is_whole() {
        let place = Place::new();
        place.append(&line("user", "one"));
        let all = line("assistant", "two");
        place.append(&all[..20]);
        assert_eq!(place.find("two"), None);
        assert_eq!(place.kept().unwrap().1, "uone\n");
        // Whole, but its end is not there yet
        place.append(all[20..].trim_end());
        assert_eq!(place.find("two").unwrap(), "two");
        place.append("\n");
        place.append(&line("user", "three"));
        assert_eq!(place.find("two").unwrap(), "two");
        assert_eq!(place.find("three").unwrap(), "three");
    }

    #[test]
    fn what_was_removed_from_a_transcript_is_gone_here_too() {
        let place = Place::new();
        let path = place.transcript();
        let start = line("user", "start");
        let whole = format!("{start}{}{}", line("user", "password"), line("user", "end"));

        // Cut off, and grown past its old length again
        place.append(&whole);
        assert!(place.find("password").is_some());
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(start.len() as u64)
            .unwrap();
        assert_eq!(place.find("password"), None);
        assert_eq!(place.kept().unwrap().1, "ustart\n");
        fs::write(&path, &whole).unwrap();
        assert!(place.find("password").is_some());
        fs::write(&path, format!("{start}{}", line("user", "other").repeat(9))).unwrap();
        assert_eq!(place.find("password"), None);
        assert!(!place.kept().unwrap().1.contains("password"));

        // Another file in its place, as `sed -i` leaves it, and longer
        fs::write(&path, &whole).unwrap();
        assert!(place.find("password").is_some());
        let new = place.root.path().join("new");
        fs::write(&new, whole.replace("password", "************ removed")).unwrap();
        fs::rename(&new, &path).unwrap();
        assert_eq!(place.find("password"), None);
        assert!(!place.kept().unwrap().1.contains("password"));

        // Written over in place, as long as before, and with its old date
        fs::write(&path, &whole).unwrap();
        assert!(place.find("password").is_some());
        let file = File::options().write(true).open(&path).unwrap();
        let date = file.metadata().unwrap().modified().unwrap();
        let at = whole.find("password").unwrap() as u64;
        // The clock of a file system stands still for some milliseconds
        std::thread::sleep(Duration::from_millis(30));
        file.write_all_at(b"********", at).unwrap();
        file.set_modified(date).unwrap();
        assert_eq!(place.find("password"), None);
        assert!(!place.kept().unwrap().1.contains("password"));
    }

    #[test]
    fn a_change_in_the_middle_of_one_that_grows_shows_after_a_day() {
        let place = Place::new();
        let long = line("user", &"x".repeat(9000));
        let whole = format!("{long}{}{long}", line("user", "password"));
        place.append(&whole);
        assert!(place.find("password").is_some());
        let file = File::options()
            .write(true)
            .open(place.transcript())
            .unwrap();
        file.write_all_at(b"********", whole.find("password").unwrap() as u64)
            .unwrap();
        place.append(&line("user", "more"));
        let (mut header, text) = place.kept().unwrap();
        header.made -= TRUSTED_FOR.as_secs();
        place
            .texts
            .write(&place.transcript(), &header, &text)
            .unwrap();
        assert_eq!(place.find("password"), None);
        assert!(!place.kept().unwrap().1.contains("password"));
    }

    #[test]
    fn a_broken_text_is_made_again() {
        let place = Place::new();
        place.append(&line("user", "one"));
        assert!(place.find("one").is_some());
        let path = place.texts.file_of(&place.transcript()).unwrap();
        let good = fs::read(&path).unwrap();
        let text = place.kept().unwrap().1;
        let newer = String::from_utf8(good.clone())
            .unwrap()
            .replace("\"v\":1", "\"v\":0");
        for bad in [
            &good[..good.len() - 2],
            &good[..9],
            b"",
            b"\xff\xfe\n",
            newer.as_bytes(),
        ] {
            fs::write(&path, bad).unwrap();
            assert!(place.find("one").is_some());
            // Not the whole file: it says when it was made
            assert_eq!(place.kept().unwrap().1, text);
        }
    }

    #[test]
    fn texts_of_deleted_transcripts_go() {
        let place = Place::new();
        place.append(&line("user", "one"));
        assert!(place.find("one").is_some());
        let dir = place.texts.dir.clone().unwrap();
        fs::write(dir.join("junk.txt"), "junk").unwrap();
        place.texts.sweep();
        assert!(place.kept().is_some());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_file(place.transcript()).unwrap();
        assert_eq!(place.find("one"), None);
        // Not each time
        place.texts.sweep();
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        Texts::at(dir.clone()).sweep();
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
    }

    #[test]
    fn several_write_at_once() {
        let place = Place::new();
        for i in 0..200 {
            place.append(&line("user", &format!("message {i} {}", "x".repeat(5000))));
        }
        let dir = place.texts.dir.clone().unwrap();
        std::thread::scope(|scope| {
            for _ in 0..6 {
                scope.spawn(|| {
                    // As another process has it
                    let texts = Texts::at(dir.clone());
                    let needle = Needle::new("message 199").unwrap();
                    for _ in 0..20 {
                        let found =
                            texts.find(Kind::Claude, &place.transcript(), &needle, &|| false);
                        assert!(found.is_some());
                        let _ = fs::remove_file(texts.file_of(&place.transcript()).unwrap());
                    }
                });
            }
        });
        assert!(place.find("message 7 ").is_some());
        assert_eq!(place.kept().unwrap().1.lines().count(), 200);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
    }

    #[test]
    fn it_works_without_a_directory_and_stops_when_told() {
        let mut place = Place::new();
        place.append(&line("user", "one"));
        let needle = Needle::new("one").unwrap();
        assert!(
            place
                .texts
                .find(Kind::Claude, &place.transcript(), &needle, &|| true)
                .is_none()
        );
        assert!(place.kept().is_none(), "what was read in part is not kept");
        place.texts = Texts::default();
        assert!(place.find("one").is_some());
        // Or where it cannot be made
        fs::write(place.root.path().join("file"), "").unwrap();
        place.texts = Texts::at(place.root.path().join("file/search"));
        assert!(place.find("one").is_some());
    }
}
