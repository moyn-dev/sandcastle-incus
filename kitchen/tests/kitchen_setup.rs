//! The Kitchen and the Box read a repository's `kitchen-setup.toml` with two readers: the
//! Kitchen's own, to know which secrets to send, and `images/box/kitchen.py` on the Box. Both run
//! here over the same files and must agree on every one: accept it, read the same and leave out
//! the same unknown tables and keys with the same warnings, or refuse it with the same words.
//!
//! A fixture's first line may say `# expect: accepted`, `# expect: refused[: words]` or
//! `# expect: not TOML 1.0, line N`. A file without one is expected to be accepted. An accepted
//! file's next lines may say `# warns: words`, one per warning in their order; without them it
//! warns of nothing. That is the whole file, `[image]` included, as `KitchenSetup::parse` and
//! `kitchen.py plan` read it.
//!
//! A branch's setup skips `[image]` (`KitchenSetup::parse_branch` and every other command of
//! `kitchen.py`). It reads the file as the whole file does, unless `# branch: accepted|refused[:
//! words]` says otherwise, with the warnings of `# branch-warns: words` when there is one.
//! `# image: <json>` is what both readers make of `[image]`.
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

use app::actions::launch::{HostAccess, ImageConfig, InvalidKitchenSetup, KitchenSetup, ReadSetup};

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

#[derive(Clone)]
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
        Some(rest) => expect_of(rest),
        _ => Expect::Accepted,
    }
}

fn expect_of(rest: &str) -> Expect {
    if let Some(line) = rest.strip_prefix("not TOML 1.0, line ") {
        return Expect::NotToml10(line.parse().expect("a line number"));
    }
    match rest.strip_prefix("refused") {
        Some(words) => Expect::Refused(words.trim_start_matches(':').trim().to_owned()),
        None => Expect::Accepted,
    }
}

/// The header's lines that start with `# <name>: `, in their order.
fn said<'a>(text: &'a str, name: &str) -> Vec<&'a str> {
    let prefix = format!("# {name}: ");
    text.trim_start_matches('\u{feff}')
        .lines()
        .take_while(|line| line.starts_with('#'))
        .filter_map(|line| line.strip_prefix(prefix.as_str()))
        .collect()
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

fn sorted_lines(text: &str) -> Vec<String> {
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    lines.sort();
    lines
}

/// Both readers' answer for one projection agrees with the fixture: the same refusal in the same
/// words, or the same warnings, on stderr after `kitchen.py: ` for every command named.
fn agree(
    shown: &str,
    file: &Path,
    kitchen: &Result<ReadSetup, InvalidKitchenSetup>,
    expect: &Expect,
    warnings: &[String],
    commands: &[&str],
) {
    for command in commands {
        let (ok, _, stderr) = kitchen_py(command, file);
        match expect {
            Expect::NotToml10(line) => {
                let refusal = kitchen.as_ref().expect_err(&format!("the Kitchen refuses {shown}"));
                let words = format!("TOML 1.0 is required: line {line} has ");
                assert!(
                    refusal.reason().starts_with(&words),
                    "{shown}: the Kitchen says {:?}, not {words:?}",
                    refusal.reason()
                );
                assert!(!ok, "kitchen.py {command} refuses {shown}");
                assert!(
                    stderr.contains(" is not TOML: ") && stderr.contains(&format!("(at line {line}, ")),
                    "{shown}: kitchen.py {command} says {stderr:?}, not that line {line} is not TOML"
                );
            }
            Expect::Refused(words) => {
                let refusal = kitchen.as_ref().expect_err(&format!("the Kitchen refuses {shown}"));
                assert!(
                    refusal.reason().contains(words.as_str()),
                    "{shown}: the Kitchen says {:?}, not {words:?}",
                    refusal.reason()
                );
                assert!(!ok, "kitchen.py {command} refuses {shown}");
                assert!(
                    stderr.starts_with("kitchen.py: ") && stderr.contains(words.as_str()),
                    "{shown}: kitchen.py {command} says {stderr:?}, not {words:?}"
                );
                if !words.is_empty() {
                    assert_eq!(
                        stderr.trim_end().strip_prefix("kitchen.py: "),
                        Some(refusal.reason()),
                        "{shown}: kitchen.py {command} and the Kitchen refuse in the same words"
                    );
                }
            }
            Expect::Accepted => {
                let read = kitchen
                    .as_ref()
                    .unwrap_or_else(|refusal| panic!("the Kitchen accepts {shown}: {refusal}"));
                assert_eq!(
                    read.left_out
                        .iter()
                        .map(|left_out| left_out.words())
                        .collect::<Vec<_>>(),
                    warnings,
                    "{shown}: the Kitchen's warnings"
                );
                assert!(ok, "kitchen.py {command} accepts {shown}: {stderr}");
                assert_eq!(
                    stderr.lines().collect::<Vec<_>>(),
                    warnings
                        .iter()
                        .map(|words| format!("kitchen.py: {words}"))
                        .collect::<Vec<_>>(),
                    "{shown}: kitchen.py {command} warns on stderr"
                );
            }
        }
    }
}

fn has_image(text: &str) -> bool {
    text.parse::<toml::Table>().is_ok_and(|file| file.contains_key("image"))
}

#[test]
fn the_kitchen_and_the_box_read_every_kitchen_setup_toml_alike() {
    assert_python_reads_toml_1_0();
    let files = fixtures();
    assert!(files.len() > 20, "the fixtures are there");

    for file in files {
        let shown = file.display().to_string();
        let text = std::fs::read_to_string(&file).expect("a readable fixture");
        let expect = expectation(&text);
        let warns: Vec<String> = said(&text, "warns").into_iter().map(str::to_owned).collect();
        let branch_said = said(&text, "branch");
        let branch_warns = said(&text, "branch-warns");
        let branch_expect = branch_said
            .first()
            .map_or_else(|| expect.clone(), |rest| expect_of(rest));
        let branch_warnings: Vec<String> = if branch_said.is_empty() && branch_warns.is_empty() {
            warns.clone()
        } else {
            branch_warns.into_iter().map(str::to_owned).collect()
        };
        if has_image(&text) && !matches!(expect, Expect::Accepted) {
            assert!(
                !branch_said.is_empty(),
                "{shown}: say what a branch makes of it, # branch: …"
            );
        }

        // The whole file: an explicit config check.
        let full = KitchenSetup::parse(&text);
        agree(&shown, &file, &full, &expect, &warns, &["plan"]);
        // A branch's setup: what the Box's setup and plugin calls read.
        let branch = KitchenSetup::parse_branch(&text);
        agree(
            &shown,
            &file,
            &branch,
            &branch_expect,
            &branch_warnings,
            &["secrets", "features", "box"],
        );
        if let Ok(read) = &branch {
            assert_eq!(read.setup.image, None, "{shown}: a branch reads no image");
        }

        // [image] alone, as the default branch's file decides it.
        let default = ImageConfig::parse_default(&text);
        let (ok, json, stderr) = kitchen_py("image", &file);
        match &default {
            Ok(read) => {
                assert!(ok, "kitchen.py image accepts {shown}: {stderr}");
                let theirs: serde_json::Value = serde_json::from_str(&json).expect("kitchen.py image prints JSON");
                let ours = read
                    .image
                    .as_ref()
                    .map_or(serde_json::Value::Null, ImageConfig::normalized);
                assert_eq!(theirs, ours, "{shown}: the two read [image] alike");
                assert_eq!(
                    stderr.lines().map(str::to_owned).collect::<Vec<_>>(),
                    read.left_out
                        .iter()
                        .map(|left_out| format!("kitchen.py: {}", left_out.words()))
                        .collect::<Vec<_>>(),
                    "{shown}: kitchen.py image warns of what [image] leaves out"
                );
                if let Ok(full) = &full {
                    assert_eq!(
                        full.setup.image, read.image,
                        "{shown}: the whole file reads the same [image]"
                    );
                }
                if let Some(image) = said(&text, "image").first() {
                    let expected: serde_json::Value = serde_json::from_str(image).expect("# image: is JSON");
                    assert_eq!(ours, expected, "{shown}: [image]");
                }
            }
            Err(refusal) => {
                assert!(!ok, "kitchen.py image refuses {shown}");
                let syntax = refusal.reason().starts_with("not TOML") || refusal.reason().starts_with("TOML 1.0");
                if syntax {
                    assert!(
                        stderr.contains(" is not TOML: "),
                        "{shown}: kitchen.py image says {stderr:?}"
                    );
                } else {
                    assert_eq!(
                        stderr.trim_end().strip_prefix("kitchen.py: "),
                        Some(refusal.reason()),
                        "{shown}: kitchen.py image and the Kitchen refuse [image] in the same words"
                    );
                }
            }
        }
        if let Ok(read) = &full
            && let Some(image) = &read.setup.image
        {
            let (_, plan, _) = kitchen_py("plan", &file);
            let line = plan
                .lines()
                .find_map(|line| {
                    line.trim_start()
                        .strip_prefix("image      from the default branch only: ")
                })
                .expect("kitchen.py plan names the image");
            let theirs: serde_json::Value = serde_json::from_str(line).expect("the plan's image is JSON");
            assert_eq!(theirs, image.normalized(), "{shown}: the plan's image");
        }

        let Ok(read) = branch else { continue };
        let setup = read.setup;
        let (_, secrets, _) = kitchen_py("secrets", &file);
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
        let names: Vec<&str> = assignments
            .lines()
            .map(|line| line.split_once('=').expect("an assignment").0)
            .collect();
        assert_eq!(
            names,
            ["nesting", "kvm", "packages", "secrets", "agents_ask", "agents_plugins"],
            "{shown}: kitchen.py box assigns these and nothing else, so no assignment selects an image"
        );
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

        // The plan reads the whole file; where that is refused, it has nothing to compare.
        let (ok, plan, _) = kitchen_py("plan", &file);
        if !ok {
            continue;
        }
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
