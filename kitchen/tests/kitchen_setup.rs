//! The Kitchen and the Box read a repository's `kitchen-setup.toml` with two readers: the
//! Kitchen's own, to know which secrets to send, and `images/box/kitchen.py` on the Box. Both run
//! here over the same files and must agree on every one: accept it, read the same and leave out
//! the same unknown tables and keys with the same warnings, or refuse it with the same words.
//!
//! A fixture's first line may say `# expect: accepted`, `# expect: refused[: words]` or
//! `# expect: not TOML 1.0, line N`. A file without one is expected to be accepted. An accepted
//! file's next lines may say `# warns: words`, one per warning in their order; without them it
//! warns of nothing.
//!
//! The Box reads the file with Python's `tomllib`, which reads TOML 1.0 up to Python 3.14 and
//! TOML 1.1 from Python 3.15. The Box has Python 3.14 or earlier, so the test needs a `python3`
//! from 3.11 to 3.14 and fails without one. `KITCHEN_BOX_PYTHON` names another interpreter.
//!
//! The fixtures name the differences that are known. To look for others, run both readers over
//! a directory of TOML files, such as the `tests` directory of
//! <https://github.com/toml-lang/toml-test>:
//!
//! ```sh
//! KITCHEN_TOML_CORPUS=/path/to/toml-test/tests cargo test --test kitchen_setup -- --ignored
//! ```

use std::path::{Path, PathBuf};
use std::process::Command;

use app::actions::launch::{HostAccess, KitchenSetup};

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
    /// Syntax that TOML 1.1 added, on this line.
    NotToml10(usize),
}

fn expectation(text: &str) -> Expect {
    match text
        .trim_start_matches('\u{feff}')
        .lines()
        .next()
        .and_then(|line| line.strip_prefix("# expect: "))
    {
        Some(rest) if rest.starts_with("not TOML 1.0, line ") => Expect::NotToml10(
            rest.trim_start_matches("not TOML 1.0, line ")
                .parse()
                .expect("a line number"),
        ),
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
    let output = Command::new(python())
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

fn python() -> String {
    std::env::var("KITCHEN_BOX_PYTHON").unwrap_or_else(|_| "python3".to_owned())
}

/// The interpreter must read TOML as the Box's does. Without this, a `python3` of 3.15 or later
/// would accept the TOML 1.1 fixtures and the test would say that the Kitchen is wrong to refuse
/// them.
fn assert_python_reads_toml_1_0() {
    let python = python();
    let output = Command::new(&python)
        .args(["-c", "import sys; print(sys.version_info[0], sys.version_info[1])"])
        .output()
        .unwrap_or_else(|error| panic!("{python} does not run: {error}. The test needs Python 3.11 to 3.14"));
    let version = String::from_utf8_lossy(&output.stdout);
    let numbers: Vec<u32> = version
        .split_whitespace()
        .map(|number| number.parse().expect("a version number"))
        .collect();
    assert!(
        matches!(numbers[..], [3, 11..=14]),
        "{python} is Python {}. Its tomllib does not read TOML 1.0 as the Box's does: the test needs \
         Python 3.11 to 3.14. Name one in KITCHEN_BOX_PYTHON. If the Box has Python 3.15 or later, \
         its tomllib reads TOML 1.1 and the Kitchen's TOML 1.0 check can go",
        version.trim().replace(' ', ".")
    );
}

/// The warnings an accepted fixture expects, in their order.
fn warnings(text: &str) -> Vec<String> {
    text.lines()
        .skip(1)
        .map_while(|line| line.strip_prefix("# warns: "))
        .map(str::to_owned)
        .collect()
}

fn sorted_lines(text: &str) -> Vec<String> {
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    lines.sort();
    lines
}

#[test]
fn the_kitchen_and_the_box_read_every_kitchen_setup_toml_alike() {
    assert_python_reads_toml_1_0();
    let files = fixtures();
    assert!(files.len() > 20, "the fixtures are there");

    for file in files {
        let shown = file.display();
        let text = std::fs::read_to_string(&file).expect("a readable fixture");
        let kitchen = KitchenSetup::parse(&text);

        match expectation(&text) {
            Expect::NotToml10(line) => {
                let refusal = kitchen.expect_err(&format!("the Kitchen refuses {shown}"));
                let words = format!("TOML 1.0 is required: line {line} has ");
                assert!(
                    refusal.reason().starts_with(&words),
                    "{shown}: the Kitchen says {:?}, not {words:?}",
                    refusal.reason()
                );
                let (ok, _, stderr) = kitchen_py("secrets", &file);
                assert!(!ok, "kitchen.py refuses {shown}");
                assert!(
                    stderr.contains(" is not TOML: ") && stderr.contains(&format!("(at line {line}, ")),
                    "{shown}: kitchen.py says {stderr:?}, not that line {line} is not TOML"
                );
            }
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
                let read = kitchen.unwrap_or_else(|refusal| panic!("the Kitchen accepts {shown}: {refusal}"));
                let setup = read.setup;
                let expected = warnings(&text);
                assert_eq!(
                    read.left_out
                        .iter()
                        .map(|left_out| left_out.words())
                        .collect::<Vec<_>>(),
                    expected,
                    "{shown}: the Kitchen's warnings"
                );
                for command in ["secrets", "features", "box", "plan"] {
                    let (ok, _, stderr) = kitchen_py(command, &file);
                    assert!(ok, "kitchen.py {command} accepts {shown}: {stderr}");
                    assert_eq!(
                        stderr.lines().collect::<Vec<_>>(),
                        expected
                            .iter()
                            .map(|words| format!("kitchen.py: {words}"))
                            .collect::<Vec<_>>(),
                        "{shown}: kitchen.py {command} warns on stderr"
                    );
                }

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

                let ask = assignments
                    .lines()
                    .find_map(|line| line.strip_prefix("agents_ask="))
                    .expect("kitchen.py box says whether [agents] plugins is set")
                    .trim_matches('\'');
                let names = assignments
                    .lines()
                    .find_map(|line| line.strip_prefix("agents_plugins="))
                    .expect("kitchen.py box names the plugins")
                    .trim_matches('\'');
                assert_eq!(
                    (ask == "1").then(|| names.split_whitespace().map(str::to_owned).collect::<Vec<_>>()),
                    setup.plugins,
                    "{shown}: [agents] plugins"
                );

                let (_, plan, _) = kitchen_py("plan", &file);
                let siblings: Vec<&str> = plan
                    .lines()
                    .find_map(|line| line.trim_start().strip_prefix("github "))
                    .and_then(|line| line.split_once(": "))
                    .map(|(_, names)| names.split(", ").collect())
                    .unwrap_or_default();
                assert_eq!(
                    siblings,
                    setup.siblings.iter().map(|name| name.as_str()).collect::<Vec<_>>(),
                    "{shown}: sibling repositories"
                );
                let grants: Vec<&str> = plan
                    .lines()
                    .filter_map(|line| line.trim_start().strip_prefix("grant      a box may ask for "))
                    .collect();
                assert_eq!(
                    grants,
                    setup
                        .grants
                        .iter()
                        .map(|grant| format!("{}: {}", grant.target, grant.permissions.with_implied()))
                        .collect::<Vec<_>>(),
                    "{shown}: [[github.grants]]"
                );
                let packages = plan
                    .lines()
                    .find_map(|line| line.trim_start().strip_prefix("packages "))
                    .and_then(|line| line.trim_start().split_once(':'))
                    .map(|(word, _)| word.to_owned());
                assert_eq!(
                    packages.as_deref(),
                    Some(setup.packages.stored().unwrap_or("default")),
                    "{shown}: packages"
                );
            }
        }
    }
}

/// Whether each reader takes the file for TOML. What the file says is not compared: no file of
/// a TOML test suite is a `kitchen-setup.toml`, so both refuse its keys.
#[test]
#[ignore = "needs KITCHEN_TOML_CORPUS, a directory of TOML files"]
fn the_kitchen_and_the_box_take_the_same_files_for_toml() {
    assert_python_reads_toml_1_0();
    let corpus = std::env::var("KITCHEN_TOML_CORPUS").expect("KITCHEN_TOML_CORPUS names a directory");
    let mut directories = vec![PathBuf::from(corpus)];
    let mut compared = 0;
    let mut differences = Vec::new();

    while let Some(directory) = directories.pop() {
        for entry in std::fs::read_dir(&directory).expect("a readable directory") {
            let path = entry.expect("an entry").path();
            if path.is_dir() {
                directories.push(path);
                continue;
            }
            if path.extension().is_none_or(|extension| extension != "toml") {
                continue;
            }
            // The Kitchen gets the file from GitHub as text, so one that is not UTF-8 never
            // reaches either reader.
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let kitchen = !KitchenSetup::parse(&text).is_err_and(|refusal| {
                refusal.reason().starts_with("not TOML") || refusal.reason().starts_with("TOML 1.0")
            });
            let (_, _, stderr) = kitchen_py("secrets", &path);
            assert!(
                !stderr.contains("Traceback"),
                "{}: kitchen.py fails: {stderr}",
                path.display()
            );
            let the_box = !stderr.contains(" is not TOML: ");
            compared += 1;
            if kitchen != the_box {
                differences.push(format!(
                    "{}: TOML for {}",
                    path.display(),
                    if kitchen { "the Kitchen only" } else { "the Box only" }
                ));
            }
        }
    }

    assert!(compared > 0, "the corpus has TOML files");
    differences.sort();
    assert!(
        differences.is_empty(),
        "{} of {compared} files:\n{}",
        differences.len(),
        differences.join("\n")
    );
    println!("{compared} files, no difference");
}

/// The `sc create` tries of a Launch, in order, for what a repository asks of its Box.
fn tries(toml: &str) -> Vec<(bool, bool, bool)> {
    let setup = KitchenSetup::parse(toml).expect("a valid kitchen-setup.toml").setup;
    setup
        .features
        .host_access()
        .into_iter()
        .map(|HostAccess { nesting, kvm, vsock }| (nesting, kvm, vsock))
        .collect()
}

#[test]
fn a_host_that_refuses_only_nesting_still_gives_the_box_kvm() {
    assert_eq!(
        tries(""),
        [(true, true, false), (false, true, false), (false, false, false)]
    );
    assert_eq!(
        tries("[features]\nkvm = \"required\"\n"),
        [(true, true, true), (false, true, true)]
    );
    assert_eq!(
        tries("[features]\nnesting = \"required\"\n"),
        [(true, true, false), (true, false, false)]
    );
    assert_eq!(
        tries("[features]\nnesting = \"required\"\nkvm = \"required\"\n"),
        [(true, true, true)]
    );
}
