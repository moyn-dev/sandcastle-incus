//! `src/actions/box_state.py`, what a Box says of itself for the relaunch preview (#548), run with
//! the real `python3` against a home directory with Claude Code's, Codex's and agy's plugins and
//! skills, as `box.sh` leaves them. It reads and writes nothing else.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use app::actions::box_changes::state::{BoxState, Choice, Harness};
use serde_json::Value;

const SCRIPT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src/actions/box_state.py");
const BOX_SH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../images/box/box.sh");

struct Home(PathBuf);

impl Home {
    fn new(name: &str) -> Home {
        let path = std::env::temp_dir().join(format!("kitchen-box-state-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Home(path)
    }

    fn write(&self, relative: &str, text: &str) {
        let path = self.0.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    /// The script's answer, with no `mise` on the path and no T3 that answers.
    fn state(&self) -> (BoxState, Value) {
        let output = Command::new(python3())
            .arg("-")
            .stdin(fs::File::open(SCRIPT).unwrap())
            .stdout(Stdio::piped())
            .env_clear()
            .env("HOME", &self.0)
            .env("PATH", self.0.join("bin"))
            .env("kitchen_skills", "sandcastle github-access")
            .env("kitchen_t3_origin", "http://127.0.0.1:9")
            .output()
            .unwrap();
        let text = String::from_utf8(output.stdout).unwrap();
        let raw: Value = serde_json::from_str(text.strip_prefix("Box: ").unwrap().trim()).unwrap();
        (BoxState::parse(&text).expect("a state"), raw)
    }

    /// box.sh's own skill_version of a directory, run by bash.
    fn box_sh_version(&self, relative: &str, marker: &str) -> String {
        let script = fs::read_to_string(BOX_SH).unwrap();
        let start = script.find("skill_version() {").unwrap();
        let end = start + script[start..].find("\n}\n").unwrap() + 3;
        let output = Command::new("bash")
            .arg("-c")
            .arg(format!("{}\nskill_version \"$1\" \"$2\"", &script[start..end]))
            .arg("bash")
            .arg(self.0.join(relative))
            .arg(marker)
            .output()
            .unwrap();
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    fn executable(&self, name: &str) {
        self.write(&format!("bin/{name}"), "#!/bin/sh\n");
        let path = self.0.join("bin").join(name);
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
}

/// `python3` found on the test's own `PATH`: the script runs with a `PATH` of the home's `bin`.
fn python3() -> PathBuf {
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .map(|directory| directory.join("python3"))
        .find(|path| path.is_file())
        .expect("python3 on PATH")
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_box_says_its_plugins_skills_and_files_for_every_agent() {
    let home = Home::new("agents");
    for agent in ["claude", "codex", "agy"] {
        home.executable(agent);
    }
    home.write(
        ".claude/plugins/installed_plugins.json",
        r#"{"plugins":{"pstack@pstack-claude":[{"version":"1.0.0"}]}}"#,
    );
    fs::create_dir_all(home.0.join(".codex/plugins/cache/pstack-claude/pstack/0.9.188")).unwrap();
    fs::create_dir_all(home.0.join(".codex/plugins/cache/pstack-claude/pstack/1.0.1")).unwrap();
    home.write(".kitchen-setup/plugins/agy-pstack", "1.0.1\n");
    home.write(
        ".kitchen-setup/plugins/claude-tstack",
        "b4260d887cf22bd26617cdf86847138577d46414\ncouncil\n",
    );
    home.write(".kitchen-setup/box/session.md", "Be kind.\n");
    home.write(".kitchen-setup/box/skills/github-access/SKILL.md", "sent\n");
    home.write(".kitchen-setup/box/.mise/locks/x", "mise's own\n");
    home.write(
        ".kitchen-setup/kitchen-setup.toml",
        "[agents]\nplugins = [\"pstack\"]\n",
    );
    home.write(".claude/skills/github-access/SKILL.md", "edited\n");
    home.write(".codex/skills/github-access/SKILL.md", "sent\n");
    home.write(".gemini/config/skills/github-access/SKILL.md", "sent\n");
    home.write(".claude/skills/sandcastle/SKILL.md", "mine\n");
    home.write(".codex/skills/sandcastle/SKILL.md", "managed\n");
    home.write(".codex/skills/sandcastle/.sc-skill-version", "version=1\n");

    let (state, raw) = home.state();

    assert_eq!(state.agents, Harness::ALL);
    assert_eq!(raw["tools"], Value::Null, "no mise: the tools are not known, not empty");
    assert_eq!(state.t3_running, None);
    assert_eq!(
        state.plugins.claude.unwrap()["pstack@pstack-claude"].as_deref(),
        Some("1.0.0")
    );
    assert_eq!(state.plugins.codex.unwrap()["pstack-claude/pstack"], "1.0.1");
    assert_eq!(state.records["agy-pstack"], "1.0.1");
    assert_eq!(
        state.records["claude-tstack"],
        "b4260d887cf22bd26617cdf86847138577d46414"
    );
    assert!(state.launched);
    assert!(state.sent.contains_key("session.md"));
    assert!(
        !state.sent.keys().any(|path| path.starts_with(".mise")),
        "mise's own files are not the Kitchen's"
    );
    assert!(state.setup.unwrap().contains("plugins = [\"pstack\"]"));
    let claude = &state.skills[&Harness::Claude]["github-access"];
    let codex = &state.skills[&Harness::Codex]["github-access"];
    assert_ne!(claude.files["SKILL.md"], codex.files["SKILL.md"]);
    assert_eq!(codex.files["SKILL.md"], state.sent["skills/github-access/SKILL.md"]);
    assert!(!state.skills[&Harness::Claude]["sandcastle"].managed);
    let managed = &state.skills[&Harness::Codex]["sandcastle"];
    assert!(managed.managed);
    assert!(
        !managed.files.contains_key(".sc-skill-version"),
        "the marker is not the skill's content"
    );
    assert!(!state.skills[&Harness::Agy].contains_key("sandcastle"));
}

#[test]
fn a_skill_set_copy_someone_changed_is_found_with_box_sh_s_own_version() {
    let home = Home::new("changed");
    home.write(".claude/skills/council/SKILL.md", "as the Box put it\n");
    home.write(".claude/skills/council/notes/a.md", "more\n");
    let version = home.box_sh_version(".claude/skills/council", ".kitchen-skill");
    assert_eq!(version.len(), 12);
    home.write(
        ".claude/skills/council/.kitchen-skill",
        &format!("# written by box/box.sh\nset=tstack\ncommit=abc\nversion={version}\n"),
    );
    home.write(".claude/skills/catch-up/SKILL.md", "first\n");
    let other = home.box_sh_version(".claude/skills/catch-up", ".kitchen-skill");
    home.write(
        ".claude/skills/catch-up/.kitchen-skill",
        &format!("set=tstack\ncommit=abc\nversion={other}\n"),
    );

    let (state, _) = home.state();
    assert_eq!(
        state.changed[&Harness::Claude],
        [],
        "both copies are as box.sh put them"
    );

    home.write(".claude/skills/catch-up/SKILL.md", "changed by someone\n");
    let (state, _) = home.state();
    let changed: Vec<(&str, &str)> = state.changed[&Harness::Claude]
        .iter()
        .map(|c| (c.set.as_str(), c.skill.as_str()))
        .collect();
    assert_eq!(changed, [("tstack", "catch-up")]);
}

#[test]
fn a_box_without_a_launch_says_so_and_nothing_breaks() {
    let home = Home::new("bare");

    let (state, _) = home.state();

    assert!(!state.launched);
    assert!(state.agents.is_empty() && state.sent.is_empty() && state.records.is_empty());
    assert_eq!(state.setup, None);
}

#[test]
fn the_packs_turned_on_or_off_on_the_box_are_said_and_a_bad_file_is_left_out() {
    let home = Home::new("packs");
    home.write(".claude/plugins/installed_plugins.json", r#"{"plugins":{}}"#);

    let (state, raw) = home.state();
    assert!(raw.get("packs").is_none(), "no file: no choice, nothing said");
    assert!(state.packs.is_empty());

    home.write(
        ".kitchen-setup/packs.json",
        r#"{"ponytail":"off","tstack":"on","pstack":"maybe","x":true,"y":["off"]}"#,
    );
    let (state, raw) = home.state();
    assert_eq!(raw["packs"], serde_json::json!({"ponytail": "off", "tstack": "on"}));
    assert_eq!(
        state.packs,
        std::collections::BTreeMap::from([("ponytail".into(), Choice::Off), ("tstack".into(), Choice::On)])
    );

    for bad in ["{not json", r#"["ponytail"]"#] {
        home.write(".kitchen-setup/packs.json", bad);
        let (state, raw) = home.state();
        assert!(raw.get("packs").is_none(), "{bad}");
        assert!(state.plugins.claude.is_some(), "the other parts are said: {bad}");
    }
}
