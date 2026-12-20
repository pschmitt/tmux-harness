//! File completion for the composer's `@`
//! (`GET /v1/sessions/{id}/complete?kind=file`).
//!
//! The files of a working directory are listed once and kept: with
//! `git ls-files -co --exclude-standard` in a git repository (so `.gitignore`
//! is respected), else a bounded walk. The index is reused for every
//! keystroke; it is rebuilt when the repository's `index` file changed or
//! after [`MAX_AGE`] (new untracked files do not touch the index), and at most
//! one rebuild runs per directory at a time.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use serde::Serialize;

/// Age after which the index is rebuilt (untracked files are invisible to
/// the mtime of `.git/index`).
const MAX_AGE: Duration = Duration::from_secs(20);
/// Entries kept per directory; the rest is not offered.
const MAX_ENTRIES: usize = 200_000;
/// The bounded walk (no git): depth and entries.
const WALK_DEPTH: usize = 8;
const WALK_ENTRIES: usize = 30_000;
/// Directories the bounded walk never enters.
const WALK_SKIP: &[&str] = &[".git", "node_modules", "target", ".direnv", "__pycache__"];
const CACHE_DIRS: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct FileEntry {
    /// Relative to the working directory; directories end in `/`.
    pub path: String,
    pub dir: bool,
}

struct Index {
    /// Sorted; directories with their trailing `/`.
    entries: Vec<String>,
    built: Instant,
    /// `<gitdir>/index` and its mtime when git listed the files.
    git_index: Option<(PathBuf, Option<SystemTime>)>,
}

impl Index {
    fn stale(&self) -> bool {
        if self.built.elapsed() >= MAX_AGE {
            return true;
        }
        match &self.git_index {
            Some((path, then)) => fs::metadata(path).and_then(|m| m.modified()).ok() != *then,
            None => false,
        }
    }
}

type Slot = Arc<Mutex<Option<Arc<Index>>>>;

fn cache() -> &'static Mutex<HashMap<PathBuf, (Slot, Instant)>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, (Slot, Instant)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The entries of `cwd` that match `query`, best first.
pub fn complete(cwd: &Path, query: &str, limit: usize) -> Vec<FileEntry> {
    let index = index_for(cwd);
    search(&index.entries, query, limit)
}

fn index_for(cwd: &Path) -> Arc<Index> {
    let slot = {
        let mut guard = cache().lock().unwrap_or_else(|e| e.into_inner());
        if guard.len() >= CACHE_DIRS
            && !guard.contains_key(cwd)
            && let Some(oldest) = guard
                .iter()
                .min_by_key(|(_, (_, used))| *used)
                .map(|(k, _)| k.clone())
        {
            guard.remove(&oldest);
        }
        let entry = guard
            .entry(cwd.to_path_buf())
            .or_insert_with(|| (Slot::default(), Instant::now()));
        entry.1 = Instant::now();
        entry.0.clone()
    };
    // One builder at a time per directory; the others wait and reuse it.
    let mut held = slot.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(index) = held.as_ref()
        && !index.stale()
    {
        return index.clone();
    }
    let built = Arc::new(build(cwd));
    *held = Some(built.clone());
    built
}

fn build(cwd: &Path) -> Index {
    if let Some((files, git_index)) = git_files(cwd) {
        return Index {
            entries: with_directories(files),
            built: Instant::now(),
            git_index: Some(git_index),
        };
    }
    Index {
        entries: walk(cwd),
        built: Instant::now(),
        git_index: None,
    }
}

type GitIndexStamp = (PathBuf, Option<SystemTime>);

/// The tracked and untracked, not ignored files under `cwd`, relative to it.
fn git_files(cwd: &Path) -> Option<(Vec<String>, GitIndexStamp)> {
    let gitdir = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(["rev-parse", "--absolute-git-dir"])
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())?;
    let gitdir = PathBuf::from(String::from_utf8_lossy(&gitdir.stdout).trim());
    let out = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(["ls-files", "-co", "--exclude-standard", "-z", "--", "."])
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())?;
    let files = out
        .stdout
        .split(|&b| b == 0)
        .filter(|f| !f.is_empty())
        .take(MAX_ENTRIES)
        .map(|f| String::from_utf8_lossy(f).into_owned())
        // A path the working tree no longer has (deleted, still listed).
        .filter(|f| cwd.join(f).exists())
        .collect();
    let index = gitdir.join("index");
    let mtime = fs::metadata(&index).and_then(|m| m.modified()).ok();
    Some((files, (index, mtime)))
}

/// The files plus every directory above them, sorted.
fn with_directories(files: Vec<String>) -> Vec<String> {
    let mut all: BTreeSet<String> = BTreeSet::new();
    for file in files {
        let mut end = 0;
        while let Some(i) = file[end..].find('/') {
            end += i + 1;
            all.insert(file[..end].to_string());
        }
        all.insert(file);
    }
    all.into_iter().collect()
}

/// A bounded walk for a directory outside git: dotfiles are listed, the heavy
/// directories of [`WALK_SKIP`] are not entered.
fn walk(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![(root.to_path_buf(), String::new(), 0usize)];
    while let Some((dir, rel, depth)) = stack.pop() {
        let Ok(rd) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            if out.len() >= WALK_ENTRIES {
                break;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let Ok(ty) = entry.file_type() else {
                continue;
            };
            // A symlink to a directory counts as a file: no cycles.
            if ty.is_dir() {
                if WALK_SKIP.contains(&name.as_str()) {
                    continue;
                }
                let path = format!("{rel}{name}/");
                out.push(path.clone());
                if depth + 1 < WALK_DEPTH {
                    stack.push((entry.path(), path, depth + 1));
                }
            } else {
                out.push(format!("{rel}{name}"));
            }
        }
    }
    out.sort();
    out
}

/// Ranks the entries against `query`: a prefix of the path (inside the
/// directory the query names, direct children only) first, then a prefix of
/// the name, a substring, and last the letters in order.
fn search(entries: &[String], query: &str, limit: usize) -> Vec<FileEntry> {
    let q = query.trim_start_matches("./").to_lowercase();
    let mut hits: Vec<(u8, usize, &String)> = Vec::new();
    for entry in entries {
        let lower = entry.to_lowercase();
        let trimmed = lower.trim_end_matches('/');
        let name = trimmed.rsplit('/').next().unwrap_or(trimmed);
        let tier = if q.is_empty() {
            // Nothing typed: the top level.
            if trimmed.contains('/') {
                continue;
            }
            0
        } else if lower.starts_with(&q) {
            if lower == q && q.ends_with('/') {
                continue;
            }
            // Drilling down shows one level at a time.
            let rest = &lower[q.len()..];
            if q.ends_with('/') && rest.trim_end_matches('/').contains('/') {
                continue;
            }
            if q.contains('/') && rest.trim_end_matches('/').contains('/') {
                // A partial name inside a directory: its own level only.
                continue;
            }
            0
        } else if name.starts_with(&q) {
            1
        } else if lower.contains(&q) {
            2
        } else if subsequence(&lower, &q) {
            3
        } else {
            continue;
        };
        hits.push((tier, trimmed.matches('/').count(), entry));
    }
    // Shallow first, directories before files, then short; the entries are sorted already.
    if !q.is_empty() {
        hits.sort_by_key(|(tier, depth, e)| (*tier, *depth, !e.ends_with('/'), e.len()));
    }
    hits.into_iter()
        .take(limit)
        .map(|(_, _, e)| FileEntry {
            path: e.clone(),
            dir: e.ends_with('/'),
        })
        .collect()
}

fn subsequence(haystack: &str, needle: &str) -> bool {
    let mut it = haystack.chars();
    needle.chars().all(|c| it.any(|h| h == c))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    use tempfile::TempDir;

    fn touch(root: &Path, rel: &str) {
        let p = root.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, "x").unwrap();
    }

    fn paths(v: &[FileEntry]) -> Vec<&str> {
        v.iter().map(|e| e.path.as_str()).collect()
    }

    fn git(root: &Path, args: &[&str]) {
        let ok = Command::new("git")
            .arg("-C")
            .arg(root)
            .args(["-c", "user.email=t@t", "-c", "user.name=t"])
            .args(args)
            .stdout(Stdio::null())
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    }

    #[test]
    fn git_repo_respects_gitignore_and_lists_untracked() {
        let dir = TempDir::new().unwrap();
        let r = dir.path();
        git(r, &["init", "-q"]);
        touch(r, "src/main.rs");
        touch(r, "src/util/mod.rs");
        touch(r, "README.md");
        touch(r, "target/debug/junk");
        touch(r, ".gitignore");
        fs::write(r.join(".gitignore"), "target/\n").unwrap();
        git(r, &["add", "README.md", ".gitignore"]);
        let all = complete(r, "", 50);
        // Top level only, directories with a slash, ignored ones absent.
        assert_eq!(paths(&all), [".gitignore", "README.md", "src/"]);
        assert!(all.iter().find(|e| e.path == "src/").unwrap().dir);
        let src = complete(r, "src/", 50);
        assert_eq!(paths(&src), ["src/util/", "src/main.rs"]);
        // Untracked files are found; ignored ones are not.
        assert_eq!(paths(&complete(r, "main", 5))[0], "src/main.rs");
        assert!(complete(r, "junk", 5).is_empty());
    }

    #[test]
    fn a_new_untracked_file_shows_after_the_index_ages() {
        let dir = TempDir::new().unwrap();
        let r = dir.path();
        git(r, &["init", "-q"]);
        touch(r, "a.txt");
        assert_eq!(paths(&complete(r, "", 10)), ["a.txt"]);
        touch(r, "b.txt");
        // Cached: the new file is not seen yet...
        assert_eq!(paths(&complete(r, "", 10)), ["a.txt"]);
        // ...until the index is old enough (or git's index changes).
        git(r, &["add", "b.txt"]);
        assert_eq!(paths(&complete(r, "", 10)), ["a.txt", "b.txt"]);
    }

    #[test]
    fn without_git_a_bounded_walk_skips_heavy_directories() {
        let dir = TempDir::new().unwrap();
        let r = dir.path();
        touch(r, "docs/guide.md");
        touch(r, "node_modules/pkg/index.js");
        touch(r, ".hidden/file");
        let all = complete(r, "", 50);
        assert_eq!(paths(&all), [".hidden/", "docs/"]);
        assert_eq!(paths(&complete(r, "docs/", 50)), ["docs/guide.md"]);
        assert!(complete(r, "index.js", 5).is_empty());
        // Letters in order match anywhere.
        assert_eq!(paths(&complete(r, "dgm", 5)), ["docs/guide.md"]);
    }

    #[test]
    fn ranking_prefers_prefix_then_name_then_substring() {
        let e: Vec<String> = ["a/lib.rs", "lib/", "lib/x.rs", "liberty.txt", "zlib.c"]
            .map(String::from)
            .to_vec();
        let hits = search(&e, "lib", 10);
        assert_eq!(
            paths(&hits),
            ["lib/", "liberty.txt", "lib/x.rs", "a/lib.rs", "zlib.c"]
        );
        // A partial name inside a directory shows that level only.
        let e: Vec<String> = ["src/", "src/app/", "src/app/a.rs", "src/b.rs"]
            .map(String::from)
            .to_vec();
        assert_eq!(paths(&search(&e, "src/a", 10)), ["src/app/"]);
        assert_eq!(paths(&search(&e, "src/", 10)), ["src/app/", "src/b.rs"]);
        assert_eq!(search(&e, "", 1).len(), 1);
    }
}
