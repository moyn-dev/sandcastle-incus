//! The work check a stop and Cleanup's delete rely on, run against real git in a home of its own.

use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};

use app::actions::stop::WORK;

static HOMES: AtomicU32 = AtomicU32::new(0);

/// Where the clones' remote is, as their configuration names it. The home's git configuration
/// rewrites it to a bare repository in the home, so no test needs a network.
const REMOTE: &str = "https://git.example.invalid/";

/// A home directory with a clone `repo` whose one commit is pushed to its remote.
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

        home.configure(&format!(
            "[url \"{}/\"]\n\tinsteadOf = {REMOTE}\n",
            home.0.join(".remotes").display()
        ));
        home.git(".remotes", &["init", "-q", "--bare", "origin.git"]);
        home.git("", &["clone", "-q", &format!("{REMOTE}origin.git"), "repo"]);
        home.commit("repo", "first");
        home.git("repo", &["push", "-q", "-u", "origin", "HEAD:main"]);
        home.git("repo", &["fetch", "-q"]);
        home
    }

    fn dir(&self, sub: &str) -> PathBuf {
        self.0.join(sub)
    }

    /// Adds to the home's own git configuration. It is written as a file, never with
    /// `git config --global`: that command writes to the real `$XDG_CONFIG_HOME/git/config` of
    /// whoever runs the tests when the home has no `.gitconfig` yet.
    fn configure(&self, text: &str) {
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.0.join(".gitconfig"))
            .unwrap();
        file.write_all(text.as_bytes()).unwrap();
    }

    /// Points a command at this home and at nothing of the person who runs the tests: their
    /// global git configuration is neither read nor written.
    fn isolate<'a>(&self, command: &'a mut Command) -> &'a mut Command {
        command
            .env("HOME", &self.0)
            .env("XDG_CONFIG_HOME", self.0.join(".config"))
            .env("GIT_CONFIG_GLOBAL", self.0.join(".gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_CONFIG_COUNT")
    }

    fn git(&self, sub: &str, arguments: &[&str]) {
        let mut git = Command::new("git");
        let status = self
            .isolate(&mut git)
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
        let mut bash = Command::new("bash");
        let mut bash = self
            .isolate(&mut bash)
            .arg("-s")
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
fn a_home_that_cannot_be_searched_is_work() {
    let missing = Home(std::env::temp_dir().join(format!("kitchen-work-check-missing-{}", std::process::id())));
    assert!(!exists(&missing.0));
    assert_eq!(missing.work(), NOT_PUSHED);

    let home = Home::new();
    assert_eq!(home.work(), CLEAN);
    let locked = home.dir("locked");
    fs::create_dir_all(locked.join("inner")).unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    let work = home.work();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(work, NOT_PUSHED);
}

#[test]
fn a_file_git_was_told_not_to_show_is_work() {
    let home = Home::new();
    home.configure("[status]\n\tshowUntrackedFiles = no\n");
    assert_eq!(home.work(), CLEAN);

    home.write("repo/new_module.rs", "fn main() {}");
    assert_eq!(home.work(), NOT_PUSHED);
}

#[test]
fn a_commit_pushed_to_a_remote_on_the_box_is_work() {
    let home = Home::new();
    let on_the_box = home.dir(".remotes/origin.git");
    home.git("", &["clone", "-q", on_the_box.to_str().unwrap(), "local"]);
    assert_eq!(home.work(), NOT_PUSHED);

    fs::remove_dir_all(home.dir("local")).unwrap();
    assert_eq!(home.work(), CLEAN);
    home.git(
        "",
        &[
            "clone",
            "-q",
            &format!("file://{}", on_the_box.display()),
            "by-file-url",
        ],
    );
    assert_eq!(home.work(), NOT_PUSHED);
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

    let deep = "go/src/github.com/moyn-dev/team";
    fs::create_dir_all(home.dir(deep)).unwrap();
    home.git(deep, &["clone", "-q", &format!("{REMOTE}origin.git"), "deep"]);
    assert_eq!(home.work(), CLEAN);
    home.commit(&format!("{deep}/deep"), "deep work");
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
