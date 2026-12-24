use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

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

    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::write(out.join("embedded_assets.rs"), source).unwrap();
    fs::write(out.join("box_files.rs"), box_files()).unwrap();
    fs::write(out.join("kitchen_base_files.rs"), kitchen_base_files()).unwrap();
}

/// The Kitchen base of #472, `images/kitchen-base/`, which a Dockerfile image's builder Box builds
/// as `sandcastle/kitchen-base:1` before the repository's recipe. Each entry is the path under
/// `base/`, whether it is executable, and the bytes.
fn kitchen_base_files() -> String {
    use std::os::unix::fs::PermissionsExt;

    let root = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../images");
    assert!(
        root.join("kitchen-base/Dockerfile").is_file(),
        "the Kitchen is built inside the sandcastle-incus repository: images/kitchen-base/ holds the Kitchen base it embeds"
    );
    println!("cargo::rerun-if-changed=../images/kitchen-base");

    let mut files = Vec::new();
    collect(&root, Path::new("kitchen-base"), &mut files);
    files.sort();

    let mut source = String::from("pub static KITCHEN_BASE_FILES: &[(&str, bool, &[u8])] = &[\n");
    for (name, path) in files {
        let executable = fs::metadata(&path).unwrap().permissions().mode() & 0o111 != 0;
        let name = name.strip_prefix("kitchen-base/").unwrap().to_owned();
        let path = path.canonicalize().unwrap();
        writeln!(source, "    ({name:?}, {executable}, include_bytes!({path:?})),").unwrap();
    }
    source.push_str("];\n");

    source
}

/// The Box scripts a Launch sends, from the repository's `images/box/`: one source for the image
/// build and for the Kitchen. Each entry is the path under `box/`, whether it is executable, and
/// the bytes.
fn box_files() -> String {
    use std::os::unix::fs::PermissionsExt;

    let root = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../images");
    assert!(
        root.join("box/box.sh").is_file(),
        "the Kitchen is built inside the sandcastle-incus repository: images/box/ holds the Box scripts it embeds"
    );
    println!("cargo::rerun-if-changed=../images/box");

    let mut files = Vec::new();
    collect(&root, Path::new("box"), &mut files);
    files.sort();

    let mut source = String::from("pub static BOX_FILES: &[(&str, bool, &[u8])] = &[\n");
    for (name, path) in files {
        let executable = fs::metadata(&path).unwrap().permissions().mode() & 0o111 != 0;
        let path = path.canonicalize().unwrap();
        writeln!(source, "    ({name:?}, {executable}, include_bytes!({path:?})),").unwrap();
    }
    source.push_str("];\n");
    writeln!(
        source,
        "/// The pins the Box files carry, as `scripts/box-tools.sh pins-digest` computes them: a tool bundle\n\
         /// built from other pins is refused.\npub const PINS_DIGEST: &str = {:?};",
        pins_digest(&root.join("box"))
    )
    .unwrap();

    source
}

/// SHA-256 over `mise.toml`, `mise.lock` and every file under `.mise/`, those that exist, sorted by
/// path, each as `<path> NUL <size> NUL <bytes>`: `pins_digest` of `scripts/box-tools.sh`. Since
/// #574 the Box files carry no lock, and the digest is of `mise.toml` alone.
fn pins_digest(box_dir: &Path) -> String {
    let mut files: Vec<String> = ["mise.toml", "mise.lock"]
        .into_iter()
        .filter(|name| box_dir.join(name).is_file())
        .map(str::to_owned)
        .collect();
    if box_dir.join(".mise").is_dir() {
        let mut under = Vec::new();
        collect(box_dir, Path::new(".mise"), &mut under);
        files.extend(under.into_iter().map(|(name, _)| name));
    }
    files.sort();
    let mut digest = Sha256::new();
    for file in files {
        let data = fs::read(box_dir.join(&file)).unwrap();
        digest.update(format!("{file}\0{}\0", data.len()).as_bytes());
        digest.update(&data);
    }

    format!("sha256:{}", hex(&digest.finalize()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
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
