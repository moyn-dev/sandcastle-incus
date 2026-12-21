//! Every native agent's sessions, alone and together (#468): Claude Code's, Codex's and agy's,
//! in a home directory built from the fixtures as a Box has them. The live pages run the
//! Kitchen's own commands against that home through a stand-in `sc`, as `tests/sessions.rs`
//! does; `PACK` and `FINGERPRINT` run with bash against it; and the tar `PACK` makes is the
//! archive the archive pages and the index read. `docs/kitchen-agent-sessions-468.md` records
//! the results per combination.

mod support;

use std::path::{Path, PathBuf};
use std::process::Command;

use app::actions::agent_sessions::index;
use app::actions::box_tar::{FINGERPRINT, PACK};
use app::models::{Agent, AgentSession, BoxRecord, User};
use laravel::model::create;
use laravel::storage;
use laravel::testing::prelude::*;
use serde_json::Value;
use support::sessions::{SUBAGENT, keep};

const SIMULATE_TOKEN: &str = "e2e-shared-secret";
const PROJECT: &str = "/sc/acme/boxes";
const BOX: &str = "bob-kitchen-7";
const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
const WORDS: &str = "correct horse battery staple";

const CLAUDE_ID: &str = "s-1";
const CODEX_ID: &str = "rollout-2026-12-16T19-35-36-01a2805a";
const AGY_ID: &str = "6b83cb4a-0605-4735-9a6c-0a813c4ea44f";
const CLAUDE_FILE: &str = ".claude/projects/-home-dev-kitchen/s-1.jsonl";
const SUBAGENT_FILE: &str = ".claude/projects/-home-dev-kitchen/s-1/subagents/agent-a1.jsonl";
const CODEX_FILE: &str = ".codex/sessions/2026/12/16/rollout-2026-12-16T19-35-36-01a2805a.jsonl";
const AGY_FILE: &str = ".gemini/antigravity-cli/conversations/6b83cb4a-0605-4735-9a6c-0a813c4ea44f.db";

const STAND_IN_SC: &str = r#"#!/bin/bash
here=$(dirname "$0")
echo "$*" >> "$here/calls"
if [ "$1" = ls ]; then cat "$here/listing.json"; exit 0; fi
[ "$1 $2 $3 $4" = "connect -q /sc/acme/boxes/bob-kitchen-7 --" ] || { echo "wrong arguments: $*" >&2; exit 2; }
HOME="$here/home" bash -c "$5" || { echo "exit status $?" >&2; exit 1; }
"#;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Of {
    Claude,
    Codex,
    Agy,
}

const COMBINATIONS: [&[Of]; 4] = [
    &[Of::Claude],
    &[Of::Codex],
    &[Of::Agy],
    &[Of::Claude, Of::Codex, Of::Agy],
];

fn stand_in() -> PathBuf {
    std::env::temp_dir().join(format!("kitchen-native-agents-{}", std::process::id()))
}

fn home() -> PathBuf {
    stand_in().join("home")
}

/// A home directory with the sessions of `agents`, and nothing else.
fn build_home(at: &Path, agents: &[Of]) {
    let _ = std::fs::remove_dir_all(at);
    std::fs::create_dir_all(at).unwrap();
    let put = |relative: &str, bytes: &[u8], seconds: u64| {
        let path = at.join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, bytes).unwrap();
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(seconds))
            .unwrap();
    };
    for agent in agents {
        match agent {
            Of::Claude => {
                put(CLAUDE_FILE, &fixture("sessions/claude.jsonl"), 1_790_000_300);
                put(SUBAGENT_FILE, SUBAGENT.as_bytes(), 1_790_000_200);
            }
            Of::Codex => put(CODEX_FILE, &fixture("sessions/codex.jsonl"), 1_790_000_100),
            Of::Agy => {
                let path = at.join(AGY_FILE);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                python(&[
                    "import sqlite3, sys; c = sqlite3.connect(sys.argv[2]); c.executescript(open(sys.argv[1]).read()); c.commit()",
                    &format!("{FIXTURES}/sessions/agy.sql"),
                    path.to_str().unwrap(),
                ]);
            }
        }
    }
}

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!("{FIXTURES}/{name}")).unwrap()
}

fn python(args: &[&str]) -> String {
    let output = Command::new("python3").arg("-I").arg("-c").args(args).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap()
}

/// A protobuf length-delimited field.
fn field(number: u64, bytes: &[u8]) -> Vec<u8> {
    let mut out = varint(number << 3 | 2);
    out.extend(varint(bytes.len() as u64));
    out.extend(bytes);
    out
}

fn varint(mut value: u64) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let byte = (value & 0x7F) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return out;
        }
        out.push(byte | 0x80);
    }
}

/// agy writes a new step: the person's input `text`, as row `idx`.
fn agy_says(at: &Path, idx: u64, text: &str) {
    let payload = field(19, &field(2, text.as_bytes()));
    let hex: String = payload.iter().map(|byte| format!("{byte:02x}")).collect();
    python(&[
        "import sqlite3, sys; c = sqlite3.connect(sys.argv[1]); \
         c.execute('INSERT INTO steps (idx, step_type, status, step_payload) VALUES (?, 14, 3, ?)', (int(sys.argv[2]), bytes.fromhex(sys.argv[3]))); c.commit()",
        at.join(AGY_FILE).to_str().unwrap(),
        &idx.to_string(),
        &hex,
    ]);
}

fn kitchen() -> Application {
    let dir = stand_in();
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let sc = dir.join("sc");
    std::fs::write(&sc, STAND_IN_SC).unwrap();
    std::fs::set_permissions(&sc, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let listing = json!({ "listings": [{ "path": PROJECT, "level": "project", "entries": [
        { "name": BOX, "kind": "machine", "state": "running", "privateIP": "10.0.0.5" },
    ] }] });
    std::fs::write(dir.join("listing.json"), listing.to_string()).unwrap();

    app::testing::configure()
        .with_envs([
            ("KITCHEN_GITHUB_ORG", "moyn-dev"),
            ("KITCHEN_SC_BIN", sc.to_str().unwrap()),
            ("KITCHEN_LAUNCH_PROJECT", PROJECT),
            ("KITCHEN_SIMULATE_GITHUB_TOKEN", SIMULATE_TOKEN),
        ])
        .create()
}

async fn sign_in(app: &Application, login: &str, read: &str) -> laravel::testing::TestResponse {
    let signed_in = app
        .post("/auth/simulate")
        .form([("token", SIMULATE_TOKEN), ("login", login), ("read", read)])
        .await;
    signed_in.assert_redirect();
    signed_in
}

async fn bobs_box() -> BoxRecord {
    let bob = User::first_where(User::login.eq("bob")).await.unwrap().unwrap();
    create!(BoxRecord {
        machine: BOX,
        user_id: bob.id,
        owner: "moyn-dev",
        repo: "kitchen",
        kind: "issues",
        number: 7_u64,
        branch: "issues/7",
        launched_at: laravel::now(),
    })
    .await
    .unwrap()
}

fn box_calls() -> usize {
    std::fs::read_to_string(stand_in().join("calls"))
        .unwrap_or_default()
        .lines()
        .filter(|call| call.starts_with("connect"))
        .count()
}

/// The `(agent, id, subagent)` of each listed session, in the list's order.
fn listed(sessions: &Value) -> Vec<(String, String, bool)> {
    sessions
        .as_array()
        .unwrap()
        .iter()
        .map(|session| {
            (
                session["agent"].as_str().unwrap().to_owned(),
                session["id"].as_str().unwrap().to_owned(),
                session["subagent"].as_bool().unwrap(),
            )
        })
        .collect()
}

fn expected_listing(agents: &[Of]) -> Vec<(String, String, bool)> {
    let mut rows = Vec::new();
    for agent in [Of::Agy, Of::Claude, Of::Codex] {
        if !agents.contains(&agent) {
            continue;
        }
        match agent {
            Of::Claude => {
                rows.push(("claude".to_owned(), CLAUDE_ID.to_owned(), false));
                rows.push(("claude".to_owned(), "agent-a1".to_owned(), true));
            }
            Of::Codex => rows.push(("codex".to_owned(), CODEX_ID.to_owned(), false)),
            Of::Agy => rows.push(("agy".to_owned(), AGY_ID.to_owned(), false)),
        }
    }
    rows
}

#[laravel::test(app = kitchen)]
async fn each_agents_sessions_are_listed_alone_and_together_newest_first(app: Application) {
    let bob = sign_in(&app, "bob", "moyn-dev/kitchen").await;
    bobs_box().await;

    for agents in COMBINATIONS {
        build_home(&home(), agents);
        // agy's database was written now: it is the newest.
        let page = app.get(format!("/boxes/{BOX}/sessions")).with_cookies_from(&bob).await;
        page.assert_ok().assert_inertia().equals("error", Value::Null);
        let sessions = page.assert_inertia().prop("sessions").expect("sessions").clone();

        assert_eq!(listed(&sessions), expected_listing(agents), "{agents:?}");
    }
}

#[laravel::test(app = kitchen)]
async fn an_agy_conversation_is_read_by_row_and_followed_as_agy_writes_it(app: Application) {
    let bob = sign_in(&app, "bob", "moyn-dev/kitchen").await;
    bobs_box().await;
    build_home(&home(), &[Of::Agy]);
    let path = format!("/boxes/{BOX}/sessions/{AGY_ID}?agent=agy");

    let page = app.get(&path).with_cookies_from(&bob).await;
    page.assert_ok()
        .assert_inertia()
        .component("Boxes/Session")
        .equals("agent", "agy")
        .equals("session", AGY_ID)
        .equals("chunk.from", 0)
        .equals("chunk.to", 11)
        .equals("chunk.size", 11)
        .has_count("chunk.entries", 10)
        .equals("chunk.entries.0.kind", "prompt")
        .equals("chunk.entries.1.kind", "tool")
        .equals("chunk.entries.1.name", "run_command")
        .equals("chunk.entries.1.text", "cat note.txt")
        .equals("chunk.entries.4.kind", "result")
        .equals("chunk.entries.4.error", true)
        .equals("chunk.entries.6.text", "file does not exist")
        .equals("chunk.entries.9.kind", "reply");

    // From a row: the steps from there on.
    app.get(format!("{path}&from=7"))
        .with_cookies_from(&bob)
        .await
        .assert_ok()
        .assert_inertia()
        .equals("chunk.from", 7)
        .equals("chunk.to", 11)
        .has_count("chunk.entries", 4)
        .equals("chunk.entries.0.kind", "result")
        .equals("chunk.entries.0.name", "read_file");

    // agy writes a step: the next read from where the last ended shows it alone.
    agy_says(&home(), 11, "and now the next step");
    app.get(format!("{path}&from=11"))
        .with_cookies_from(&bob)
        .await
        .assert_ok()
        .assert_inertia()
        .equals("chunk.from", 11)
        .equals("chunk.to", 12)
        .equals("chunk.size", 12)
        .has_count("chunk.entries", 1)
        .equals("chunk.entries.0.text", "and now the next step");
}

#[laravel::test(app = kitchen)]
async fn a_codex_session_is_read_live_and_an_unknown_agent_is_a_404(app: Application) {
    let bob = sign_in(&app, "bob", "moyn-dev/kitchen").await;
    bobs_box().await;
    build_home(&home(), &[Of::Claude, Of::Codex, Of::Agy]);

    let page = app
        .get(format!("/boxes/{BOX}/sessions/{CODEX_ID}?agent=codex&from=0"))
        .with_cookies_from(&bob)
        .await;
    page.assert_ok()
        .assert_inertia()
        .equals("agent", "codex")
        .equals("chunk.from", 0);
    let entries = page.assert_inertia().prop("chunk").expect("chunk")["entries"].clone();
    assert!(
        entries
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["kind"] == "prompt"),
        "{entries}"
    );

    // A link from before agents were listed names none: it is Claude Code's session.
    app.get(format!("/boxes/{BOX}/sessions/{CLAUDE_ID}"))
        .with_cookies_from(&bob)
        .await
        .assert_ok()
        .assert_inertia()
        .equals("agent", "claude");
    // The same id under another agent is no session of that agent.
    app.get(format!("/boxes/{BOX}/sessions/{CLAUDE_ID}?agent=agy"))
        .with_cookies_from(&bob)
        .await
        .assert_not_found();
    let calls = box_calls();
    app.get(format!("/boxes/{BOX}/sessions/{CLAUDE_ID}?agent=gemini"))
        .with_cookies_from(&bob)
        .await
        .assert_not_found();
    assert_eq!(box_calls(), calls, "an unknown agent reaches no Box");
}

#[laravel::test(app = kitchen)]
async fn what_agy_wrote_is_redacted_and_shown_only_to_those_who_see_the_box(app: Application) {
    sign_in(&app, "bob", "moyn-dev/kitchen").await;
    bobs_box().await;
    let admin = User::factory().create().await.unwrap();
    app::actions::repository_secrets::set(
        &app::testing::repository("moyn-dev/kitchen"),
        &app::actions::launch::SecretName::parse("PASSPHRASE").unwrap(),
        WORDS,
        &admin,
    )
    .await
    .unwrap();
    build_home(&home(), &[Of::Agy]);
    agy_says(
        &home(),
        11,
        &format!("deploy with {WORDS} and ghu_0123456789abcdefghijABCDEFGHIJ0123"),
    );

    let carol = sign_in(&app, "carol", "").await;
    let calls = box_calls();
    for path in [
        format!("/boxes/{BOX}/sessions"),
        format!("/boxes/{BOX}/sessions/{AGY_ID}?agent=agy"),
    ] {
        app.get(path).with_cookies_from(&carol).await.assert_not_found();
    }
    assert_eq!(box_calls(), calls, "a refusal reaches no Box");

    let dana = sign_in(&app, "dana", "moyn-dev/kitchen").await;
    app.get(format!("/boxes/{BOX}/sessions/{AGY_ID}?agent=agy&from=11"))
        .with_cookies_from(&dana)
        .await
        .assert_ok()
        .assert_dont_see("correct horse")
        .assert_dont_see("ghu_")
        .assert_inertia()
        .has_count("chunk.entries", 1)
        .equals("chunk.entries.0.text", "deploy with [secret] and [secret]");
}

/// Runs `script` with bash in the home `at`, as `sc connect` runs it on a Box.
fn on_box(at: &Path, script: &str, args: &[&str]) -> String {
    let output = Command::new("bash")
        .arg("-s")
        .arg("--")
        .args(args)
        .env("HOME", at)
        .current_dir(at)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .and_then(|mut child| {
            use std::io::Write;
            child.stdin.take().unwrap().write_all(script.as_bytes())?;
            child.wait_with_output()
        })
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap()
}

fn packed(at: &Path) -> Vec<String> {
    on_box(at, &PACK, &[]);
    let listed = Command::new("tar")
        .arg("-tf")
        .arg(at.join(".kitchen-archive.tar"))
        .output()
        .unwrap();
    let mut files: Vec<String> = String::from_utf8(listed.stdout)
        .unwrap()
        .lines()
        .filter(|path| !path.ends_with('/'))
        .map(str::to_owned)
        .collect();
    files.sort();
    files
}

#[test]
fn pack_takes_every_agents_sessions_and_the_fingerprint_sees_agy_write() {
    let at = std::env::temp_dir().join(format!("kitchen-native-pack-{}", std::process::id()));
    for agents in COMBINATIONS {
        build_home(&at, agents);
        let mut want: Vec<&str> = Vec::new();
        for agent in agents {
            match agent {
                Of::Claude => want.extend([CLAUDE_FILE, SUBAGENT_FILE]),
                Of::Codex => want.push(CODEX_FILE),
                Of::Agy => want.push(AGY_FILE),
            }
        }
        want.sort();

        assert_eq!(packed(&at), want, "{agents:?}");
    }

    // The packed conversation is a whole database, whatever agy had in its write-ahead log.
    let tar = at.join(".kitchen-archive.tar");
    let out = at.join("unpacked");
    std::fs::create_dir_all(&out).unwrap();
    assert!(
        Command::new("tar")
            .arg("-xf")
            .arg(&tar)
            .arg("-C")
            .arg(&out)
            .status()
            .unwrap()
            .success()
    );
    let rows = python(&[
        "import sqlite3, sys; print(sqlite3.connect(sys.argv[1]).execute('SELECT count(*) FROM steps').fetchone()[0])",
        out.join(AGY_FILE).to_str().unwrap(),
    ]);
    assert_eq!(rows.trim(), "11");

    let before = on_box(&at, &FINGERPRINT, &[]);
    assert_eq!(on_box(&at, &FINGERPRINT, &[]), before, "nothing changed");
    std::thread::sleep(std::time::Duration::from_millis(20));
    agy_says(&at, 11, "one more step");
    assert_ne!(on_box(&at, &FINGERPRINT, &[]), before, "agy wrote a step");

    build_home(&at, &[]);
    assert_eq!(on_box(&at, &FINGERPRINT, &[]).trim(), "none");
    let _ = std::fs::remove_dir_all(&at);
}

/// The tar `PACK` makes of a home with `agents`.
fn archive_of(agents: &[Of]) -> Vec<u8> {
    let at = std::env::temp_dir().join(format!("kitchen-native-archive-{}", std::process::id()));
    build_home(&at, agents);
    on_box(&at, &PACK, &[]);
    let tar = std::fs::read(at.join(".kitchen-archive.tar")).unwrap();
    let _ = std::fs::remove_dir_all(&at);
    tar
}

fn lena() -> support::cli::Person {
    support::cli::Person::new("lena").writes("moyn-dev/kitchen")
}

#[laravel::test(app = support::cli::simulated_app)]
async fn an_archive_shows_and_indexes_each_agents_sessions(app: Application) -> laravel::Result<()> {
    let session = support::cli::sign_in(&app, &lena()).await;
    let disk = storage::fake("local")?;

    for (number, agents) in COMBINATIONS.into_iter().enumerate() {
        let mut archive = support::cli::deleted_archive("lena", "kitchen", number as u64 + 1).await?;
        keep(&disk, &mut archive, &archive_of(agents)).await?;

        let page = app
            .get(format!("/archives/{}", archive.id))
            .with_cookies_from(&session)
            .await;
        page.assert_ok();
        let sessions = page.assert_inertia().prop("sessions").expect("sessions").clone();
        let mut shown = listed(&sessions);
        shown.sort();
        let mut want = expected_listing(agents);
        want.sort();
        assert_eq!(shown, want, "{agents:?}");

        if agents.contains(&Of::Agy) {
            app.get(format!("/archives/{}/sessions/{AGY_ID}?agent=agy", archive.id))
                .with_cookies_from(&session)
                .await
                .assert_ok()
                .assert_inertia()
                .component("Archives/Session")
                .equals("agent", "agy")
                .has_count("entries", 10)
                .equals("entries.1.name", "run_command");
            // Claude Code's session page, as linked before agents were listed, does not open it.
            app.get(format!("/archives/{}/sessions/{AGY_ID}", archive.id))
                .with_cookies_from(&session)
                .await
                .assert_not_found();
        }

        index::archive_sessions(&archive).await?;
        let mut indexed: Vec<(Agent, String)> = AgentSession::query()
            .filter(AgentSession::archive_id.eq(archive.id))
            .get()
            .await?
            .into_iter()
            .map(|session| (session.agent, session.session_key))
            .collect();
        indexed.sort_by_key(|(agent, key)| (agent.word(), key.clone()));
        let mut want: Vec<(Agent, String)> = Vec::new();
        for agent in agents {
            match agent {
                Of::Claude => want.extend([
                    (Agent::Claude, "agent-a1".to_owned()),
                    (Agent::Claude, CLAUDE_ID.to_owned()),
                ]),
                Of::Codex => want.push((Agent::Codex, "01a2805a-60b2-7480-a974-0625b714b290".to_owned())),
                Of::Agy => want.push((Agent::Agy, AGY_ID.to_owned())),
            }
        }
        want.sort_by_key(|(agent, key)| (agent.word(), key.clone()));
        assert_eq!(indexed, want, "{agents:?}");
    }

    let agy = AgentSession::first_where(AgentSession::agent.eq(Agent::Agy))
        .await?
        .expect("agy's session");
    assert_eq!((agy.prompts, agy.tool_calls, agy.tool_errors), (1, 4, 2));
    assert!(agy.title.as_deref().unwrap().starts_with("Do these steps in order"));

    // Statistics: the session's page reads its transcript from the archive.
    let detail = app
        .get(format!("/stats/sessions/{}", agy.id))
        .with_cookies_from(&session)
        .await;
    detail.assert_ok().assert_inertia().equals("session.agent", "agy");
    let chunk = detail.assert_inertia().prop("chunk").expect("chunk").clone();
    assert_eq!(chunk["size"], 11, "{chunk}");
    assert_eq!(chunk["entries"].as_array().unwrap().len(), 10, "{chunk}");

    Ok(())
}
