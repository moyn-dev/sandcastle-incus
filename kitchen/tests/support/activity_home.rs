//! A Box's home directory built from `tests/fixtures/activity/`, with one agent's native files
//! or several, and T3's database or none, and what `src/actions/activity.py` prints for it when
//! the real `python3` runs it as the sampler does.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/activity");
const SCRIPT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src/actions/activity.py");

/// An agent a Box can run, with its native files and T3's name for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Agent {
    Claude,
    Codex,
    Agy,
}

impl Agent {
    pub const ALL: [Agent; 3] = [Agent::Claude, Agent::Codex, Agent::Agy];

    /// The name the Kitchen shows, the key of the sampler's `agents`.
    pub fn name(self) -> &'static str {
        match self {
            Agent::Claude => "claude",
            Agent::Codex => "codex",
            Agent::Agy => "agy",
        }
    }

    /// The thread of `t3-providers.sql` this agent runs.
    pub fn thread(self) -> &'static str {
        match self {
            Agent::Claude => "thr-claude",
            Agent::Codex => "thr-codex",
            Agent::Agy => "thr-agy",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Agent::Claude => "Fix the build",
            Agent::Codex => "Review the diff",
            Agent::Agy => "Write the docs",
        }
    }
}

pub struct BoxHome(PathBuf);

impl BoxHome {
    /// The home of a Box that ran `agents`, through T3 when `through_t3`, else directly.
    pub fn of(name: &str, agents: &[Agent], through_t3: bool) -> BoxHome {
        let path = std::env::temp_dir().join(format!("kitchen-box-home-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        let home = BoxHome(path);
        for agent in agents {
            match agent {
                Agent::Claude => home.copy("claude-session.jsonl", ".claude/projects/-work/0b7c.jsonl"),
                Agent::Codex => home.copy(
                    "codex-rollout.jsonl",
                    ".codex/sessions/2026/12/16/rollout-2026-12-16T19-35-36-01a2805a.jsonl",
                ),
                Agent::Agy => home.sqlite(
                    "agy.sql",
                    ".gemini/antigravity-cli/conversations/b22d08c1-4d85-4c05-adcd-ca3406ac81cb.db",
                    "",
                ),
            }
        }
        if through_t3 {
            let kept = agents
                .iter()
                .map(|agent| format!("'{}'", agent.thread()))
                .collect::<Vec<_>>()
                .join(",");
            home.sqlite(
                "t3-providers.sql",
                ".t3/userdata/statev2.sqlite",
                &format!(
                    "DELETE FROM orchestration_v2_projection_threads WHERE thread_id NOT IN ({kept});
                     DELETE FROM orchestration_v2_projection_turn_items WHERE thread_id NOT IN ({kept});"
                ),
            );
        }
        home
    }

    fn file(&self, relative: &str) -> PathBuf {
        let path = self.0.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        path
    }

    fn copy(&self, fixture: &str, relative: &str) {
        fs::copy(Path::new(FIXTURES).join(fixture), self.file(relative)).unwrap();
    }

    fn sqlite(&self, fixture: &str, relative: &str, then: &str) {
        let status = Command::new("python3")
            .args([
                "-c",
                "import sqlite3, sys; c = sqlite3.connect(sys.argv[2]); \
                 c.executescript(open(sys.argv[1]).read() + sys.argv[3]); c.commit()",
            ])
            .arg(Path::new(FIXTURES).join(fixture))
            .arg(self.file(relative))
            .arg(then)
            .status()
            .unwrap();
        assert!(status.success());
    }

    /// What the sampler's `python3 -` prints on this Box.
    pub fn activity(&self) -> String {
        let mut child = Command::new("python3")
            .arg("-")
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", &self.0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("python3 runs");
        child
            .stdin
            .take()
            .unwrap()
            .write_all(&fs::read(SCRIPT).unwrap())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success() && stderr.is_empty(), "{stderr}");
        String::from_utf8(output.stdout).unwrap()
    }
}

impl Drop for BoxHome {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
