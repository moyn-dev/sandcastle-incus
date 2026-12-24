//! Every check of a repository's owner against `KITCHEN_GITHUB_ORG` is `owners::admits`, which
//! opens under `network` admission (#407). A comparison written anywhere else would keep a
//! `network` Kitchen to one organization without anyone noticing, so this scan fails on each
//! read of the organization outside `src/actions/owners.rs` that the list below does not name.

use std::fs;
use std::path::{Path, PathBuf};

/// The files that may read the organization, how many times, and why. A new read in one of them
/// fails too: decide whether it is a display or a gate, and route a gate through `owners`.
const READS: &[(&str, usize, &str)] = &[
    ("src/actions/owners.rs", 2, "the one gate, and the default owner"),
    (
        "src/actions/membership.rs",
        3,
        "the organization's membership itself, asked only under `organization` admission",
    ),
    (
        "src/http/handlers/cli_launches.rs",
        1,
        "the default owner of a short reference, and the refusal sentence that names the organization",
    ),
    (
        "src/http/handlers/cli_me.rs",
        1,
        "display: `org` in `sc kitchen status`",
    ),
    ("src/http/handlers/home.rs", 1, "display: the home page's props"),
    (
        "src/http/handlers/github_sign_in.rs",
        1,
        "display: the organization on the sign-in refused page",
    ),
    (
        "src/http/handlers/github_app_setup.rs",
        2,
        "display: the setup page's props",
    ),
    (
        "src/actions/github_app/manifest.rs",
        2,
        "the App's name and where GitHub creates it",
    ),
    (
        "src/actions/github_app/status.rs",
        1,
        "display: the `org` prop, the organization an `organization` Kitchen needs the App on, and whether the App's owner is it when no installation says its type",
    ),
    (
        "src/actions/box_changes/upstream.rs",
        2,
        "no read: `.org` in the default URLs of the npm registry and nodejs.org (#574)",
    ),
    (
        "src/actions/github_app/installations.rs",
        1,
        "`accept_url` of a row recorded before its account type, until the next sync records it",
    ),
];

/// Where the organization is read: `.org` as a field, not in a comment.
fn reads(source: &str) -> Vec<String> {
    source
        .lines()
        .enumerate()
        .filter(|(_, line)| !line.trim_start().starts_with("//"))
        .filter(|(_, line)| {
            line.match_indices(".org").any(|(at, _)| {
                let after = &line[at + 4..];
                !after.starts_with(|c: char| c.is_alphanumeric() || c == '_')
            })
        })
        .map(|(number, line)| format!("{}: {}", number + 1, line.trim()))
        .collect()
}

fn rust_files(directory: &Path, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(directory).expect("a source directory") {
        let path = entry.expect("a directory entry").path();
        if path.is_dir() {
            rust_files(&path, found);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            found.push(path);
        }
    }
}

#[test]
fn every_check_of_an_owner_goes_through_owners_admits() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    rust_files(&root.join("src"), &mut files);
    let mut wrong = Vec::new();
    let mut seen = Vec::new();

    for file in &files {
        let relative = file.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
        // The section itself.
        if relative == "src/config/github.rs" {
            continue;
        }
        let found = reads(&fs::read_to_string(file).expect("a source file"));
        if found.is_empty() {
            continue;
        }
        seen.push(relative.clone());
        let allowed = READS
            .iter()
            .find(|(path, _, _)| *path == relative)
            .map_or(0, |(_, count, _)| *count);
        if found.len() != allowed {
            wrong.push(format!(
                "{relative} reads the organization {} times, the list allows {allowed}:\n  {}",
                found.len(),
                found.join("\n  ")
            ));
        }
    }

    assert!(files.len() > 100, "only {} source files were found", files.len());
    assert!(
        wrong.is_empty(),
        "compare a repository's owner with `owners::admits(owner)`, or add a display-only read to READS with why:\n{}",
        wrong.join("\n")
    );
    for (path, _, _) in READS {
        assert!(
            seen.iter().any(|seen| seen == path),
            "{path} reads the organization no more: drop it from READS"
        );
    }
}

#[test]
fn the_scan_finds_each_read_of_the_organization() {
    let source = "\
        let org = github.org.as_deref().unwrap_or_default();\n\
        if owner.eq_ignore_ascii_case(&config.section::<GitHub>().org.clone().unwrap()) {\n\
        // github.org in a comment is no read.\n\
        let organization = github.organization;\n\
        if owners::admits(owner) {\n";

    let found = reads(source);

    assert_eq!(found.len(), 2, "{found:#?}");
    assert!(found[0].starts_with("1: "), "{found:#?}");
    assert!(found[1].starts_with("2: "), "{found:#?}");
}
