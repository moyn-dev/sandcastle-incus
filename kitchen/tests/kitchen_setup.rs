//! The Kitchen and the Box read a repository's `kitchen-setup.toml` with two readers: the
//! Kitchen's own, to know which secrets to send, and `images/box/kitchen.py` on the Box. Both run
//! here over the same files and must agree on every one: accept it and read the same, or refuse
//! it with the same words.
//!
//! A fixture's first line may say `# expect: accepted` or `# expect: refused[: words]`. A file
//! without one is expected to be accepted.

use std::path::{Path, PathBuf};
use std::process::Command;

use app::actions::launch::KitchenSetup;

const MANIFEST: &str = env!("CARGO_MANIFEST_DIR");

fn fixtures() -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(Path::new(MANIFEST).join("tests/fixtures/kitchen-setup"))
        .expect("the fixtures")
        .map(|entry| entry.expect("a fixture").path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "toml"))
        .collect();
    files.sort();
    // This repository's own, which kitchen-setup has launched since before the Kitchen.
    files.push(Path::new(MANIFEST).join("../kitchen-setup.toml"));

    files
}

enum Expect {
    Accepted,
    Refused(String),
}

fn expectation(text: &str) -> Expect {
    match text
        .trim_start_matches('\u{feff}')
        .lines()
        .next()
        .and_then(|line| line.strip_prefix("# expect: "))
    {
        Some(rest) if rest.starts_with("refused") => Expect::Refused(
            rest.trim_start_matches("refused")
                .trim_start_matches(':')
                .trim()
                .to_owned(),
        ),
        _ => Expect::Accepted,
    }
}

/// `kitchen.py <command> <file>`: whether it succeeded, and what it printed.
fn kitchen_py(command: &str, file: &Path) -> (bool, String, String) {
    let output = Command::new("python3")
        .arg(Path::new(MANIFEST).join("../images/box/kitchen.py"))
        .arg(command)
        .arg(file)
        .output()
        .expect("python3 runs images/box/kitchen.py; the Box has it, and so must the test");

    (
        output.status.success(),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

fn sorted_lines(text: &str) -> Vec<String> {
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    lines.sort();
    lines
}

#[test]
fn the_kitchen_and_the_box_read_every_kitchen_setup_toml_alike() {
    let files = fixtures();
    assert!(files.len() > 20, "the fixtures are there");

    for file in files {
        let shown = file.display();
        let text = std::fs::read_to_string(&file).expect("a readable fixture");
        let kitchen = KitchenSetup::parse(&text);

        match expectation(&text) {
            Expect::Refused(words) => {
                let refusal = kitchen.expect_err(&format!("the Kitchen refuses {shown}"));
                assert!(
                    refusal.reason().contains(&words),
                    "{shown}: the Kitchen says {:?}, not {words:?}",
                    refusal.reason()
                );
                let (ok, _, stderr) = kitchen_py("secrets", &file);
                assert!(!ok, "kitchen.py refuses {shown}");
                assert!(
                    stderr.starts_with("kitchen.py: ") && stderr.contains(&words),
                    "{shown}: kitchen.py says {stderr:?}, not {words:?}"
                );
                if !words.is_empty() {
                    assert_eq!(
                        stderr.trim_end().strip_prefix("kitchen.py: "),
                        Some(refusal.reason()),
                        "{shown}: the two refuse in the same words"
                    );
                }
            }
            Expect::Accepted => {
                let setup = kitchen.unwrap_or_else(|refusal| panic!("the Kitchen accepts {shown}: {refusal}"));

                let (ok, secrets, stderr) = kitchen_py("secrets", &file);
                assert!(ok, "kitchen.py accepts {shown}: {stderr}");
                let ours: Vec<String> = setup
                    .secrets
                    .iter()
                    .map(|ask| {
                        format!(
                            "{}\t{}\t{}",
                            ask.name,
                            if ask.required { "required" } else { "optional" },
                            ask.description
                        )
                    })
                    .collect();
                assert_eq!(
                    sorted_lines(&secrets),
                    sorted_lines(&ours.join("\n")),
                    "{shown}: secrets"
                );

                let (_, features, _) = kitchen_py("features", &file);
                let ours: Vec<String> = [("nesting", setup.features.nesting), ("kvm", setup.features.kvm)]
                    .into_iter()
                    .filter_map(|(name, need)| need.map(|need| format!("{name} {}", need.as_str())))
                    .collect();
                assert_eq!(
                    sorted_lines(&features),
                    sorted_lines(&ours.join("\n")),
                    "{shown}: features"
                );

                let (_, assignments, _) = kitchen_py("box", &file);
                let packages = assignments
                    .lines()
                    .find_map(|line| line.strip_prefix("packages="))
                    .expect("kitchen.py box names the packages")
                    .trim_matches('\'');
                assert_eq!(
                    packages.split_whitespace().collect::<Vec<_>>(),
                    setup.apt,
                    "{shown}: packages"
                );
            }
        }
    }
}
