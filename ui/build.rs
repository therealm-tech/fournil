//! Embeds the web UI's built assets, `web/dist`, in the crate when they exist.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::{env, fs};

/// Set by `task build`, so that a release never ships without its UI.
const REQUIRE_WEB: &str = "FOURNIL_UI_REQUIRE_WEB";

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-env-changed={REQUIRE_WEB}");
    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("set by cargo"));
    let dist = manifest.join("web").join("dist");

    let mut files = Vec::new();
    if dist.is_dir() {
        println!("cargo::rerun-if-changed={}", dist.display());
        collect(&dist, &mut files);
        files.sort();
    } else {
        assert!(
            env::var_os(REQUIRE_WEB).is_none_or(|value| value.is_empty()),
            "{REQUIRE_WEB} is set but {} does not exist: build the web UI first",
            dist.display(),
        );
        // A path that does not exist would rerun this script, and rebuild the crate, on every
        // build: watch the directory `web/dist` appears in instead.
        println!("cargo::rerun-if-changed={}", manifest.join("web").display());
    }

    let mut table = String::from("static ASSETS: &[Asset] = &[\n");
    for file in &files {
        let served = file.strip_prefix(&dist).expect("collected under dist");
        let path = served
            .components()
            .map(|part| part.as_os_str().to_str().expect("UTF-8 asset name"))
            .fold(String::new(), |path, part| path + "/" + part);
        writeln!(
            table,
            "    Asset {{ path: {path:?}, content_type: {:?}, body: include_bytes!({:?}) }},",
            content_type(file),
            file.display(),
        )
        .expect("writing to a String");
    }
    table.push_str("];\n");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("set by cargo"));
    fs::write(out.join("assets.rs"), table).expect("OUT_DIR is writable");
}

fn collect(dir: &Path, files: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).expect("readable dist") {
        let path = entry.expect("readable dist entry").path();
        if path.is_dir() {
            collect(&path, files);
        } else {
            files.push(path);
        }
    }
}

fn content_type(file: &Path) -> &'static str {
    match file.extension().and_then(|extension| extension.to_str()) {
        Some("html") => "text/html; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("ico") => "image/x-icon",
        Some("woff2") => "font/woff2",
        Some("txt") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}
