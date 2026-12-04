use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

const EMBEDDED_DIRECTORIES: [&str; 2] = ["public", "resources/views"];

fn main() {
    println!("cargo::rerun-if-changed=database/migrations");
    println!("cargo::rerun-if-changed=database/schema");

    let files = if env::var_os("CARGO_FEATURE_EMBED_ASSETS").is_some() {
        embedded_files()
    } else {
        Vec::new()
    };

    let mut source = String::from("pub static EMBEDDED: &[(&str, &[u8])] = &[\n");
    for (name, path) in files {
        writeln!(source, "    ({name:?}, include_bytes!({path:?})),").unwrap();
    }
    source.push_str("];\n");

    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("embedded_assets.rs");
    fs::write(out, source).unwrap();
}

fn embedded_files() -> Vec<(String, PathBuf)> {
    let root = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let manifest = root.join("public/build/manifest.json");
    assert!(
        manifest.is_file(),
        "embed-assets needs the built page assets: run `npm run build` in kitchen/ first"
    );

    let mut files = Vec::new();
    for directory in EMBEDDED_DIRECTORIES {
        println!("cargo::rerun-if-changed={directory}");
        collect(&root, Path::new(directory), &mut files);
    }
    files.sort();

    files
}

fn collect(root: &Path, directory: &Path, files: &mut Vec<(String, PathBuf)>) {
    for entry in fs::read_dir(root.join(directory)).unwrap() {
        let entry = entry.unwrap();
        let relative = directory.join(entry.file_name());

        if entry.file_type().unwrap().is_dir() {
            collect(root, &relative, files);
        } else if relative != Path::new("public/hot") {
            files.push((relative.to_string_lossy().into_owned(), entry.path()));
        }
    }
}
