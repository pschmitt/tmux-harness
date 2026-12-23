//! Embeds the built page (`web/dist`, or the directory in
//! `TMUX_HARNESS_WEB_DIST`, which the Nix package sets). Without a build of the
//! page the crate still compiles, so that Rust work needs no Node; the binary
//! then serves a note that says what is missing.

use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::{env, fs};

const MISSING: &str = "<!doctype html><title>tmux-harness</title><p>This build has no web page. \
Run <code>npm ci && npm run build</code> in <code>crates/tmux-harness-web/web</code> and build again.";

fn main() {
    println!("cargo::rerun-if-env-changed=TMUX_HARNESS_WEB_DIST");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let given = env::var_os("TMUX_HARNESS_WEB_DIST").map(PathBuf::from);
    let dist = given
        .clone()
        .unwrap_or_else(|| Path::new(&env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("web/dist"));
    println!("cargo::rerun-if-changed={}", dist.display());

    let mut files = Vec::new();
    if dist.join("index.html").is_file() {
        collect(&dist, &mut files);
        files.sort();
    } else {
        assert!(given.is_none(), "no index.html in {}", dist.display());
        println!("cargo::warning=no web/dist: the binary will have no web page");
        let page = out.join("index.html");
        fs::write(&page, MISSING).unwrap();
        files.push(page);
    }
    let root = if files.len() == 1 && files[0].starts_with(&out) {
        &out
    } else {
        &dist
    };

    let mut code = String::from("pub static ASSETS: &[(&str, &[u8])] = &[\n");
    for file in &files {
        let name = file.strip_prefix(root).unwrap().to_str().unwrap();
        let path = fs::canonicalize(file).unwrap();
        writeln!(
            code,
            "    ({:?}, include_bytes!({path:?})),",
            format!("/{name}")
        )
        .unwrap();
    }
    code.push_str("];\n");
    fs::write(out.join("assets.rs"), code).unwrap();
}

fn collect(dir: &Path, files: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            collect(&path, files);
        } else {
            files.push(path);
        }
    }
}
