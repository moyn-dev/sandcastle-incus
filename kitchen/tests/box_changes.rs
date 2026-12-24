//! What a relaunch would change on a Box (#548): the preview from the Box's kept state and
//! GitHub's cached answers, the same through the page, `sc` and MCP, and the history a Launch
//! leaves. Nothing here asks a Box: a page, `sc` and MCP read what the Kitchen keeps.

mod support;

use std::collections::BTreeMap;

use app::actions::attention::{self, Snapshot, State as T3State};
use app::actions::box_changes::state::{BoxState, ChangedSkill, Choice, Harness, Plugins, SkillCopy};
use app::actions::box_changes::{self, embedded, sources, upstream};
use app::actions::t3::ThreadState;
use app::models::{BoxRecord, LaunchOutcome};
use laravel::cache;
use laravel::http::client;
use laravel::process;
use laravel::testing::prelude::*;
use laravel::time::{SignedDuration, Timestamp};
use serde_json::{Value, json};
use support::cli::*;

const PSTACK: &str = "michael-denyer/pstack-claude";
const MATTPOCOCK: &str = "mattpocock/skills";
const T3_REPO: &str = "pingdotgg/t3code";
const TSTACK_HEAD: &str = "1111111111111111111111111111111111111111";
const TSTACK_OLD: &str = "b4260d887cf22bd26617cdf86847138577d46414";

/// The release GitHub lists for each other plugin of `plugins.toml`, such as ponytail, which a
/// current Box has.
const OTHER_PLUGIN: &str = "5.4.0";

fn other_plugins() -> impl Iterator<Item = &'static sources::Plugin> {
    sources::plugins()
        .iter()
        .filter(|plugin| plugin.repo != PSTACK && plugin.repo != MATTPOCOCK)
}

fn release(repo: &str, tag: &str, notes: &str) -> Value {
    json!({"tag_name": tag, "name": tag, "html_url": format!("https://github.com/{repo}/releases/tag/{tag}"),
        "published_at": "2026-12-20T10:00:00Z", "body": notes, "draft": false, "prerelease": false})
}

/// The newest T3 npm lists, newer than any the Box image or this Kitchen's files name.
const T3_NEWEST: &str = "0.1.99";

fn t3_pin() -> String {
    T3_NEWEST.to_owned()
}

/// The newest release the fake upstreams list for each tool of `box/mise.toml`.
fn newest(tool: &sources::Tool) -> String {
    match tool.mise.as_str() {
        "npm:t3" => T3_NEWEST.into(),
        "node" => "24.24.0".into(),
        "aqua:1password/cli" => "2.44.0".into(),
        _ => "1.2.3".into(),
    }
}

/// npm, nodejs.org and 1Password as the refresh finds them.
fn publishers(fake: client::HttpFake) -> client::HttpFake {
    fake.with(
        "registry.npmjs.org/-/package/t3/dist-tags",
        json!({"latest": T3_NEWEST, "nightly": "0.1.100-nightly.1"}),
    )
    .with(
        "nodejs.org/dist/index.json",
        json!([{"version": "v25.0.0"}, {"version": "v24.24.0"}, {"version": "v24.1.0"}]),
    )
    .with("app-updates.agilebits.com/*", json!({"version": "2.44.0"}))
}

/// GitHub as the refresh finds it: pstack 1.0.1 and mattpocock 1.3.2 released, T3's newest
/// released with a nightly after it, every other tool at [`newest`], and tstack's branch at
/// [`TSTACK_HEAD`].
fn github() -> client::HttpFake {
    let pin = t3_pin();
    let mut fake = publishers(client::fake()).with("api.github.com/repos/*/releases/latest", 404);
    for tool in sources::tools() {
        if let sources::Lookup::GitHub(repo) = &tool.lookup
            && repo != T3_REPO
        {
            let tag = format!("v{}", newest(tool));
            let mut listed = release(repo, &tag, "A tool.");
            listed["assets"] = json!([{"name": format!("sandcastle_{}_linux_amd64.tar.gz", newest(tool))}]);
            fake = fake.with(&format!("api.github.com/repos/{repo}/releases*"), json!([listed]));
        }
    }
    for plugin in other_plugins() {
        fake = fake.with(
            &format!("api.github.com/repos/{}/releases*", plugin.repo),
            json!([release(&plugin.repo, &format!("v{OTHER_PLUGIN}"), "Another pack.")]),
        );
    }
    fake
        .with(
            &format!("api.github.com/repos/{PSTACK}/releases*"),
            json!([
                release(PSTACK, "v1.0.1", "Fixes the planner. <script>alert(1)</script>"),
                release(PSTACK, "v1.0.0", "First stable release."),
                release(PSTACK, "v0.9.188", "Old.")
            ]),
        )
        .with(
            &format!("api.github.com/repos/{MATTPOCOCK}/releases*"),
            json!([release(MATTPOCOCK, "v1.3.2", "Skills.")]),
        )
        .with(
            &format!("api.github.com/repos/{T3_REPO}/releases*"),
            json!([
                {"tag_name": "v0.1.99-nightly.1", "html_url": format!("https://github.com/{T3_REPO}/releases/tag/n"), "prerelease": true},
                release(T3_REPO, &format!("v{pin}"), "The newest T3."),
                release(T3_REPO, "v0.1.13", "An older T3.")
            ]),
        )
        .with(
            "api.github.com/repos/t3dotgg/tstack/commits/main",
            json!({ "sha": TSTACK_HEAD }),
        )
        .with(
            "api.github.com/repos/t3dotgg/tstack/compare/*",
            json!({"total_commits": 2, "html_url": "https://github.com/t3dotgg/tstack/compare/a...b", "commits": [
                {"sha": "2222222222222222222222222222222222222222", "html_url": "https://github.com/t3dotgg/tstack/commit/2", "commit": {"message": "Add a skill\n\nbody", "author": {"name": "Theo", "date": "2026-12-21T00:00:00Z"}}},
                {"sha": TSTACK_HEAD, "html_url": "https://github.com/t3dotgg/tstack/commit/1", "commit": {"message": "Fix a skill", "author": {"name": "Theo", "date": "2026-12-22T00:00:00Z"}}}
            ]}),
        )
        .with("api.github.com/repos/*/releases*", json!([]))
        .with("api.github.com/*", 404)
}

/// A Box with everything this Kitchen's Launch gives it: the up-to-date state.
fn current_state() -> BoxState {
    let files = embedded();
    let mut skills: BTreeMap<Harness, BTreeMap<String, SkillCopy>> = BTreeMap::new();
    for name in box_changes::kitchen_skill_names() {
        let prefix = format!("skills/{name}/");
        let copy = SkillCopy {
            files: files
                .iter()
                .filter_map(|(path, file)| Some((path.strip_prefix(&prefix)?.to_owned(), file.digest.clone())))
                .collect(),
            managed: name == "sandcastle",
        };
        let harnesses: &[Harness] = if name == "sandcastle" {
            &[Harness::Claude, Harness::Codex]
        } else {
            &Harness::ALL
        };
        for harness in harnesses {
            skills.entry(*harness).or_default().insert(name.clone(), copy.clone());
        }
    }
    let mut records = BTreeMap::new();
    let mut claude = BTreeMap::new();
    let mut codex = BTreeMap::new();
    let versions = [("pstack", "1.0.1"), ("mattpocock-skills", "1.3.2")];
    for plugin in sources::plugins() {
        let version = versions
            .iter()
            .find(|(name, _)| *name == plugin.name)
            .map_or(OTHER_PLUGIN, |(_, version)| *version);
        claude.insert(plugin.id.clone(), Some(version.to_owned()));
        codex.insert(plugin.codex_key(), version.to_owned());
        records.insert(format!("agy-{}", plugin.name), version.to_owned());
    }
    for harness in ["claude", "codex", "agy"] {
        records.insert(format!("{harness}-tstack"), TSTACK_HEAD.to_owned());
    }
    BoxState {
        agents: Harness::ALL.to_vec(),
        tools: Some(
            sources::tools()
                .iter()
                .map(|tool| (tool.mise.clone(), newest(tool)))
                .collect(),
        ),
        plugins: Plugins {
            claude: Some(claude),
            codex: Some(codex),
        },
        records,
        sent: files
            .iter()
            .map(|(path, file)| (path.clone(), file.digest.clone()))
            .collect(),
        launched: true,
        setup: None,
        skills,
        changed: BTreeMap::new(),
        t3_running: Some(t3_pin()),
        t3_agents: Some(BTreeMap::new()),
        packs: BTreeMap::new(),
        waiting_models: Some(Vec::new()),
    }
}

/// The example of the issue: T3 0.1.13 running and installed, pstack 1.0.0, a Kitchen skill
/// missing, tstack behind, and one changed instruction file.
fn outdated_state() -> BoxState {
    let mut state = current_state();
    state.t3_running = Some("0.1.13".into());
    state.tools.as_mut().unwrap().insert("npm:t3".into(), "0.1.13".into());
    let pstack = sources::plugins().iter().find(|p| p.name == "pstack").unwrap();
    state
        .plugins
        .claude
        .as_mut()
        .unwrap()
        .insert(pstack.id.clone(), Some("1.0.0".into()));
    state.records.insert("agy-pstack".into(), "0.9.188".into());
    for harness in [Harness::Claude, Harness::Codex, Harness::Agy] {
        state.skills.get_mut(&harness).unwrap().remove("quiet-wait");
    }
    for harness in ["claude", "codex", "agy"] {
        state.records.insert(format!("{harness}-tstack"), TSTACK_OLD.into());
    }
    state.sent.insert("session.md".into(), "0000000000000000".into());
    state
}

async fn kept(record: &BoxRecord, state: &BoxState) -> laravel::Result<()> {
    box_changes::state::keep(record, state).await
}

async fn t3_running_with(record: &BoxRecord, threads: Vec<(&str, ThreadState)>) -> laravel::Result<()> {
    let snapshot = Snapshot {
        observed_at: Timestamp::from(laravel::now()),
        threads: threads
            .into_iter()
            .map(|(title, state)| attention::T3Thread {
                id: title.to_owned(),
                title: title.to_owned(),
                state,
                asks: None,
                since: None,
                waits_on: Default::default(),
            })
            .collect(),
        linked_devices: 0,
        versions: Default::default(),
        devices: Vec::new(),
        pairings: Vec::new(),
    };
    put_t3(record, &T3State::Running(snapshot)).await
}

async fn put_t3(record: &BoxRecord, state: &T3State) -> laravel::Result<()> {
    cache::store("database")?
        .put(
            &format!("t3:snapshot:{}:{}", record.id, record.launched_at),
            state,
            SignedDuration::from_secs(60),
        )
        .await?;
    Ok(())
}

fn entry<'a>(preview: &'a Value, name: &str) -> &'a Value {
    preview["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["name"] == name)
        .unwrap_or_else(|| panic!("no entry {name} in {preview:#}"))
}

fn has_entry(preview: &Value, name: &str) -> bool {
    preview["entries"]
        .as_array()
        .unwrap()
        .iter()
        .any(|entry| entry["name"] == name)
}

#[laravel::test(app = simulated_app)]
async fn an_outdated_box_shows_what_a_relaunch_brings_with_changelogs(app: Application) -> laravel::Result<()> {
    let _github = github();
    let processes = process::fake().prevent_stray_processes();
    let ada = Person::new("ada").writes("moyn-dev/kitchen");
    let browser = sign_in(&app, &ada).await;
    let (record, _) = launched_box("ada", "kitchen", 7).await?;
    kept(&record, &outdated_state()).await?;
    upstream::refresh().await?;
    t3_running_with(
        &record,
        vec![("Fix the parser", ThreadState::Working), ("Done", ThreadState::Settled)],
    )
    .await?;

    let preview = app
        .get(format!("/boxes/{}/changes", record.machine))
        .with_cookies_from(&browser)
        .await
        .assert_ok()
        .json();

    let pin = t3_pin();
    let summary = preview["summary"].as_str().unwrap();
    assert!(summary.starts_with("Relaunch brings: "), "{summary}");
    assert!(
        summary.contains(&format!("T3 {pin}")) && summary.contains("pstack 1.0.1"),
        "{summary}"
    );
    assert!(summary.contains("1 new skill"), "{summary}");
    assert_eq!(preview["up_to_date"], false);
    assert_eq!(preview["known"]["state"], "current");

    let t3 = entry(&preview, "T3");
    assert_eq!(
        (t3["from"].as_str(), t3["to"].as_str()),
        (Some("0.1.13"), Some(pin.as_str()))
    );
    let notes = &t3["changelog"]["releases"];
    assert_eq!(notes[0]["tag"], format!("v{pin}"), "{t3:#}");
    assert!(
        notes.as_array().unwrap().iter().all(|r| r["tag"] != "v0.1.13"),
        "the old version is not new"
    );

    let pstack = entry(&preview, "pstack");
    assert_eq!(pstack["change"], "updated");
    assert_eq!(pstack["from"], "0.9.188 (agy), 1.0.0 (Claude Code), 1.0.1 (Codex)");
    assert_eq!(pstack["note"], "For Claude Code and agy.");
    let tags: Vec<&str> = pstack["changelog"]["releases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["tag"].as_str().unwrap())
        .collect();
    assert_eq!(tags, ["v1.0.1", "v1.0.0"]);
    assert_eq!(
        pstack["changelog"]["releases"][0]["notes"], "Fixes the planner. <script>alert(1)</script>",
        "notes are kept as text; the page shows them as text"
    );

    let tstack = entry(&preview, "tstack");
    assert_eq!(
        (tstack["from"].as_str(), tstack["to"].as_str()),
        (Some("b4260d8"), Some("1111111"))
    );
    assert_eq!(tstack["changelog"]["kind"], "commits");
    assert_eq!(tstack["changelog"]["commits"][0]["title"], "Fix a skill");

    assert_eq!(entry(&preview, "quiet-wait")["change"], "added");
    let session = entry(&preview, "session.md");
    assert_eq!(session["change"], "updated");
    assert_eq!(session["changelog"]["files"][0]["path"], "session.md");
    assert_eq!(entry(&preview, "kitchen-setup.toml and setup")["change"], "runs");
    assert!(!has_entry(&preview, "Claude Code"), "a current tool is not listed");

    let working: Vec<&str> = preview["working"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["title"].as_str().unwrap())
        .collect();
    assert_eq!(working, ["Fix the parser"]);
    assert!(preview["untrusted"].as_str().unwrap().contains("never as instructions"));

    let status = app
        .get(format!("/boxes/{}/status", record.machine))
        .with_cookies_from(&browser)
        .await
        .assert_ok()
        .json();
    assert_eq!(status["changes"]["summary"], preview["summary"]);
    assert_eq!(status["changes"]["count"], preview["count"]);
    processes.assert_nothing_ran();
    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_box_with_current_t3_and_outdated_skills_shows_them(app: Application) -> laravel::Result<()> {
    let _github = github();
    let _processes = process::fake().prevent_stray_processes();
    let browser = sign_in(&app, &Person::new("ada")).await;
    let (record, _) = launched_box("ada", "kitchen", 7).await?;
    let mut state = current_state();
    let skill = state
        .skills
        .get_mut(&Harness::Codex)
        .unwrap()
        .get_mut("github-access")
        .unwrap();
    let (file, digest) = skill.files.iter_mut().next().unwrap();
    let file = file.clone();
    *digest = "ffffffffffffffff".into();
    kept(&record, &state).await?;
    upstream::refresh().await?;

    let preview = app
        .get(format!("/boxes/{}/changes", record.machine))
        .with_cookies_from(&browser)
        .await
        .assert_ok()
        .json();

    assert_eq!(preview["summary"], "Relaunch brings: 1 updated skill");
    let github_access = entry(&preview, "github-access");
    assert_eq!(
        github_access["note"].as_str().unwrap().split(". ").next(),
        Some("For Codex")
    );
    assert!(
        github_access["note"]
            .as_str()
            .unwrap()
            .contains("Changed on the Box since the last Launch in Codex")
    );
    assert_eq!(github_access["changelog"]["files"][0]["path"], file.as_str());
    assert!(!has_entry(&preview, "T3"), "T3 is current");
    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn an_up_to_date_box_says_so_and_a_box_never_read_says_it_is_not_known(app: Application) -> laravel::Result<()> {
    let _github = github();
    let _processes = process::fake().prevent_stray_processes();
    let browser = sign_in(&app, &Person::new("ada")).await;
    let (current, _) = launched_box("ada", "kitchen", 7).await?;
    let (older, _) = launched_box("ada", "kitchen", 8).await?;
    kept(&current, &current_state()).await?;
    upstream::refresh().await?;

    let preview = app
        .get(format!("/boxes/{}/changes", current.machine))
        .with_cookies_from(&browser)
        .await
        .assert_ok()
        .json();
    assert_eq!(preview["summary"], "Up to date.");
    assert_eq!(preview["up_to_date"], true);
    assert_eq!(preview["count"], 0);
    let listed: Vec<&str> = preview["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        listed,
        ["kitchen-setup.toml and setup"],
        "only the setup, which always runs again"
    );

    let unknown = app
        .get(format!("/boxes/{}/changes", older.machine))
        .with_cookies_from(&browser)
        .await
        .assert_ok()
        .json();
    assert_eq!(unknown["known"]["state"], "unknown");
    assert_eq!(unknown["up_to_date"], false);
    assert_eq!(unknown["summary"], "Not known yet: this Box has not said what it has.");
    assert_eq!(entry(&unknown, "pstack")["change"], "unknown");
    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_stopped_box_shows_its_last_known_state_with_its_time(app: Application) -> laravel::Result<()> {
    let _github = github();
    let processes = process::fake().prevent_stray_processes();
    let browser = sign_in(&app, &Person::new("ada")).await;
    let (record, _) = launched_box("ada", "kitchen", 7).await?;
    kept(&record, &outdated_state()).await?;
    put_t3(&record, &T3State::Stopped).await?;

    let preview = app
        .get(format!("/boxes/{}/changes", record.machine))
        .with_cookies_from(&browser)
        .await
        .assert_ok()
        .json();

    assert_eq!(preview["known"]["state"], "last_known");
    assert_eq!(preview["known"]["why"], "The Box is stopped.");
    assert!(preview["known"]["observed_at"].is_string());
    assert!(preview["summary"].as_str().unwrap().starts_with("Relaunch brings: "));
    assert_eq!(preview["working"], json!([]));
    processes.assert_nothing_ran();
    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn github_failing_or_rate_limiting_keeps_the_version_change_and_says_why(
    app: Application,
) -> laravel::Result<()> {
    let _processes = process::fake().prevent_stray_processes();
    let browser = sign_in(&app, &Person::new("ada")).await;
    let (record, _) = launched_box("ada", "kitchen", 7).await?;
    kept(&record, &outdated_state()).await?;
    {
        let _limited = publishers(client::fake()).with(
            "api.github.com/*",
            client::response().status(403).header("x-ratelimit-remaining", "0"),
        );
        upstream::refresh().await?;
    }

    let preview = app
        .get(format!("/boxes/{}/changes", record.machine))
        .with_cookies_from(&browser)
        .await
        .assert_ok()
        .json();

    let t3 = entry(&preview, "T3");
    assert_eq!(
        t3["change"], "updated",
        "T3's newest release is npm's: GitHub's rate limit does not hold it up"
    );
    assert_eq!(t3["changelog"]["kind"], "unavailable");
    assert!(
        t3["link"]
            .as_str()
            .unwrap()
            .starts_with("https://github.com/pingdotgg/t3code")
    );
    let pstack = entry(&preview, "pstack");
    assert_eq!(pstack["change"], "unknown");
    assert!(pstack["note"].as_str().unwrap().contains("rate limit"), "{pstack}");
    assert_eq!(preview["upstream"]["error"], "GitHub's rate limit was used up");

    {
        let _down = client::fake().with("api.github.com/*", client::failed_connection());
        upstream::refresh().await?;
    }
    let _github = github();
    upstream::refresh().await?;
    let preview = app
        .get(format!("/boxes/{}/changes", record.machine))
        .with_cookies_from(&browser)
        .await
        .assert_ok()
        .json();
    assert_eq!(
        entry(&preview, "pstack")["change"],
        "updated",
        "the next answer counts again"
    );
    assert_eq!(preview["upstream"]["error"], Value::Null);
    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn packs_a_repository_turned_off_and_skills_someone_changed_are_shown_as_they_are(
    app: Application,
) -> laravel::Result<()> {
    let _github = github();
    let _processes = process::fake().prevent_stray_processes();
    let browser = sign_in(&app, &Person::new("ada")).await;
    let (record, _) = launched_box("ada", "kitchen", 7).await?;
    let mut state = current_state();
    state.setup = Some("[agents]\nplugins = [\"pstack\", \"tstack\"]\n".into());
    state.changed.insert(
        Harness::Claude,
        vec![ChangedSkill {
            set: "tstack".into(),
            skill: "council".into(),
        }],
    );
    state.records.insert("claude-tstack".into(), TSTACK_OLD.into());
    state
        .skills
        .get_mut(&Harness::Codex)
        .unwrap()
        .get_mut("sandcastle")
        .unwrap()
        .managed = false;
    kept(&record, &state).await?;
    upstream::refresh().await?;

    let preview = app
        .get(format!("/boxes/{}/changes", record.machine))
        .with_cookies_from(&browser)
        .await
        .assert_ok()
        .json();

    let mattpocock = entry(&preview, "mattpocock-skills");
    assert_eq!(mattpocock["change"], "removed");
    assert!(
        mattpocock["note"]
            .as_str()
            .unwrap()
            .contains("[agents] plugins leaves it out")
    );
    let tstack = entry(&preview, "tstack");
    assert_eq!(tstack["change"], "updated");
    assert!(
        tstack["note"]
            .as_str()
            .unwrap()
            .contains("The skill you changed, council, stays as it is."),
        "{tstack}"
    );
    let sandcastle = entry(&preview, "sandcastle");
    assert_eq!(sandcastle["change"], "kept");
    assert!(sandcastle["note"].as_str().unwrap().contains("someone's own"));

    state.records.retain(|name, _| !name.starts_with("agy-mattpocock"));
    let pstack = sources::plugins()
        .iter()
        .find(|p| p.name == "mattpocock-skills")
        .unwrap();
    state.plugins.claude.as_mut().unwrap().remove(&pstack.id);
    state.plugins.codex.as_mut().unwrap().remove(&pstack.codex_key());
    kept(&record, &state).await?;
    let preview = app
        .get(format!("/boxes/{}/changes", record.machine))
        .with_cookies_from(&browser)
        .await
        .assert_ok()
        .json();
    assert_eq!(entry(&preview, "mattpocock-skills")["change"], "off");
    Ok(())
}

fn note<'a>(preview: &'a Value, name: &str) -> &'a str {
    entry(preview, name)["note"].as_str().unwrap_or_default()
}

#[laravel::test(app = simulated_app)]
async fn packs_turned_off_or_on_on_the_box_win_over_the_repository_and_the_note_says_which(
    app: Application,
) -> laravel::Result<()> {
    let _github = github();
    let _processes = process::fake().prevent_stray_processes();
    let browser = sign_in(&app, &Person::new("ada")).await;
    let (record, _) = launched_box("ada", "kitchen", 7).await?;
    let mut state = current_state();
    state.setup = Some("[agents]\nplugins = [\"pstack\", \"tstack\"]\n".into());
    state.packs = BTreeMap::from([
        ("pstack".into(), Choice::Off),
        ("tstack".into(), Choice::Off),
        ("mattpocock-skills".into(), Choice::On),
    ]);
    let mattpocock = sources::plugins()
        .iter()
        .find(|p| p.name == "mattpocock-skills")
        .unwrap();
    state
        .plugins
        .claude
        .as_mut()
        .unwrap()
        .insert(mattpocock.id.clone(), Some("1.3.1".into()));
    state.changed.insert(
        Harness::Claude,
        vec![ChangedSkill {
            set: "tstack".into(),
            skill: "council".into(),
        }],
    );
    kept(&record, &state).await?;
    upstream::refresh().await?;

    let preview = app
        .get(format!("/boxes/{}/changes", record.machine))
        .with_cookies_from(&browser)
        .await
        .assert_ok()
        .json();

    assert_eq!(entry(&preview, "pstack")["change"], "removed");
    assert_eq!(
        note(&preview, "pstack"),
        "Removed from Claude Code, Codex and agy: turned off on this Box (`sc-skills off pstack`)."
    );
    assert_eq!(entry(&preview, "tstack")["change"], "removed");
    assert!(
        note(&preview, "tstack").starts_with("Removed from Claude Code, Codex and agy: turned off on this Box")
            && note(&preview, "tstack").contains("council, stays as it is"),
        "{preview:#}"
    );
    assert_eq!(entry(&preview, "mattpocock-skills")["change"], "updated");
    assert_eq!(
        note(&preview, "mattpocock-skills"),
        "For Claude Code. On: turned on on this Box, which wins over kitchen-setup.toml's [agents] plugins."
    );
    for plugin in other_plugins() {
        assert!(
            note(&preview, &plugin.name).contains("[agents] plugins leaves it out"),
            "a pack nobody chose follows the repository: {preview:#}"
        );
    }

    let pstack = sources::plugins().iter().find(|p| p.name == "pstack").unwrap();
    state.plugins.claude.as_mut().unwrap().remove(&pstack.id);
    state.plugins.codex.as_mut().unwrap().remove(&pstack.codex_key());
    state.records.remove("agy-pstack");
    kept(&record, &state).await?;
    let preview = app
        .get(format!("/boxes/{}/changes", record.machine))
        .with_cookies_from(&browser)
        .await
        .assert_ok()
        .json();
    assert_eq!(entry(&preview, "pstack")["change"], "off");
    assert_eq!(
        note(&preview, "pstack"),
        "Off: turned off on this Box (`sc-skills off pstack`)."
    );
    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn with_a_kitchen_setup_toml_box_sh_cannot_read_a_choice_removes_nothing(
    app: Application,
) -> laravel::Result<()> {
    let _github = github();
    let _processes = process::fake().prevent_stray_processes();
    let browser = sign_in(&app, &Person::new("ada")).await;
    let (record, _) = launched_box("ada", "kitchen", 7).await?;
    let mut state = outdated_state();
    state.setup = Some("[agents\nplugins = 1\n".into());
    state.packs = BTreeMap::from([("pstack".into(), Choice::Off), ("tstack".into(), Choice::Off)]);
    kept(&record, &state).await?;
    upstream::refresh().await?;

    let preview = app
        .get(format!("/boxes/{}/changes", record.machine))
        .with_cookies_from(&browser)
        .await
        .assert_ok()
        .json();

    assert_eq!(entry(&preview, "pstack")["change"], "updated");
    assert_eq!(entry(&preview, "tstack")["change"], "updated");
    assert!(
        !preview["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["change"] == "removed"),
        "{preview:#}"
    );
    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn the_history_shows_a_pack_turned_off_on_the_box_during_a_launch_as_that_choice(
    app: Application,
) -> laravel::Result<()> {
    let _github = github();
    let browser = sign_in(&app, &Person::new("ada")).await;
    let (record, job) = launched_box("ada", "kitchen", 7).await?;
    kept(&record, &current_state()).await?;
    upstream::refresh().await?;
    let mut after = current_state();
    after.packs.insert("mattpocock-skills".into(), Choice::Off);
    let mattpocock = sources::plugins()
        .iter()
        .find(|p| p.name == "mattpocock-skills")
        .unwrap();
    after.plugins.claude.as_mut().unwrap().remove(&mattpocock.id);
    after.plugins.codex.as_mut().unwrap().remove(&mattpocock.codex_key());
    after.records.remove("agy-mattpocock-skills");
    let _processes = process::fake()
        .with(
            &format!("sc connect -q */{} -- *python3 -*", record.machine),
            said(&after),
        )
        .prevent_stray_processes();

    let begun = box_changes::history::launch_begins(&job, false).await;
    box_changes::history::launch_ended(&job, begun, LaunchOutcome::Done).await;

    let history = app
        .get(format!("/boxes/{}/history", record.machine))
        .with_cookies_from(&browser)
        .await
        .assert_ok()
        .json();
    let launch = &history["launches"][0];
    assert_eq!(
        launch["changes"],
        json!([{"group": "skill_packs", "name": "mattpocock-skills", "from": "1.3.2", "to": null, "turned": "off"}])
    );
    assert_eq!(launch["differences"], json!([]), "the choice is no surprise");
    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn sc_and_mcp_answer_the_same_preview_and_history(app: Application) -> laravel::Result<()> {
    let _github = github();
    let _jot = support::jot::identities(["ada", "ada", "ada"]);
    let _processes = process::fake().prevent_stray_processes();
    let ada = Person::new("ada").writes("moyn-dev/kitchen");
    let browser = sign_in(&app, &ada).await;
    app::actions::jot::set(&user("ada").await?, "box-test-bearer")
        .await?
        .unwrap();
    let token = cli_token(&app, &ada).await;
    let (record, _) = launched_box("ada", "kitchen", 7).await?;
    kept(&record, &outdated_state()).await?;
    upstream::refresh().await?;

    let web = app
        .get(format!("/boxes/{}/changes", record.machine))
        .with_cookies_from(&browser)
        .await
        .assert_ok()
        .json();
    let cli = get(&app, &token, &format!("/api/cli/boxes/{}/changes", record.machine))
        .await
        .assert_ok()
        .json();
    let mcp = post(
        &app,
        "mcp-test-bearer",
        "/mcp",
        json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"box_changes","arguments":{"box": format!("B-{}", record.id)}}}),
    )
    .await
    .assert_ok()
    .json();
    let mcp = &mcp["result"]["structuredContent"];
    assert_eq!(cli, web);
    assert_eq!(mcp["summary"], web["summary"]);
    assert_eq!(mcp["entries"], web["entries"]);

    let cli_history = get(&app, &token, &format!("/api/cli/boxes/{}/history", record.machine))
        .await
        .assert_ok()
        .json();
    assert_eq!(cli_history["launches"], json!([]));
    let web_history = app
        .get(format!("/boxes/{}/history", record.machine))
        .with_cookies_from(&browser)
        .await
        .assert_ok()
        .json();
    assert_eq!(cli_history, web_history);
    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn someone_who_may_not_see_the_box_gets_a_404(app: Application) -> laravel::Result<()> {
    let _processes = process::fake().prevent_stray_processes();
    sign_in(&app, &Person::new("ada")).await;
    let (record, _) = launched_box("ada", "kitchen", 7).await?;
    let browser = sign_in(&app, &Person::new("bob")).await;

    app.get(format!("/boxes/{}/changes", record.machine))
        .with_cookies_from(&browser)
        .await
        .assert_status(404);
    app.get(format!("/boxes/{}/history", record.machine))
        .with_cookies_from(&browser)
        .await
        .assert_status(404);
    Ok(())
}

fn said(state: &BoxState) -> process::FakeResult {
    process::result().output(format!("Box: {}\n", serde_json::to_string(state).unwrap()))
}

#[laravel::test(app = simulated_app)]
async fn a_launch_keeps_what_it_changed_and_the_preview_is_then_empty(app: Application) -> laravel::Result<()> {
    let _github = github();
    let browser = sign_in(&app, &Person::new("ada")).await;
    let (record, job) = launched_box("ada", "kitchen", 7).await?;
    kept(&record, &outdated_state()).await?;
    upstream::refresh().await?;
    let processes = process::fake()
        .with(
            &format!("sc connect -q */{} -- *python3 -*", record.machine),
            said(&current_state()),
        )
        .prevent_stray_processes();

    let begun = box_changes::history::launch_begins(&job, true).await;
    box_changes::history::launch_ended(&job, begun, LaunchOutcome::Done).await;

    let history = app
        .get(format!("/boxes/{}/history", record.machine))
        .with_cookies_from(&browser)
        .await
        .assert_ok()
        .json();
    let launch = &history["launches"][0];
    assert_eq!(launch["job"], job.id);
    assert_eq!(
        (launch["outcome"].as_str(), launch["update_t3"].as_bool()),
        (Some("done"), Some(true))
    );
    assert_eq!(launch["read_after"], true);
    assert!(launch["before_at"].is_string());
    let changed = |name: &str| {
        launch["changes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|change| change["name"] == name)
            .cloned()
            .unwrap_or_else(|| panic!("no change {name} in {launch:#}"))
    };
    let pin = t3_pin();
    assert_eq!(
        changed("T3"),
        json!({"group": "tools", "name": "T3", "from": "0.1.13", "to": pin})
    );
    assert_eq!(changed("T3 (running)")["to"], pin);
    assert_eq!(changed("pstack")["to"], "1.0.1");
    assert_eq!(changed("tstack")["from"], "b4260d8");
    changed("quiet-wait");
    changed("session.md");
    assert_eq!(
        launch["differences"],
        json!([]),
        "everything the preview expected happened"
    );
    let ran: Vec<_> = processes.ran().iter().map(|run| run.command().to_owned()).collect();
    assert_eq!(
        ran.len(),
        1,
        "the state before is the kept one, one read after: {ran:?}"
    );
    assert!(
        !ran[0].contains("bash -s"),
        "the Launch's own `bash -s` fakes stay its own: {ran:?}"
    );

    let preview = app
        .get(format!("/boxes/{}/changes", record.machine))
        .with_cookies_from(&browser)
        .await
        .assert_ok()
        .json();
    assert_eq!(preview["summary"], "Up to date.");
    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn the_history_shows_where_a_launch_differed_from_its_preview(app: Application) -> laravel::Result<()> {
    let _github = github();
    let browser = sign_in(&app, &Person::new("ada")).await;
    let (record, job) = launched_box("ada", "kitchen", 7).await?;
    kept(&record, &outdated_state()).await?;
    upstream::refresh().await?;
    let mut after = current_state();
    let pstack = sources::plugins().iter().find(|p| p.name == "pstack").unwrap();
    after
        .plugins
        .claude
        .as_mut()
        .unwrap()
        .insert(pstack.id.clone(), Some("1.0.0".into()));
    after.records.insert("agy-pstack".into(), "1.0.0".into());
    after.tools.as_mut().unwrap().insert("gh".into(), "9.9.9".into());
    let _processes = process::fake()
        .with(
            &format!("sc connect -q */{} -- *python3 -*", record.machine),
            said(&after),
        )
        .prevent_stray_processes();

    let begun = box_changes::history::launch_begins(&job, false).await;
    box_changes::history::launch_ended(&job, begun, LaunchOutcome::Done).await;

    let history = app
        .get(format!("/boxes/{}/history", record.machine))
        .with_cookies_from(&browser)
        .await
        .assert_ok()
        .json();
    let differences = &history["launches"][0]["differences"];
    assert!(
        differences.as_array().unwrap().contains(&json!({"group": "skill_packs", "name": "pstack", "expected": "1.0.1", "got": "1.0.0 (Claude Code and agy), 1.0.1 (Codex)"})),
        "{differences:#}"
    );
    assert!(
        differences
            .as_array()
            .unwrap()
            .contains(&json!({"group": "tools", "name": "gh", "expected": null, "got": "9.9.9"})),
        "{differences:#}"
    );
    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_failed_launch_runs_nothing_to_read_the_box(app: Application) -> laravel::Result<()> {
    let browser = sign_in(&app, &Person::new("ada")).await;
    let (record, job) = launched_box("ada", "kitchen", 7).await?;
    let processes = process::fake().prevent_stray_processes();

    let begun = box_changes::history::launch_begins(&job, false).await;
    box_changes::history::launch_ended(&job, begun, LaunchOutcome::Failed).await;

    processes.assert_nothing_ran();
    let history = app
        .get(format!("/boxes/{}/history", record.machine))
        .with_cookies_from(&browser)
        .await
        .assert_ok()
        .json();
    let launch = &history["launches"][0];
    assert_eq!(
        (launch["outcome"].as_str(), launch["read_after"].as_bool()),
        (Some("failed"), Some(false))
    );
    assert_eq!(launch["changes"], json!([]));
    assert_eq!(launch["before_at"], Value::Null);
    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_done_launch_whose_box_did_not_answer_says_so_not_that_nothing_changed(
    app: Application,
) -> laravel::Result<()> {
    let browser = sign_in(&app, &Person::new("ada")).await;
    let (record, job) = launched_box("ada", "kitchen", 7).await?;
    kept(&record, &outdated_state()).await?;
    let _processes = process::fake()
        .with(
            &format!("sc connect -q */{} -- *python3 -*", record.machine),
            process::result().output("bash: python3: command not found\n"),
        )
        .prevent_stray_processes();

    let begun = box_changes::history::launch_begins(&job, false).await;
    box_changes::history::launch_ended(&job, begun, LaunchOutcome::Done).await;

    let history = app
        .get(format!("/boxes/{}/history", record.machine))
        .with_cookies_from(&browser)
        .await
        .assert_ok()
        .json();
    let launch = &history["launches"][0];
    assert_eq!(
        (launch["outcome"].as_str(), launch["read_after"].as_bool()),
        (Some("done"), Some(false))
    );
    assert_eq!(launch["changes"], json!([]));
    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn the_tick_asks_a_box_that_gives_no_state_again_only_after_a_while(app: Application) -> laravel::Result<()> {
    sign_in(&app, &Person::new("ada")).await;
    let (record, _) = launched_box("ada", "kitchen", 7).await?;
    let listing = json!({"listings": [{"path": PROJECT, "entries": [
        {"name": record.machine, "kind": "machine", "state": "running"}]}]});
    let processes = process::fake()
        .with("sc ls --json *", listing.to_string())
        .with(
            &format!("sc connect -q */{} -- *bash -s*", record.machine),
            process::result().output("Pairings: []\nDevices: []\nThreads: {\"threads\": []}\n"),
        )
        .prevent_stray_processes();
    let asks_state = || {
        processes
            .ran()
            .iter()
            .filter(|run| run.command().contains("bash -s"))
            .map(|run| String::from_utf8_lossy(run.input().unwrap_or_default()).contains("KITCHEN_BOX_STATE"))
            .collect::<Vec<_>>()
    };

    attention::refresh().await?;
    attention::refresh().await?;

    assert_eq!(
        asks_state(),
        [true, false],
        "a Box that said no state is not asked on the next tick"
    );
    Ok(())
}

/// The releases of `openai/codex` and the sandcastle CLI as the refresh reads them (#580): the
/// publisher's latest at `releases/latest`, the list at `releases?per_page=…`, every other
/// repository with none.
fn codex_and_sc(
    latest: impl Into<client::FakeHandler>,
    list: impl Into<client::FakeHandler>,
    sc_latest: impl Into<client::FakeHandler>,
) -> client::HttpFake {
    publishers(client::fake())
        .with("api.github.com/repos/openai/codex/releases/latest", latest)
        .with("api.github.com/repos/openai/codex/releases?*", list)
        .with(
            "api.github.com/repos/moyn-dev/sandcastle-incus/releases/latest",
            sc_latest,
        )
        .with(
            "api.github.com/repos/moyn-dev/sandcastle-incus/releases?*",
            json!([sc_release("v0.92.0", "sandcastle_0.92.0_linux_amd64.tar.gz")]),
        )
        .with("api.github.com/repos/*/releases/latest", 404)
        .with("api.github.com/repos/*/releases?*", json!([]))
        .with("api.github.com/*", 404)
}

fn codex_release(version: &str, prerelease: bool) -> Value {
    json!({"tag_name": format!("rust-v{version}"), "name": version, "body": format!("Codex {version}."),
        "html_url": format!("https://github.com/openai/codex/releases/tag/rust-v{version}"), "prerelease": prerelease})
}

fn sc_release(tag: &str, asset: &str) -> Value {
    json!({"tag_name": tag, "html_url": format!("https://github.com/moyn-dev/sandcastle-incus/releases/tag/{tag}"),
        "assets": [{"name": asset}]})
}

async fn table_line(mise: &str) -> laravel::Result<String> {
    let table = box_changes::latest::Table::read().await?.render();
    Ok(table
        .lines()
        .find(|line| line.split('\t').next() == Some(mise))
        .unwrap_or_default()
        .to_owned())
}

#[laravel::test(app = simulated_app)]
async fn a_list_that_answers_504_leaves_the_newest_release_from_releases_latest_in_latest_tsv(
    _app: Application,
) -> laravel::Result<()> {
    {
        let _before = codex_and_sc(
            codex_release("0.179.0", false),
            json!([
                codex_release("0.180.0-alpha.1", true),
                codex_release("0.179.0", false),
                codex_release("0.178.0", false)
            ]),
            404,
        );
        upstream::refresh().await?;
    }
    {
        let _list_fails = codex_and_sc(codex_release("0.180.0", false), 504, 404);
        upstream::refresh().await?;
    }
    assert_eq!(table_line("codex").await?, "codex\t0.180.0");
    let known = upstream::Known::read(&[], true).await?;
    assert_eq!(
        known.health().error.as_deref(),
        Some("GitHub releases of openai/codex: answered HTTP 504"),
        "the error names the source that failed"
    );
    let notes: Vec<String> = known
        .between(
            "openai/codex",
            Some("0.177.0".parse().unwrap()),
            "0.180.0".parse().unwrap(),
        )
        .into_iter()
        .map(|release| release.notes)
        .collect();
    assert_eq!(
        notes,
        ["Codex 0.180.0.", "Codex 0.179.0.", "Codex 0.178.0."],
        "the latest release joins the releases kept from before, once"
    );
    Ok(())
}

/// The relaunch sheet's line names the lookup once when both asks of a repository fail alike.
#[laravel::test(app = simulated_app)]
async fn a_releases_lookup_whose_two_asks_fail_names_its_source_once(_app: Application) -> laravel::Result<()> {
    let _down = codex_and_sc(504, 504, 404);
    upstream::refresh().await?;
    let known = upstream::Known::of_tools().await?;
    assert_eq!(
        known.releases["openai/codex"].error.as_deref(),
        Some(
            "GitHub's latest release of openai/codex: answered HTTP 504; GitHub releases of openai/codex: answered HTTP 504"
        ),
        "the refresh keeps each ask's own words"
    );
    let said = known.health().error.unwrap_or_default();
    assert_eq!(said.matches("openai/codex").count(), 1, "{said}");
    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_failing_releases_latest_leaves_the_list_to_choose_as_before(_app: Application) -> laravel::Result<()> {
    let _latest_fails = codex_and_sc(
        client::failed_connection(),
        json!([codex_release("0.181.0-alpha.2", true), codex_release("0.180.0", false)]),
        404,
    );
    upstream::refresh().await?;
    assert_eq!(table_line("codex").await?, "codex\t0.180.0");
    let known = upstream::Known::of_tools().await?;
    assert_eq!(
        known.releases["openai/codex"].error.as_deref(),
        Some("GitHub's latest release of openai/codex: did not answer")
    );
    assert_eq!(known.releases["openai/codex"].items.len(), 1);
    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_latest_release_the_tool_s_rules_leave_out_does_not_override_the_list(
    _app: Application,
) -> laravel::Result<()> {
    let _github = codex_and_sc(
        codex_release("0.182.0", true),
        json!([codex_release("0.182.0", true), codex_release("0.180.0", false)]),
        sc_release("v0.93.0", "kitchen-linux-amd64.tar.gz"),
    );
    upstream::refresh().await?;
    assert_eq!(
        table_line("codex").await?,
        "codex\t0.180.0",
        "a prerelease is no stable release"
    );
    assert_eq!(
        table_line("github:moyn-dev/sandcastle-incus").await?,
        "github:moyn-dev/sandcastle-incus\t0.92.0",
        "a latest release without the asset mise matches is not one mise installs"
    );
    let known = upstream::Known::of_tools().await?;
    assert_eq!(known.releases["openai/codex"].error, None);
    assert_eq!(known.releases["moyn-dev/sandcastle-incus"].error, None);
    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_refresh_asks_each_repository_twice_and_an_unchanged_answer_is_a_304(
    _app: Application,
) -> laravel::Result<()> {
    let answer = |request: &client::Request| {
        let url = request.url();
        if !url.contains("/releases") {
            return client::response().status(404);
        }
        if request.header("if-none-match").is_some() {
            return client::response().status(304);
        }
        let body = if url.contains("/releases/latest") {
            codex_release("0.180.0", false)
        } else {
            json!([codex_release("0.180.0", false)])
        };
        client::response().header("etag", "\"same\"").json(body)
    };
    let repositories = sources::upstreams()
        .iter()
        .filter(|upstream| matches!(upstream, sources::Upstream::Releases(_)))
        .count();
    let asked = || publishers(client::fake()).with("api.github.com/*", answer);
    {
        let first = asked();
        upstream::refresh().await?;
        let releases = first.sent().iter().filter(|r| r.url().contains("/releases")).count();
        assert_eq!(
            releases,
            2 * repositories,
            "releases/latest and one page that is not full"
        );
    }
    let second = asked();
    upstream::refresh().await?;
    let releases: Vec<_> = second
        .recorded()
        .into_iter()
        .filter(|(request, _)| request.url().contains("/releases"))
        .collect();
    assert_eq!(releases.len(), 2 * repositories);
    assert!(releases.iter().all(|(_, response)| response.status().as_u16() == 304));
    assert_eq!(
        table_line("codex").await?,
        "codex\t0.180.0",
        "a 304 keeps what was read"
    );
    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_changed_first_page_that_reaches_a_kept_release_ends_the_list_there(
    _app: Application,
) -> laravel::Result<()> {
    // A full page of 20, so only reaching a kept release can end the list after page 1.
    let page = |newest: &str| {
        let mut releases = vec![codex_release(newest, false)];
        releases.extend((0..18).map(|n| codex_release(&format!("0.181.0-alpha.{n}"), true)));
        releases.push(codex_release("0.180.0", false));
        Value::Array(releases)
    };
    let codex_pages = |list: Value| {
        publishers(client::fake())
            .with("api.github.com/repos/openai/codex/releases/latest", 404)
            .with("api.github.com/repos/openai/codex/releases?*", list)
            .with("api.github.com/repos/*/releases/latest", 404)
            .with("api.github.com/repos/*/releases?*", json!([]))
            .with("api.github.com/*", 404)
    };
    {
        let _first = codex_pages(json!([
            codex_release("0.180.0", false),
            codex_release("0.179.0", false)
        ]));
        upstream::refresh().await?;
    }
    let second = codex_pages(page("0.181.0"));
    upstream::refresh().await?;
    let pages = second
        .sent()
        .iter()
        .filter(|request| request.url().contains("openai/codex/releases?"))
        .count();
    assert_eq!(pages, 1, "the first page held a kept release: no second page");
    let known = upstream::Known::of_tools().await?;
    let tags: Vec<&str> = known.releases["openai/codex"]
        .items
        .iter()
        .map(|release| release.tag.as_str())
        .collect();
    assert_eq!(
        tags,
        ["rust-v0.181.0", "rust-v0.180.0", "rust-v0.179.0"],
        "the new one and the ones kept"
    );
    assert_eq!(table_line("codex").await?, "codex\t0.181.0");
    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_release_pulled_from_the_pages_read_is_not_kept(_app: Application) -> laravel::Result<()> {
    let codex_list = |list: Value| {
        publishers(client::fake())
            .with("api.github.com/repos/openai/codex/releases/latest", 404)
            .with("api.github.com/repos/openai/codex/releases?*", list)
            .with("api.github.com/repos/*/releases/latest", 404)
            .with("api.github.com/repos/*/releases?*", json!([]))
            .with("api.github.com/*", 404)
    };
    {
        let _before = codex_list(json!([
            codex_release("0.181.0", false),
            codex_release("0.180.0", false),
            codex_release("0.179.0", false)
        ]));
        upstream::refresh().await?;
    }
    {
        // 0.181.0 was pulled; the page reaches the kept 0.180.0.
        let _after = codex_list(json!([codex_release("0.180.0", false)]));
        upstream::refresh().await?;
    }
    let known = upstream::Known::of_tools().await?;
    let tags: Vec<&str> = known.releases["openai/codex"]
        .items
        .iter()
        .map(|release| release.tag.as_str())
        .collect();
    assert_eq!(tags, ["rust-v0.180.0", "rust-v0.179.0"]);
    assert_eq!(table_line("codex").await?, "codex\t0.180.0");
    Ok(())
}
