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
            .env("kitchen_proc", self.0.join("proc"))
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
        self.script(name, "#!/bin/sh\n");
    }

    fn script(&self, name: &str, text: &str) {
        self.write(&format!("bin/{name}"), text);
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

/// A /proc with kitchen-t3.service's tree as a Box has it: box.sh serve's bash, with_docker's sudo (root's, its
/// program unreadable here: a link to nowhere), node and the T3 server, whose environment holds `path` and a secret.
impl Home {
    fn t3_tree(&self, path: &str) {
        use std::os::unix::fs::symlink;
        let proc = self.0.join("proc");
        let _ = fs::remove_dir_all(&proc);
        for (pid, program, child) in [
            ("100", "/usr/bin/bash", Some("101")),
            ("101", "/nonexistent/sudo", Some("102")),
            (
                "102",
                "/home/x/.local/share/mise/installs/node/24.23.0/bin/node",
                Some("103"),
            ),
            ("103", "/home/x/.t3/runtime/versions/0.1.17/t3", None),
        ] {
            fs::create_dir_all(proc.join(pid).join("task").join(pid)).unwrap();
            symlink(program, proc.join(pid).join("exe")).unwrap();
            fs::write(
                proc.join(pid).join("task").join(pid).join("children"),
                child.map_or(String::new(), |c| format!("{c} ")),
            )
            .unwrap();
            fs::write(
                proc.join(pid).join("environ"),
                // A value with a line that looks like PATH is no PATH.
                format!("PROXY_API_KEY=sk-secret-proxy\0NOTE=x\nPATH=/evil/installs/codex/9.9.9/bin\0PATH={path}\0HOME=/home/x\0"),
            )
            .unwrap();
        }
        self.script("systemctl", "#!/bin/sh\necho 100\n");
        self.script(
            "mise",
            "#!/bin/sh\ncase \"$2\" in\n codex) echo 0.180.0 ;;\n claude) echo 2.1.336 ;;\n github:google-antigravity/antigravity-cli) echo 1.5.31 ;;\n '') printf 'codex 0.180.0\\nclaude 2.1.336\\ngithub:google-antigravity/antigravity-cli 1.5.31\\nnpm:t3 0.1.17\\n' ;;\nesac\n",
        );
    }

    /// box.sh's own t3_pinned_agents and t3_older_agents over the same /proc, run by bash.
    fn box_sh_pinned(&self) -> (String, String) {
        let script = fs::read_to_string(BOX_SH).unwrap();
        let start = script.find("t3_pinned_agents() {").unwrap();
        let end = start + script[start..].find("\n# A version as the Kitchen").unwrap();
        let output = Command::new("bash")
            .arg("-c")
            .arg(format!(
                "mise_data=$HOME/.local/share/mise\n{}\nt3_pinned_agents; echo --; t3_older_agents",
                &script[start..end]
            ))
            .env_clear()
            .env("HOME", &self.0)
            .env("PATH", format!("{}:/usr/bin:/bin", self.0.join("bin").display()))
            .env("KITCHEN_PROC", self.0.join("proc"))
            .output()
            .unwrap();
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(!text.contains("sk-secret"), "{text}");
        let (pinned, older) = text.split_once("--\n").unwrap();
        (pinned.to_owned(), older.trim().to_owned())
    }
}

#[test]
fn a_t3_started_through_its_shim_says_the_agent_clis_it_keeps_and_box_sh_reads_the_same() {
    let home = Home::new("t3-shim");
    let mise = home.0.join(".local/share/mise");
    let m = mise.display();
    home.t3_tree(&format!(
        "{h}/.kitchen-setup/box/bin:{m}/installs/claude/2.1.336:{m}/installs/codex/0.174.0/bin:{m}/installs/node/24.23.0/bin:{m}/installs/github-google-antigravity-antigravity-cli/1.5.31:{m}/shims:{m}/installs/codex/0.170.0/bin:/usr/bin",
        h = home.0.display()
    ));

    let (state, raw) = home.state();
    assert_eq!(
        raw["t3_agents"],
        serde_json::json!({"codex": "0.174.0", "claude": "2.1.336", "github:google-antigravity/antigravity-cli": "1.5.31"}),
        "the dirs before the shims, the first of each tool"
    );
    assert!(
        !raw.to_string().contains("sk-secret"),
        "nothing else of T3's environment"
    );
    let older = state.t3_older_agents();
    assert_eq!(older.len(), 1, "{older:?}");
    assert_eq!(
        (
            older[0].name.as_str(),
            older[0].running.as_str(),
            older[0].installed.as_str()
        ),
        ("Codex", "0.174.0", "0.180.0")
    );

    let (pinned, older) = home.box_sh_pinned();
    assert_eq!(
        pinned,
        "claude 2.1.336\ncodex 0.174.0\ngithub-google-antigravity-antigravity-cli 1.5.31\n"
    );
    assert_eq!(older, "Codex 0.174.0 (0.180.0 installed)");
}

#[test]
fn a_t3_box_sh_serve_started_keeps_no_agent_cli_and_no_t3_says_nothing() {
    let home = Home::new("t3-serve");
    let mise = home.0.join(".local/share/mise");
    let m = mise.display();
    home.t3_tree(&format!(
        "{h}/.kitchen-setup/box/bin:{h}/.local/bin:{m}/shims:{m}/installs/codex/0.174.0/bin:/usr/bin",
        h = home.0.display()
    ));
    let (state, raw) = home.state();
    assert_eq!(raw["t3_agents"], serde_json::json!({}), "shims first: none kept");
    assert!(state.t3_older_agents().is_empty());
    assert_eq!(home.box_sh_pinned(), (String::new(), String::new()));

    fs::remove_dir_all(home.0.join("proc/103")).unwrap();
    fs::write(home.0.join("proc/102/task/102/children"), "").unwrap();
    let (state, raw) = home.state();
    assert_eq!(raw["t3_agents"], serde_json::Value::Null, "no T3 server: not known");
    assert!(state.t3_older_agents().is_empty());
}

#[test]
fn a_mise_alias_on_t3_s_path_counts_as_the_version_it_links_to() {
    use std::os::unix::fs::symlink;
    let home = Home::new("t3-alias");
    let mise = home.0.join(".local/share/mise");
    let m = mise.display();
    fs::create_dir_all(mise.join("installs/codex/0.180.0/bin")).unwrap();
    fs::create_dir_all(mise.join("installs/claude/2.1.336")).unwrap();
    symlink("0.180.0", mise.join("installs/codex/latest")).unwrap();
    symlink("2.1.336", mise.join("installs/claude/2.1")).unwrap();
    home.t3_tree(&format!(
        "{m}/installs/codex/latest/bin:{m}/installs/claude/2.1:{m}/installs/node/latest/bin:{m}/shims:/usr/bin"
    ));

    let (state, raw) = home.state();
    assert_eq!(
        raw["t3_agents"],
        serde_json::json!({"codex": "0.180.0", "claude": "2.1.336"}),
        "the versions the aliases link to"
    );
    assert!(
        state.t3_older_agents().is_empty(),
        "the installed versions: no restart is offered"
    );
    let (pinned, older) = home.box_sh_pinned();
    assert_eq!(pinned, "codex 0.180.0\nclaude 2.1.336\n");
    assert_eq!(older, "");
}

#[test]
fn the_models_t3_says_wait_for_an_update_are_said_with_nothing_else_of_t3_s_caches() {
    let home = Home::new("waiting");
    let (state, _) = home.state();
    assert_eq!(state.waiting_models, Some(Vec::new()), "no caches dir: none waits");

    home.write(
        ".t3/caches/codex.json",
        r#"{"version":"0.174.0","checkedAt":"2026-12-24T14:37:19.771Z","auth":{"token":"sk-secret-auth"},
            "versionAdvisory":{"status":"behind"},
            "updateRequiredModels":[
              {"slug":"gpt-6.3-astra","name":"GPT-6.3 Astra","minVersion":"0.177.3","extra":"sk-secret-extra"},
              {"slug":"no-version","name":"x"},
              "not an object"
            ]}"#,
    );
    home.write(
        ".t3/caches/claudeAgent.json",
        r#"{"version":"2.1.358","checkedAt":"2026-12-24T14:37:19.806Z","auth":{"key":"sk-secret-claude"}}"#,
    );
    home.write(".t3/caches/broken.json", "{not json");
    home.write(".t3/caches/notes.txt", "ignored");
    let long = "m".repeat(500);
    let many: Vec<String> = (0..70)
        .map(|n| format!(r#"{{"slug":"s{n}","name":"{long}","minVersion":"1.0.{n}"}}"#))
        .collect();
    home.write(
        ".t3/caches/pi.json",
        &format!(r#"{{"version":"1","updateRequiredModels":[{}]}}"#, many.join(",")),
    );

    let (state, raw) = home.state();
    let text = raw["waiting_models"].to_string();
    assert!(!text.contains("sk-secret"), "{text}");
    assert!(!text.contains("versionAdvisory") && !text.contains("auth"), "{text}");
    let waiting = state.waiting_models.unwrap();
    let providers: Vec<&str> = waiting.iter().map(|p| p.provider.as_str()).collect();
    assert_eq!(
        providers,
        ["claudeAgent", "codex", "pi"],
        "a file that does not parse is left out alone"
    );
    let claude = &waiting[0];
    assert!(claude.models.is_empty(), "no key: none waits");
    assert_eq!(claude.version.as_deref(), Some("2.1.358"));
    let codex = &waiting[1];
    assert_eq!(codex.checked_at.as_deref(), Some("2026-12-24T14:37:19.771Z"));
    assert_eq!(codex.models.len(), 1, "a bad entry is dropped alone");
    assert_eq!(codex.models[0].name, "GPT-6.3 Astra");
    assert_eq!(codex.models[0].min_version, "0.177.3");
    let pi = &waiting[2];
    assert_eq!(pi.models.len(), 63, "64 models in all");
    assert!(pi.models.iter().all(|model| model.name.chars().count() == 200));
}
