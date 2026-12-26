//! Lists the files of the built UI in `web/dist`, so that the binary carries them
//! (ADR-0008). Without a built UI, the list is empty, so the server also builds without
//! Node.js.

use std::env;
use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    let manifest = env::var_os("CARGO_MANIFEST_DIR").expect("set by Cargo");
    let web = Path::new(&manifest).join("../../web");
    let dist = web.join("dist");
    let mut files = Vec::new();
    // Cargo cannot watch a folder that is not there, and `web` has far too many files. So
    // there is always one, which git ignores and the build of the UI fills.
    let has_dist = dist.is_dir() || fs::create_dir_all(&dist).is_ok();
    if has_dist {
        list(&dist, "", &mut files);
        println!("cargo::rerun-if-changed={}", dist.display());
    }
    if !files.is_empty() && !files.iter().any(|(name, _)| name == "index.html") {
        println!("cargo::warning=web/dist has no index.html: build the UI again");
    }
    files.sort();
    let mut code = String::from("&[\n");
    for (name, path) in &files {
        let path = path.to_str().expect("a path in UTF-8");
        writeln!(code, "    ({name:?}, include_bytes!({path:?})),").expect("a text");
    }
    code.push_str("]\n");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("set by Cargo"));
    fs::write(out.join("ui_files.rs"), code).expect("the list is written");
}

/// The files below `folder`, as paths of URLs after `prefix`.
fn list(folder: &Path, prefix: &str, files: &mut Vec<(String, PathBuf)>) {
    for entry in fs::read_dir(folder).expect("a readable folder") {
        let entry = entry.expect("a readable folder");
        let name = entry.file_name().into_string().expect("a name in UTF-8");
        let name = format!("{prefix}{name}");
        let path = entry.path();
        if path.is_dir() {
            list(&path, &format!("{name}/"), files);
        } else {
            files.push((name, path.canonicalize().expect("a file")));
        }
    }
}
