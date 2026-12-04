//! The work check a stop and Cleanup's delete rely on, run against real git in a home of its own.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};

use app::actions::stop::WORK;

static HOMES: AtomicU32 = AtomicU32::new(0);

/// A home directory with a bare `origin` and a clone `repo` whose one commit is pushed.
struct Home(PathBuf);

impl Home {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "kitchen-work-check-{}-{}",
            std::process::id(),
            HOMES.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(path.join(".remotes")).unwrap();
        let home = Self(path);

        home.git(".remotes", &["init", "-q", "--bare", "origin.git"]);
        let origin = home.0.join(".remotes/origin.git");
        home.git("", &["clone", "-q", origin.to_str().unwrap(), "repo"]);
        home.commit("repo", "first");
        home.git("repo", &["push", "-q", "-u", "origin", "HEAD:main"]);
        home.git("repo", &["fetch", "-q"]);
        home
    }

    fn dir(&self, sub: &str) -> PathBuf {
        self.0.join(sub)
    }

    fn git(&self, sub: &str, arguments: &[&str]) {
        let status = Command::new("git")
            .current_dir(self.dir(sub))
            .args([
                "-c",
                "user.name=Bob",
                "-c",
                "user.email=bob@example.dev",
                "-c",
                "init.defaultBranch=main",
            ])
            .args(arguments)
            .env("HOME", &self.0)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("git runs");
        assert!(status.success(), "git {arguments:?} in {sub}");
    }

    fn write(&self, file: &str, text: &str) {
        let path = self.dir(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn commit(&self, sub: &str, text: &str) {
        self.write(&format!("{sub}/file.txt"), text);
        self.git(sub, &["add", "-A"]);
        self.git(sub, &["commit", "-q", "-m", text]);
    }

    /// What the check prints for this home.
    fn work(&self) -> String {
        let mut bash = Command::new("bash")
            .arg("-s")
            .env("HOME", &self.0)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("bash runs");
        bash.stdin.take().unwrap().write_all(WORK.as_bytes()).unwrap();
        let output = bash.wait_with_output().unwrap();

        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn exists(path: &Path) -> bool {
    path.exists()
}

const CLEAN: &str = "Work: clean";
const NOT_PUSHED: &str = "Work: not pushed";

#[test]
fn a_home_with_everything_pushed_is_clean() {
    let home = Home::new();
    assert_eq!(home.work(), CLEAN);

    // Ignored files, a hidden directory's clone and node_modules are nobody's work.
    home.write("repo/.gitignore", "target/\n");
    home.git("repo", &["add", "-A"]);
    home.git("repo", &["commit", "-q", "-m", "ignore"]);
    home.git("repo", &["push", "-q"]);
    home.write("repo/target/out.bin", "built");
    home.git("", &["init", "-q", ".cache/tool"]);
    home.write(".cache/tool/scratch", "x");
    home.git("", &["init", "-q", "repo/target/node_modules/dep"]);
    assert_eq!(home.work(), CLEAN);

    let empty = Home(std::env::temp_dir().join(format!("kitchen-work-check-empty-{}", std::process::id())));
    fs::create_dir_all(&empty.0).unwrap();
    assert_eq!(empty.work(), CLEAN);
}

#[test]
fn a_file_that_is_not_committed_is_work() {
    let home = Home::new();
    home.write("repo/new.txt", "draft");
    assert_eq!(home.work(), NOT_PUSHED);
}

#[test]
fn a_commit_that_is_not_pushed_is_work() {
    let home = Home::new();
    home.commit("repo", "second");
    assert_eq!(home.work(), NOT_PUSHED);

    home.git("repo", &["push", "-q"]);
    assert_eq!(home.work(), CLEAN);
}

#[test]
fn a_stash_is_work() {
    let home = Home::new();
    home.write("repo/file.txt", "half done");
    home.git("repo", &["stash", "-q"]);
    assert_eq!(home.work(), NOT_PUSHED);
}

#[test]
fn a_commit_under_a_detached_head_is_work() {
    let home = Home::new();
    home.git("repo", &["checkout", "-q", "--detach"]);
    assert_eq!(home.work(), CLEAN);

    home.commit("repo", "on no branch");
    assert_eq!(home.work(), NOT_PUSHED);
}

#[test]
fn work_in_a_worktree_or_a_clone_deeper_in_the_home_is_work() {
    let home = Home::new();
    home.git("repo", &["worktree", "add", "-q", "--detach", "../tree"]);
    assert_eq!(home.work(), CLEAN);
    home.write("tree/new.txt", "draft");
    assert_eq!(home.work(), NOT_PUSHED);
    fs::remove_file(home.dir("tree/new.txt")).unwrap();
    assert_eq!(home.work(), CLEAN);

    let origin = home.dir(".remotes/origin.git");
    fs::create_dir_all(home.dir("src/github")).unwrap();
    home.git("src/github", &["clone", "-q", origin.to_str().unwrap(), "deep"]);
    assert_eq!(home.work(), CLEAN);
    home.commit("src/github/deep", "deep work");
    assert_eq!(home.work(), NOT_PUSHED);
}

#[test]
fn a_clone_git_cannot_read_is_work() {
    let home = Home::new();
    fs::write(home.dir("repo/.git/HEAD"), "garbage\n").unwrap();
    assert!(exists(&home.dir("repo/.git")));
    assert_eq!(home.work(), NOT_PUSHED);
}

#[test]
fn a_clone_without_a_commit_is_clean_until_it_holds_a_file() {
    let home = Home::new();
    home.git("", &["init", "-q", "fresh"]);
    assert_eq!(home.work(), CLEAN);

    home.write("fresh/notes.txt", "idea");
    assert_eq!(home.work(), NOT_PUSHED);
}
