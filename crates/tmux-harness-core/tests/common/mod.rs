//! Helpers shared by the golden tests: fixture discovery and golden-file comparison.
#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

pub fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

/// Scratch directory for the image store, below cargo's per-target test directory.
pub fn scratch_dir(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name)
}

pub fn update_golden() -> bool {
    std::env::var("UPDATE_GOLDEN").is_ok_and(|v| !v.is_empty() && v != "0")
}

/// All files with `extension` in `dir`, sorted, skipping `*.expected.json` goldens.
pub fn fixture_files(dir: &Path, extension: &str) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("cannot read fixture dir {}: {e}", dir.display()))
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == extension))
        .filter(|p| !p.to_string_lossy().ends_with(".expected.json"))
        .collect();
    files.sort();
    files
}

pub fn golden_path(fixture: &Path) -> PathBuf {
    fixture.with_extension("expected.json")
}

/// Compare `actual` with the golden file, or rewrite the golden when `UPDATE_GOLDEN=1`.
pub fn check_golden(golden: &Path, actual: &Value) -> Result<(), String> {
    let pretty = format!("{}\n", serde_json::to_string_pretty(actual).unwrap());
    if update_golden() {
        fs::write(golden, pretty).map_err(|e| format!("write {}: {e}", golden.display()))?;
        return Ok(());
    }
    let expected = fs::read_to_string(golden).map_err(|e| {
        format!(
            "missing golden {} ({e}); run with UPDATE_GOLDEN=1 to create it",
            golden.display()
        )
    })?;
    let expected_value: Value = serde_json::from_str(&expected)
        .map_err(|e| format!("golden {} is not valid JSON: {e}", golden.display()))?;
    if &expected_value == actual {
        return Ok(());
    }
    Err(format!(
        "{} differs from the parser output.\n--- expected\n{}\n--- actual\n{}\n(rerun with UPDATE_GOLDEN=1 if the change is intended)",
        golden.display(),
        expected.trim_end(),
        pretty.trim_end()
    ))
}

pub fn assert_no_failures(failures: Vec<String>) {
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}
