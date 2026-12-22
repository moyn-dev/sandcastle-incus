//! The `sc-connect` handler the Kitchen serves: the script itself, run with stand-ins for `sc` and the terminal.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use laravel::testing::prelude::*;

const SCRIPT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/resources/sc-connect/sc-connect");

/// A directory of one test's own, removed with it.
struct Home(PathBuf);

impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn stand_in(bin: &Path, name: &str, script: &str) {
    let path = bin.join(name);
    fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// A home whose `~/.local/bin`, first on the script's `PATH`, holds the installed handler, a terminal that runs its
/// command in place, and an `sc` that logs its arguments.
fn home(test: &str, sc: &str) -> Home {
    let home = Home(std::env::temp_dir().join(format!("sc-connect-{}-{test}", std::process::id())));
    let bin = home.0.join(".local/bin");
    fs::create_dir_all(&bin).unwrap();
    stand_in(&bin, "uname", "echo Linux");
    stand_in(&bin, "xdg-terminal-exec", "exec \"$@\"");
    stand_in(&bin, "zenity", "exit 0");
    stand_in(&bin, "sc", &format!("printf '%s\\n' \"$@\" > \"$HOME/sc-args\"; {sc}"));
    stand_in(&bin, "sc-connect", &format!("exec bash '{SCRIPT}' \"$@\""));
    home
}

fn open(home: &Home, link: &str) -> Output {
    Command::new("bash")
        .args([SCRIPT, link])
        .env("HOME", &home.0)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

#[test]
fn a_link_opens_a_terminal_that_connects_to_the_box() {
    let home = home("opens", "exit 0");
    let output = open(&home, "sc-connect://gutemine/moyn/boxes/bob-kitchen-7");

    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        fs::read_to_string(home.0.join("sc-args")).unwrap(),
        "connect\n/gutemine/moyn/boxes/bob-kitchen-7\n"
    );
}

#[test]
fn a_link_that_is_not_a_machine_path_runs_nothing() {
    for link in [
        "sc-connect://gutemine/moyn/boxes",
        "sc-connect://gutemine/moyn/boxes/box/more",
        "sc-connect://gutemine/moyn/boxes/*",
        "sc-connect://gutemine/moyn/../box",
        "sc-connect://gutemine/moyn/boxes/--yes",
        "sc-connect://gutemine/moyn/boxes/box;id",
        "sc-connect://gutemine/moyn/boxes/$(id)",
        "sc-connect://gutemine/moyn/boxes/box?x=1",
        "sc-connect://gutemine/moyn/boxes/box\nid",
        "https://gutemine/moyn/boxes/box",
    ] {
        let home = home("refuses", "exit 0");
        let output = open(&home, link);
        assert!(!output.status.success(), "{link}");
        assert!(!home.0.join("sc-args").exists(), "{link} reached sc");
    }
}

#[test]
fn a_failed_connect_keeps_the_terminal_open_to_read_why() {
    let home = home("fails", "echo 'no such machine' >&2; exit 1");
    let output = open(&home, "sc-connect://gutemine/moyn/boxes/bob-kitchen-7");

    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("no such machine"));
}

#[laravel::test]
async fn the_kitchen_serves_the_handler(app: Application) -> laravel::Result<()> {
    app.get("/sc-connect")
        .await
        .assert_ok()
        .assert_header("content-disposition", "attachment; filename=\"sc-connect\"")
        .assert_see("sc-connect install");

    Ok(())
}
