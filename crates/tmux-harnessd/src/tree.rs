//! The git state of a project that goes along when a conversation moves to
//! another host: the commits which that one lacks, and what is not committed.
//! The checkout over there is only fast-forwarded and only when nothing in it is
//! in the way. See "The project's git state" in `docs/design.md`.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs::{self, File};
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tmux_harness_core::resume::state_dir;
use tmux_harness_core::run::Tool;

use crate::arrival::Put;
use crate::transfer::{private_dirs, write};

const GIT: Duration = Duration::from_secs(60);
const PACK: Duration = Duration::from_secs(10 * 60);
/// More changed files than this are something else than work in progress.
const MANY: usize = 5000;
/// How many commits are named, for the other host to find its own among them.
const RECENT: &str = "5000";
/// How many branches are named, to leave out what they have.
const TIPS: &str = "--count=200";
/// How many states of a checkout are remembered.
const REMEMBERED: usize = 200;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Change {
    pub path: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub gone: bool,
}

/// What there is to take along.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Here {
    pub changes: Vec<Change>,
    pub bytes: u64,
    /// Changes in submodules and nested repositories, and unreadable files.
    pub stays: Vec<String>,
    /// Why nothing can go.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stuck: Option<String>,
    /// The commits before this one, the newest first.
    pub recent: Vec<String>,
    /// The states of the checkout, of any host, that are in this one.
    pub contains: Vec<String>,
}

/// How that goes with the checkout there.
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct There {
    /// Why it stays as it is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<&'static str>,
    /// It is behind.
    pub lacks: bool,
    /// Files there that git does not know, which stay.
    pub clashes: Vec<String>,
    /// Commits that are there.
    pub have: Vec<String>,
}

/// In the manifest of an archive.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tree {
    pub root: String,
    pub head: String,
    pub branch: Option<String>,
    /// By path.
    pub changes: Vec<Change>,
    pub contains: Vec<String>,
}

type Stat = (u64, i64, i64);

/// What is remembered of a checkout.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Record {
    root: String,
    contains: Vec<String>,
    /// As it was when a conversation last took it along.
    left: Option<Left>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Left {
    name: String,
    /// `None`: it was deleted.
    files: BTreeMap<String, Option<Stat>>,
}

/// What a move did to a checkout, noted before it is done.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Done {
    root: PathBuf,
    /// The clone of the same move.
    fresh: bool,
    was: String,
    was_on: Option<String>,
    pub head: String,
    put: Vec<Put>,
    gone: Vec<String>,
    folders: Vec<PathBuf>,
    /// What was replaced, with where it is unless it was deleted.
    aside: BTreeMap<String, Option<(PathBuf, Stat)>>,
    /// The index before, and where it is.
    index: Option<(PathBuf, PathBuf)>,
    record: Record,
}

// ---------------------------------------------------------------------------
// git

fn command(program: &str, limit: Duration) -> Tool {
    Tool::new(program, limit).max_output(256 << 20)
}

/// No hooks of the project, and nothing in its submodules.
const PLAIN: [&str; 7] = [
    "--no-optional-locks",
    "-c",
    "core.hooksPath=/dev/null",
    "-c",
    "submodule.recurse=false",
    "-c",
    "core.fsmonitor=false",
];

fn raw(root: &Path, args: &[&str]) -> Option<Vec<u8>> {
    command("git", GIT)
        .args(PLAIN)
        .arg_dir(root)
        .args(args)
        .run()
        .ok()?
        .complete()
}

fn git(root: &Path, args: &[&str]) -> Option<String> {
    let out = String::from_utf8(raw(root, args)?).ok()?;
    Some(out.trim_end().to_owned())
}

fn act(root: &Path, args: &[&str]) -> io::Result<()> {
    let what = || io::Error::other(format!("git {} failed", args[0]));
    raw(root, args).map(|_| ()).ok_or_else(what)
}

/// With a file as its input, and maybe one as its output.
fn piped(root: &Path, args: &str, from: &Path, to: Option<&Path>) -> Option<Vec<u8>> {
    let script = if to.is_some() {
        format!("exec git -C \"$1\" {args} < \"$2\" > \"$3\"")
    } else {
        format!("exec git -C \"$1\" {args} < \"$2\"")
    };
    command("sh", PACK)
        .args(["-c", &script, "sh"])
        .args([root, from])
        .args(to)
        .run()
        .ok()?
        .complete()
}

trait InDir {
    fn arg_dir(self, root: &Path) -> Self;
}

impl InDir for Tool {
    fn arg_dir(self, root: &Path) -> Self {
        self.args(["-C"]).args([root])
    }
}

#[derive(Debug, PartialEq)]
struct Entry {
    path: String,
    untracked: bool,
    /// A submodule, or a repository of its own within this one.
    nested: bool,
    unmerged: bool,
}

fn status(root: &Path) -> Option<Vec<Entry>> {
    let args = [
        "status",
        "--porcelain=v2",
        "-z",
        "--untracked-files=all",
        "--no-renames",
    ];
    Some(entries(&raw(root, &args)?))
}

fn entries(out: &[u8]) -> Vec<Entry> {
    let lines = out.split(|b| *b == 0).filter(|line| !line.is_empty());
    lines
        .filter_map(|line| {
            let line = String::from_utf8_lossy(line);
            // How many fields come before the path
            let fields = match line.as_bytes()[0] {
                b'1' => 8,
                b'u' => 10,
                b'?' => 1,
                _ => return None,
            };
            let path = line.splitn(fields + 1, ' ').nth(fields)?;
            let untracked = fields == 1;
            let sub = !untracked && line.split(' ').nth(2)?.starts_with('S');
            Some(Entry {
                nested: sub || path.ends_with('/'),
                untracked,
                unmerged: fields == 10,
                path: path.to_owned(),
            })
        })
        .collect()
}

/// A merge, a rebase or the like that has not ended.
fn is_stuck(root: &Path) -> bool {
    let marks = [
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "rebase-merge",
        "rebase-apply",
    ];
    marks
        .iter()
        .any(|m| git_path(root, m).is_none_or(|p| p.exists()))
}

fn git_path(root: &Path, name: &str) -> Option<PathBuf> {
    Some(root.join(git(root, &["rev-parse", "--git-path", name])?))
}

fn stat(path: &Path) -> Option<Stat> {
    let meta = fs::symlink_metadata(path).ok().filter(|m| !m.is_dir())?;
    Some((meta.len(), meta.mtime(), meta.mtime_nsec()))
}

fn harmless(path: &str) -> bool {
    let own = |c: Component| match c {
        Component::Normal(part) => !part.eq_ignore_ascii_case(".git"),
        _ => false,
    };
    !path.is_empty() && Path::new(path).components().all(own)
}

/// Its place, unless a link leads out of the project.
fn inside(root: &Path, path: &str) -> io::Result<PathBuf> {
    let mut at = root.to_path_buf();
    let whole = root.join(path);
    for part in Path::new(path).parent().into_iter().flat_map(Path::iter) {
        at.push(part);
        if at.is_symlink() {
            return Err(io::Error::other(format!("{} is a link", at.display())));
        }
    }
    Ok(whole)
}

// ---------------------------------------------------------------------------
// What is remembered

fn random() -> io::Result<String> {
    let mut bytes = [0u8; 8];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(format!("{:016x}", u64::from_le_bytes(bytes)))
}

impl Record {
    fn file(root: &str) -> PathBuf {
        let plain = |c: char| if c.is_ascii_alphanumeric() { c } else { '-' };
        let name: String = root.chars().map(plain).collect();
        let name = &name[name.len().saturating_sub(200)..];
        state_dir().join("trees").join(format!("{name}.json"))
    }

    fn load(root: &str) -> Self {
        let read = fs::read(Self::file(root)).ok();
        let read = read.and_then(|text| serde_json::from_slice::<Self>(&text).ok());
        read.filter(|r| r.root == root).unwrap_or_else(|| Self {
            root: root.to_owned(),
            ..Self::default()
        })
    }

    fn save(&self) -> io::Result<()> {
        let path = Self::file(&self.root);
        private_dirs(&state_dir().join("trees"))?;
        let new = path.with_extension("new");
        fs::write(&new, serde_json::to_vec(self)?)?;
        fs::rename(new, path)
    }

    /// Those files that are as they were when what comes back left.
    fn returning(&self, root: &Path, contains: &[String]) -> BTreeMap<String, Option<Stat>> {
        let left = self.left.as_ref().filter(|l| contains.contains(&l.name));
        let files = left.into_iter().flat_map(|l| &l.files);
        files
            .filter(|(path, was)| stat(&root.join(path)) == **was)
            .map(|(path, was)| (path.clone(), *was))
            .collect()
    }
}

// ---------------------------------------------------------------------------
// Leaving

pub fn here(root: &str) -> Option<Here> {
    let at = Path::new(root);
    let recent = git(at, &["rev-list", "-n", RECENT, "HEAD"])?;
    let mut it = Here {
        recent: recent.lines().map(str::to_owned).collect(),
        contains: Record::load(root).contains,
        ..Here::default()
    };
    let all = status(at)?;
    if all.iter().any(|e| e.unmerged) || is_stuck(at) {
        it.stuck = Some("a merge or rebase is under way here".into());
        return Some(it);
    }
    if all.len() > MANY {
        it.stuck = Some(format!(
            "{} files are changed, which is too many",
            all.len()
        ));
        return Some(it);
    }
    let mut changes = BTreeMap::new();
    for entry in all {
        let path = at.join(&entry.path);
        let meta = fs::symlink_metadata(&path).ok().filter(|m| !m.is_dir());
        let readable =
            |m: &fs::Metadata| m.is_symlink() || (m.is_file() && File::open(&path).is_ok());
        // A name that is not UTF-8 has lost something
        let lossy = entry.path.contains(char::REPLACEMENT_CHARACTER);
        if entry.nested
            || lossy
            || !harmless(&entry.path)
            || meta.as_ref().is_some_and(|m| !readable(m))
        {
            it.stays.push(entry.path);
            continue;
        }
        let bytes = meta.as_ref().map(fs::Metadata::len);
        if changes.insert(entry.path, meta.is_none()).is_none() {
            it.bytes += bytes.unwrap_or(0);
        }
    }
    let change = |(path, gone)| Change { path, gone };
    it.changes = changes.into_iter().map(change).collect();
    Some(it)
}

/// Those of `have` that are known here; of a clone, what its remote has.
fn known(root: &Path, have: &[String], clone: Option<&str>, dir: &Path) -> Option<Vec<String>> {
    if let Some(remote) = clone {
        let all = git(root, &["rev-parse", &format!("--remotes={remote}")])?;
        return Some(all.lines().map(str::to_owned).collect());
    }
    let hex = |sha: &&String| sha.chars().all(|c| c.is_ascii_hexdigit());
    let names: Vec<&str> = have.iter().filter(hex).map(String::as_str).collect();
    let list = dir.join("have");
    fs::write(&list, names.join("\n") + "\n").ok()?;
    let told = piped(root, "cat-file --batch-check", &list, None)?;
    let told = String::from_utf8(told).ok()?;
    let commits = told.lines().filter_map(|line| {
        let mut words = line.split(' ');
        let sha = words.next()?;
        (words.next() == Some("commit")).then(|| sha.to_owned())
    });
    Some(commits.collect())
}

/// The commits that the other host lacks, as a file in `dir`; `None` when it
/// has them all.
fn commits(
    root: &Path,
    head: &str,
    have: &[String],
    clone: Option<&str>,
    dir: &Path,
) -> io::Result<Option<PathBuf>> {
    let work = || -> Option<Option<PathBuf>> {
        let mut revs = format!("{head}\n");
        for sha in known(root, have, clone, dir)? {
            revs += &format!("^{sha}\n");
        }
        let list = dir.join("revs");
        fs::write(&list, revs).ok()?;
        if piped(root, "rev-list --count --stdin", &list, None)? == b"0\n" {
            return Some(None);
        }
        let pack = dir.join("commits");
        let how = "pack-objects -q --revs --thin --delta-base-offset --stdout";
        piped(root, how, &list, Some(&pack))?;
        Some(Some(pack))
    };
    work().ok_or_else(|| io::Error::other("its commits could not be packed up"))
}

/// Gets it ready to go: with `clone`, the remote it is cloned from there.
pub fn leave(
    root: &str,
    branch: Option<String>,
    have: &[String],
    clone: Option<&str>,
    dir: &Path,
) -> io::Result<(Tree, Option<PathBuf>)> {
    let at = Path::new(root);
    let gone = || io::Error::other("its git repository cannot be read");
    let it = here(root).ok_or_else(gone)?;
    if let Some(stuck) = it.stuck {
        return Err(io::Error::other(stuck));
    }
    let head = it.recent.first().cloned().ok_or_else(gone)?;
    let pack = commits(at, &head, have, clone, dir)?;
    let mut record = Record::load(root);
    let name = random()?;
    // Before they are read: one that changes from here on is not what left
    let files = it.changes.iter();
    let files = files.map(|c| (c.path.clone(), stat(&at.join(&c.path))));
    record.left = Some(Left {
        name: name.clone(),
        files: files.collect(),
    });
    record.save()?;
    let mut contains = it.contains;
    contains.push(name);
    let tree = Tree {
        root: root.to_owned(),
        head,
        branch,
        changes: it.changes,
        contains,
    };
    Ok((tree, pack))
}

// ---------------------------------------------------------------------------
// Arriving

impl Tree {
    /// Nothing in it leads out of the project.
    pub fn is_sound(&self) -> bool {
        let root = Path::new(&self.root);
        let plain = |c| matches!(c, Component::Normal(_) | Component::RootDir);
        root.is_absolute()
            && root.components().all(plain)
            && self.head.len() >= 40
            && self.head.chars().all(|c| c.is_ascii_hexdigit())
            && self.branch.as_ref().is_none_or(|b| !b.starts_with('-'))
            && self.changes.iter().all(|c| harmless(&c.path))
    }

    /// Whether `path` comes along with its contents.
    pub fn brings(&self, path: &str) -> bool {
        let found = self.changes.binary_search_by(|c| c.path.as_str().cmp(path));
        found.is_ok_and(|n| !self.changes[n].gone)
    }
}

struct Fit {
    lacks: bool,
    clashes: BTreeSet<String>,
    returning: BTreeMap<String, Option<Stat>>,
}

const NO_REPOSITORY: &str = "it is not a git repository";

fn is_root(at: &Path) -> bool {
    git(at, &["rev-parse", "--show-toplevel"]).is_some_and(|root| Path::new(&root) == at)
}

fn fit(
    root: &str,
    head: &str,
    branch: Option<&str>,
    changes: &[Change],
    contains: &[String],
    recent: &[String],
) -> Result<Fit, &'static str> {
    const UNREADABLE: &str = "it cannot be read";
    let at = Path::new(root);
    if !is_root(at) {
        return Err(NO_REPOSITORY);
    }
    let own = git(at, &["rev-parse", "-q", "--verify", "HEAD"]).ok_or("it has no commits")?;
    let all = status(at).ok_or(UNREADABLE)?;
    if all.iter().any(|e| e.unmerged) || is_stuck(at) {
        return Err("a merge or rebase is under way there");
    }
    let returning = Record::load(root).returning(at, contains);
    let mut others = all.iter().filter(|e| !e.untracked && !e.nested);
    if others.any(|e| !returning.contains_key(&e.path)) {
        return Err("it has changes of its own that are not committed");
    }
    let is_before = |a: &str, b: &str| git(at, &["merge-base", "--is-ancestor", a, b]).is_some();
    let lacks = own != head && (recent.contains(&own) || is_before(&own, head));
    if lacks {
        if git(at, &["symbolic-ref", "-q", "--short", "HEAD"]).as_deref() != branch {
            return Err("another branch is checked out there");
        }
    } else if own != head {
        if !is_before(head, &own) {
            return Err("it has commits that are not here");
        }
        let newer = raw(
            at,
            &["diff", "--name-only", "-z", "--no-renames", head, &own],
        );
        let newer = newer.ok_or(UNREADABLE)?;
        let newer: HashSet<&[u8]> = newer.split(|b| *b == 0).collect();
        if changes.iter().any(|c| newer.contains(c.path.as_bytes())) {
            return Err("newer commits there change the same files");
        }
    }
    let known = raw(at, &["ls-files", "-z"]).ok_or(UNREADABLE)?;
    let known: HashSet<&[u8]> = known.split(|b| *b == 0).collect();
    let clashes = changes.iter().filter(|c| {
        !c.gone
            && !known.contains(c.path.as_bytes())
            && !returning.contains_key(&c.path)
            && fs::symlink_metadata(at.join(&c.path)).is_ok()
    });
    Ok(Fit {
        lacks,
        clashes: clashes.map(|c| c.path.clone()).collect(),
        returning,
    })
}

/// What would become of it here.
pub fn there(root: &str, head: &str, branch: Option<&str>, it: &Here) -> There {
    match fit(root, head, branch, &it.changes, &it.contains, &it.recent) {
        Err(why) => There {
            why: Some(why),
            ..There::default()
        },
        Ok(fit) => {
            let at = Path::new(root);
            let tips = ["for-each-ref", TIPS, "--sort=-committerdate"];
            let what = ["--format=%(objectname)", "refs/heads", "refs/remotes"];
            let tips = git(at, &[&tips[..], &what].concat()).unwrap_or_default();
            let own = git(at, &["rev-parse", "HEAD"]);
            There {
                why: None,
                lacks: fit.lacks,
                clashes: fit.clashes.into_iter().collect(),
                have: own
                    .into_iter()
                    .chain(tips.lines().map(str::to_owned))
                    .collect(),
            }
        }
    }
}

/// Where the archive has its things.
pub struct Contents<'a> {
    /// The commits.
    pub pack: Option<&'a Path>,
    /// The files with their size and time.
    pub files: Vec<(String, u64, u64)>,
}

/// Makes the checkout what it was over there. `note` keeps what is about to be
/// done; `each` hands out the files.
pub fn arrive(
    tree: &Tree,
    contents: &Contents,
    fresh: bool,
    kept: &Path,
    note: &mut dyn FnMut(&Done) -> io::Result<()>,
    each: &mut dyn FnMut(Taker) -> io::Result<()>,
) -> io::Result<()> {
    let at = Path::new(&tree.root);
    let head = tree.head.as_str();
    let stays = |why| io::Error::other(format!("the project there stays as it is: {why}"));
    if !is_root(at) {
        return Err(stays(NO_REPOSITORY));
    }
    if let Some(pack) = contents.pack {
        // Nothing points to them yet, so this changes nothing
        piped(at, "index-pack --fix-thin --stdin", pack, None)
            .ok_or_else(|| io::Error::other("the commits do not fit the ones there"))?;
    }
    let whole = ["rev-list", "--objects", "--quiet", head, "--not", "--all"];
    raw(at, &whole).ok_or_else(|| io::Error::other("commits before these are missing there"))?;

    let branch = tree.branch.as_deref();
    let fit = if fresh {
        Fit {
            lacks: false,
            clashes: BTreeSet::new(),
            returning: BTreeMap::new(),
        }
    } else {
        fit(&tree.root, head, branch, &tree.changes, &tree.contains, &[]).map_err(stays)?
    };
    let was = git(at, &["rev-parse", "HEAD"]).unwrap_or_default();
    if fit.lacks {
        let args = [
            "diff",
            "--name-only",
            "-z",
            "--no-renames",
            "--diff-filter=A",
        ];
        let new = raw(at, &[&args[..], &[was.as_str(), head]].concat()).unwrap_or_default();
        for path in new.split(|b| *b == 0).filter(|p| !p.is_empty()) {
            let path = String::from_utf8_lossy(path);
            let there = fs::symlink_metadata(at.join(&*path)).is_ok_and(|m| !m.is_dir());
            if there && !fit.returning.contains_key(&*path) {
                return Err(io::Error::other(format!(
                    "the project there stays as it is: {path} is in the way"
                )));
            }
        }
    }

    let comes = |path: &str| !fit.clashes.contains(path);
    let record = Record::load(&tree.root);
    let mut done = Done {
        root: at.to_path_buf(),
        fresh,
        was_on: git(at, &["symbolic-ref", "-q", "--short", "HEAD"]),
        head: tree.head.clone(),
        was,
        record: record.clone(),
        ..Done::default()
    };
    let mut folders = BTreeSet::new();
    for (path, size, mtime) in contents.files.iter().filter(|f| comes(&f.0)) {
        let path = inside(at, path)?;
        let above = path.ancestors().skip(1);
        folders.extend(above.take_while(|d| !d.exists()).map(Path::to_path_buf));
        done.put.push(Put {
            path,
            size: *size,
            mtime: *mtime,
        });
    }
    done.folders = folders.into_iter().collect();
    let gone = tree.changes.iter().filter(|c| c.gone);
    done.gone = gone.map(|c| c.path.clone()).collect();
    note(&done)?;

    set_aside(at, &fit.returning, kept, &mut done, note)?;
    if fresh {
        match branch {
            Some(branch) => act(at, &["checkout", "-q", "-B", branch, head, "--"])?,
            None => act(at, &["checkout", "-q", "--detach", head, "--"])?,
        }
    } else if fit.lacks {
        act(at, &["reset", "-q", "--keep", head])?;
    }
    for path in &done.gone {
        let path = inside(at, path)?;
        if fs::remove_file(&path).is_ok() {
            // As git does; one that is not empty stays
            for dir in path.ancestors().skip(1).take_while(|d| *d != at) {
                if fs::remove_dir(dir).is_err() {
                    break;
                }
            }
        }
    }
    each(&mut |name, entry| {
        if !comes(name) {
            return Ok(());
        }
        let path = inside(at, name)?;
        fs::create_dir_all(path.parent().unwrap_or(at))?;
        match entry.link_name()? {
            Some(target) if entry.header().entry_type().is_symlink() => {
                let _ = fs::remove_file(&path);
                std::os::unix::fs::symlink(target, &path)
            }
            _ => write(&path, entry),
        }
    })?;

    let mut contains = record.contains;
    contains.retain(|name| !tree.contains.contains(name));
    contains.extend(tree.contains.iter().cloned());
    contains.drain(..contains.len().saturating_sub(REMEMBERED));
    let left = record.left.filter(|l| !tree.contains.contains(&l.name));
    let root = tree.root.clone();
    Record {
        root,
        contains,
        left,
    }
    .save()
}

/// Takes a file of the archive.
pub type Taker<'a> = &'a mut dyn FnMut(&str, &mut Entrance) -> io::Result<()>;
pub type Entrance<'a> = tar::Entry<'a, flate2::read::GzDecoder<io::BufReader<File>>>;

/// What the conversation left here when it went, and took along: it comes back
/// with it. A copy is kept.
fn set_aside(
    at: &Path,
    returning: &BTreeMap<String, Option<Stat>>,
    kept: &Path,
    done: &mut Done,
    note: &mut dyn FnMut(&Done) -> io::Result<()>,
) -> io::Result<()> {
    if returning.is_empty() {
        return Ok(());
    }
    private_dirs(kept)?;
    if let Some(index) = git_path(at, "index").filter(|i| i.is_file()) {
        let copy = kept.join("index");
        fs::copy(&index, &copy)?;
        done.index = Some((index, copy));
    }
    for (path, was) in returning {
        let was = match was {
            None => None,
            Some(stat) => {
                let copy = kept.join("files").join(path);
                private_dirs(copy.parent().unwrap_or(kept))?;
                duplicate(&at.join(path), &copy, *stat)?;
                Some((copy, *stat))
            }
        };
        done.aside.insert(path.clone(), was);
    }
    note(done)?;
    // Everything that is changed in it is what was just copied
    act(at, &["reset", "-q", "--hard", "HEAD"])?;
    let left = status(at).unwrap_or_default().into_iter();
    for entry in left.filter(|e| e.untracked && returning.contains_key(&e.path)) {
        fs::remove_file(at.join(entry.path))?;
    }
    Ok(())
}

fn duplicate(from: &Path, to: &Path, stat: Stat) -> io::Result<()> {
    let _ = fs::remove_file(to);
    if from.is_symlink() {
        return std::os::unix::fs::symlink(fs::read_link(from)?, to);
    }
    fs::copy(from, to)?;
    let seconds = u64::try_from(stat.1).unwrap_or(0);
    let nanos = u32::try_from(stat.2).unwrap_or(0);
    File::options()
        .append(true)
        .open(to)?
        .set_modified(UNIX_EPOCH + Duration::new(seconds, nanos))
}

fn is_put(put: &Put) -> bool {
    fs::symlink_metadata(&put.path).is_ok_and(|now| {
        now.is_symlink() || (now.len() == put.size && u64::try_from(now.mtime()) == Ok(put.mtime))
    })
}

impl Done {
    /// Whether nobody worked in it since.
    fn is_ours(&self) -> bool {
        let at = &self.root;
        let head = git(at, &["rev-parse", "HEAD"]);
        let on = git(at, &["symbolic-ref", "-q", "--short", "HEAD"]);
        let head = head.is_some_and(|h| h == self.was || h == self.head);
        if !head || is_stuck(at) || !(self.fresh || on == self.was_on) {
            return false;
        }
        let Some(all) = status(at) else { return false };
        let put: HashSet<&Path> = self.put.iter().map(|p| p.path.as_path()).collect();
        all.iter().filter(|e| !e.nested).all(|entry| {
            let path = at.join(&entry.path);
            let now = stat(&path);
            let before = self.aside.get(&entry.path);
            let as_before = before.is_some_and(|b| b.as_ref().map(|b| b.1) == now);
            let deleted = now.is_none() && self.gone.contains(&entry.path);
            // It may have been stopped halfway
            let is = as_before || deleted || self.put.iter().any(|p| p.path == path && is_put(p));
            is || (entry.untracked && !put.contains(path.as_path()))
        })
    }

    /// Puts the checkout back, unless somebody worked in it since.
    pub fn undo(&self) {
        if !self.is_ours() {
            tracing::warn!(root = %self.root.display(), "what a move brought stays, as it was worked with");
            return;
        }
        if let Err(error) = self.put_back() {
            tracing::warn!(%error, root = %self.root.display(), "a checkout could not be put back");
        }
    }

    fn put_back(&self) -> io::Result<()> {
        let at = &self.root;
        for put in &self.put {
            if is_put(put) {
                fs::remove_file(&put.path)?;
            }
            if let Some(name) = put.path.file_name() {
                let part = format!(".{}.part", name.to_string_lossy());
                let _ = fs::remove_file(put.path.with_file_name(part));
            }
        }
        let to = if self.fresh { "HEAD" } else { &self.was };
        act(at, &["reset", "-q", "--hard", to])?;
        for (path, was) in &self.aside {
            let path = at.join(path);
            match was {
                None => {
                    let _ = fs::remove_file(path);
                }
                Some((copy, stat)) => {
                    fs::create_dir_all(path.parent().unwrap_or(at))?;
                    duplicate(copy, &path, *stat)?;
                }
            }
        }
        if let Some((index, copy)) = &self.index {
            fs::copy(copy, index)?;
        }
        let mut folders = self.folders.clone();
        folders.sort_by_key(|f| std::cmp::Reverse(f.components().count()));
        for folder in folders {
            let _ = fs::remove_dir(folder);
        }
        self.record.save()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_status_is_read_with_any_name() {
        let out = b"1 .M N... 100644 100644 100644 a a b.txt\0? new one\0? own/repo/\x001 .M S.M. 160000 160000 160000 a a lib\0u UU N... 1 2 3 4 a b c two words\0";
        let all = entries(out);
        let names: Vec<_> = all.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(names, ["b.txt", "new one", "own/repo/", "lib", "two words"]);
        let nested: Vec<_> = all.iter().map(|e| e.nested).collect();
        assert_eq!(nested, [false, false, true, true, false]);
        assert!(all[1].untracked && !all[0].untracked && all[4].unmerged);
    }

    #[test]
    fn nothing_leads_out_of_the_project() {
        assert!(harmless("a/b.txt") && harmless(".github/x"));
        for bad in [
            "",
            "/etc/x",
            "../x",
            "a/../../x",
            ".git/config",
            "a/.GIT/hooks/x",
        ] {
            assert!(!harmless(bad), "{bad}");
        }
        let dir = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink("/tmp", dir.path().join("out")).unwrap();
        assert!(inside(dir.path(), "out/x").is_err());
        assert!(inside(dir.path(), "out").is_ok());
    }
}
