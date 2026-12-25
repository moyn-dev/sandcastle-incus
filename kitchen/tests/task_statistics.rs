//! "What works?" on the Statistics page (`docs/session-insights.md`, "Tasks"): whose sessions and
//! outcomes count, the filters, the calls that fail, and an index that is behind.

mod support;

use app::actions::agent_sessions::index;
use app::actions::box_github;
use app::actions::launch::Siblings;
use app::actions::pull_status::PullState;
use app::models::{Agent, AgentSession, AgentSessionCall, Archive, PullOutcome, Tested, Via};
use laravel::model::{create, update};
use laravel::storage;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::time::{Timestamp, ToSpan};
use serde_json::{Value, json};
use support::cli::*;
use support::sessions::*;

fn ada() -> Person {
    Person::new("ada").reads("moyn-dev/kitchen")
}

fn lena() -> Person {
    Person::new("lena").writes("moyn-dev/kitchen")
}

fn bob() -> Person {
    Person::new("bob").writes("moyn-dev/other")
}

fn admin_app() -> Application {
    kitchen().with_env("KITCHEN_ADMINS", "ada").create()
}

/// An archive the index has read.
async fn read_archive(launcher: &str, repo: &str, number: u64) -> laravel::Result<Archive> {
    let mut archive = deleted_archive(launcher, repo, number).await?;
    update!(archive {
        index_version: index::CURRENT_INDEX_VERSION,
        indexed_sha256: Some(archive.tar_sha256.clone()),
    })
    .await?;

    Ok(archive)
}

/// A Claude Code session of the archive's Box that started an hour ago.
async fn worked(archive: &Archive, key: &str) -> laravel::Result<AgentSession> {
    let started = Timestamp::from(laravel::now()) - 1.hour();
    create!(AgentSession {
        archive_id: archive.id,
        machine: &archive.machine,
        owner: &archive.owner,
        repo: &archive.repo,
        target_kind: &archive.kind,
        target_number: archive.number,
        user_id: archive.user_id,
        agent: Agent::Claude,
        session_key: key,
        title: format!("Session {key} of {}", archive.machine),
        models: r#"["claude-opus-5-5"]"#,
        started_at: started,
        ended_at: started + 30.minutes(),
        tool_calls: 3_i64,
        member: format!("{key}.jsonl"),
        indexed_at: laravel::now(),
        via: Via::Direct,
        effort: "high",
        loops: 0_i64,
    })
    .await
}

async fn outcome(repo: &str, number: u64, branch: &str, state: PullState, lines: i64) -> laravel::Result<()> {
    create!(PullOutcome {
        owner: "moyn-dev",
        repo: repo,
        number: number,
        branch: branch,
        state: state,
        changed_lines: lines,
        learned_at: laravel::now(),
    })
    .await?;

    Ok(())
}

async fn tasks(app: &Application, who: &TestResponse, query: &str) -> Value {
    let page = app.get(format!("/stats{query}")).with_cookies_from(who).await;
    page.assert_ok();
    page.assert_inertia().prop("tasks").expect("tasks").clone()
}

fn counts(tasks: &Value) -> (u64, u64) {
    (
        tasks["numbers"]["tasks"].as_u64().unwrap(),
        tasks["numbers"]["merged"].as_u64().unwrap(),
    )
}

#[laravel::test(app = simulated_app)]
async fn a_persons_numbers_have_only_the_sessions_and_outcomes_they_may_see(app: Application) -> laravel::Result<()> {
    let ada = sign_in(&app, &ada()).await;
    let lena = sign_in(&app, &lena()).await;
    let bob = sign_in(&app, &bob()).await;
    worked(&read_archive("lena", "kitchen", 7).await?, "a").await?;
    let mut alone = read_archive("lena", "kitchen", 8).await?;
    update!(alone { launcher_alone: true }).await?;
    worked(&alone, "a").await?;
    outcome("kitchen", 20, "issues/7", PullState::Merged, 40).await?;
    outcome("kitchen", 21, "issues/8", PullState::Merged, 40).await?;

    assert_eq!(counts(&tasks(&app, &lena, "").await), (2, 2));
    let seen = tasks(&app, &ada, "").await;
    assert_eq!(counts(&seen), (1, 1), "a launcher-alone Box counts for its launcher");
    assert_eq!(seen["funnel"]["from_github"], 1);
    let nothing = tasks(&app, &bob, "").await;
    assert_eq!(counts(&nothing), (0, 0));
    assert_eq!(nothing["repositories"], json!([]));

    // Bob launched here once and may not read the repository now: his sessions count, what GitHub
    // says of their pull request does not.
    worked(&read_archive("bob", "kitchen", 7).await?, "a").await?;
    let own = tasks(&app, &bob, "").await;
    assert_eq!(counts(&own), (1, 0));
    assert_eq!(own["funnel"]["from_github"], 0);

    Ok(())
}

/// An open pull request of `repo` from `branch` whose checks passed, as the outcome refresh
/// records it with the App's token.
async fn green(repo: &str, number: u64, branch: &str) -> laravel::Result<()> {
    create!(PullOutcome {
        owner: "moyn-dev",
        repo: repo,
        number: number,
        branch: branch,
        state: PullState::Open,
        checks_green: true,
        changed_lines: 10_i64,
        learned_at: laravel::now(),
    })
    .await?;

    Ok(())
}

/// The tasks a funnel counts at `stage` or beyond.
fn at_stage(tasks: &Value, stage: &str) -> u64 {
    tasks["funnel"]["stages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|count| count["stage"] == stage)
        .and_then(|count| count["tasks"].as_u64())
        .unwrap()
}

/// thieso2's decision on PR #611 (ADR-0007): an admin's totals count the check results of the
/// repositories they may read alone. Bob's shared Box of `moyn-dev/other`, which Ada cannot read,
/// counts as a task with an open pull request whose checks nobody told about, never as green.
#[laravel::test(app = admin_app)]
async fn an_admins_totals_count_no_check_result_of_a_repository_they_cannot_read(
    app: Application,
) -> laravel::Result<()> {
    let ada = sign_in(&app, &ada()).await;
    sign_in(&app, &lena()).await;
    sign_in(&app, &bob()).await;
    worked(&read_archive("lena", "kitchen", 7).await?, "a").await?;
    worked(&read_archive("bob", "other", 1).await?, "a").await?;
    green("kitchen", 20, "issues/7").await?;
    green("other", 5, "issues/1").await?;

    let all = tasks(&app, &ada, "").await;
    assert_eq!(all["counts_others"], true);
    assert_eq!(counts(&all), (2, 0));
    assert_eq!(at_stage(&all, "pull_opened"), 2);
    assert_eq!(at_stage(&all, "checks_green"), 1, "moyn-dev/kitchen's alone");
    assert_eq!(all["funnel"]["checks_unknown"], 1, "moyn-dev/other's");

    Ok(())
}

#[laravel::test(app = admin_app)]
async fn an_admins_numbers_count_shared_boxes_they_cannot_see_and_name_nothing_of_them(
    app: Application,
) -> laravel::Result<()> {
    let ada = sign_in(&app, &ada()).await;
    let lena = sign_in(&app, &lena()).await;
    sign_in(&app, &bob()).await;
    worked(&read_archive("lena", "kitchen", 7).await?, "a").await?;
    let hidden = read_archive("bob", "other", 1).await?;
    let mut looped = worked(&hidden, "a").await?;
    update!(looped { loops: 2_i64 }).await?;
    create!(AgentSessionCall {
        agent_session_id: looped.id,
        name: "cargo test",
        calls: 4_i64,
        failures: 3_i64,
    })
    .await?;
    outcome("other", 5, "issues/1", PullState::Merged, 40).await?;
    let mut alone = read_archive("bob", "other", 2).await?;
    update!(alone { launcher_alone: true }).await?;
    worked(&alone, "a").await?;
    // A running Box of bob for himself alone, with a capture.
    let (record, _) = launched_box("bob", "other", 3).await?;
    box_github::note_asked(&record, &Siblings::of(&["studio"]).unwrap()).await?;
    let mut capture = read_archive("bob", "other", 3).await?;
    update!(capture {
        deleted_at: None::<Timestamp>,
        box_id: record.id
    })
    .await?;
    worked(&capture, "a").await?;

    let all = tasks(&app, &ada, "").await;
    assert_eq!(counts(&all), (2, 1));
    let text = all.to_string();
    for name in ["moyn-dev/other", "bob", "cargo test"] {
        assert!(!text.contains(name), "{name} in {text}");
    }
    assert_eq!(all["reading"], json!([]));
    assert_eq!(
        counts(&tasks(&app, &ada, "?task_repo=moyn-dev/other").await),
        (0, 0),
        "nothing is learned by naming the repository"
    );
    assert_eq!(counts(&tasks(&app, &lena, "").await), (1, 0));

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn the_filters_narrow_the_tasks_and_leave_the_list_of_sessions(app: Application) -> laravel::Result<()> {
    let lena = sign_in(&app, &lena()).await;
    worked(&read_archive("lena", "kitchen", 7).await?, "a").await?;
    let mut codex = worked(&read_archive("lena", "kitchen", 8).await?, "a").await?;
    update!(codex {
        agent: Agent::Codex,
        effort: "low",
        permission_mode: "workspace-write"
    })
    .await?;
    let mut repository = read_archive("lena", "kitchen", 9).await?;
    update!(repository {
        kind: "repo",
        number: None::<u64>
    })
    .await?;
    worked(&repository, "a").await?;
    let mut old = worked(&read_archive("lena", "kitchen", 10).await?, "a").await?;
    let weeks_ago = Timestamp::from(laravel::now()) - 480.hours();
    update!(old {
        started_at: weeks_ago,
        ended_at: weeks_ago
    })
    .await?;
    outcome("kitchen", 20, "issues/7", PullState::Merged, 40).await?;
    outcome("kitchen", 21, "issues/8", PullState::Closed, 900).await?;

    let all = tasks(&app, &lena, "").await;
    assert_eq!(counts(&all), (3, 1));
    assert_eq!(all["repository_sessions"], 1);
    assert_eq!(all["weeks"], 8);
    assert_eq!(all["trend"].as_array().unwrap().len(), 8);
    assert_eq!(all["agents"], json!(["Claude Code", "Codex"]));
    assert_eq!(all["sizes"], json!(["small", "large", "unknown"]));
    let groups: Vec<&Value> = all["comparison"].as_array().unwrap().iter().collect();
    assert_eq!(groups[0]["label"], "low");
    assert_eq!((&groups[1]["label"], &groups[1]["tasks"]), (&json!("high"), &json!(2)));
    assert_eq!(groups[1]["few"], true);
    assert_eq!(
        groups[1]["cost_usd_per_merged"],
        Value::Null,
        "not available, and not zero"
    );

    assert_eq!(counts(&tasks(&app, &lena, "?weeks=2").await), (2, 1));
    assert_eq!(counts(&tasks(&app, &lena, "?weeks=3").await), (3, 1), "no such range");
    assert_eq!(counts(&tasks(&app, &lena, "?task_repo=Moyn-Dev/Kitchen").await), (3, 1));
    let large = tasks(&app, &lena, "?task_size=large&compare=permission").await;
    assert_eq!(counts(&large), (1, 0));
    assert_eq!(large["comparison"][0]["label"], "Codex: workspace-write");
    assert_eq!(large["compare_size"], Value::Null);
    assert_eq!(all["compare_size"], "small");

    let page = app.get("/stats?task_agent=Codex").with_cookies_from(&lena).await;
    let inertia = page.assert_inertia();
    assert_eq!(counts(inertia.prop("tasks").unwrap()), (1, 0));
    assert_eq!(
        inertia.prop("sessions").unwrap()["total"],
        4,
        "the list has filters of its own"
    );

    Ok(())
}

fn line(minutes_ago: i64, mut record: Value) -> String {
    record["timestamp"] = json!((Timestamp::from(laravel::now()) - minutes_ago.minutes()).to_string());

    format!("{record}\n")
}

/// A Claude Code session that asked for a fix, ran `cargo test` with a value in its command three
/// times and saw it fail.
fn failing_session() -> Vec<u8> {
    let mut lines = line(
        20,
        json!({"type": "user", "message": {"role": "user", "content": "Fix the test"}}),
    );
    for n in 0..3 {
        lines += &line(
            19 - 2 * n,
            json!({"type": "assistant", "message": {"id": format!("m{n}"), "model": "claude-opus-5-5", "role": "assistant",
                "content": [{"type": "tool_use", "id": format!("t{n}"), "name": "Bash",
                    "input": {"command": "KEY=hunter2hunter2 cargo test private_name"}}],
                "usage": {"input_tokens": 10, "output_tokens": 5}}}),
        );
        lines += &line(
            18 - 2 * n,
            json!({"type": "user", "message": {"role": "user",
                "content": [{"type": "tool_result", "tool_use_id": format!("t{n}"), "is_error": true, "content": "failed"}]}}),
        );
    }

    tar_of(&[(CLAUDE_PATH, lines.into_bytes())])
}

#[laravel::test(app = simulated_app)]
async fn the_index_fills_what_fails_most_with_no_command_line(app: Application) -> laravel::Result<()> {
    let lena = sign_in(&app, &lena()).await;
    let disk = storage::fake("local")?;
    let mut archive = deleted_archive("lena", "kitchen", 7).await?;
    keep(&disk, &mut archive, &failing_session()).await?;

    let before = tasks(&app, &lena, "").await;
    assert_eq!((&before["unread"], &before["archives"]), (&json!(1), &json!(1)));

    index::run(10).await?;
    index::run(10).await?;

    let read = tasks(&app, &lena, "").await;
    assert_eq!(read["unread"], 0);
    assert_eq!(
        read["calls"],
        json!([{"repository": "moyn-dev/kitchen", "name": "cargo test", "calls": 3, "failures": 3}])
    );
    let reading = &read["reading"][0];
    assert_eq!(reading["flags"], json!([{"rule": "loop", "times": 1}]));
    assert_eq!(reading["stage"], "launched");
    let session = AgentSession::query().first().await?.expect("indexed");
    assert_eq!(reading["href"], format!("/stats/sessions/{}", session.id));
    let stored = AgentSessionCall::query().get().await?;
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].name, "cargo test");

    index::mark_stale(index::Stale::Archive(archive.id)).await?;
    assert_eq!(
        tasks(&app, &lena, "").await["calls"],
        json!([]),
        "left out until it is redacted again"
    );

    index::forget(archive.id).await?;
    assert_eq!(AgentSessionCall::query().count().await?, 0);

    Ok(())
}

/// Rows of the index before `docs/session-insights.md`: they know who ran and what came of it, and
/// nothing of what the new numbers ask.
#[laravel::test(app = simulated_app)]
async fn an_index_that_is_behind_is_said_and_shows_no_zeros(app: Application) -> laravel::Result<()> {
    let lena = sign_in(&app, &lena()).await;
    let mut archive = read_archive("lena", "kitchen", 7).await?;
    update!(archive { index_version: 4_i64 }).await?;
    let mut old = worked(&archive, "a").await?;
    update!(old {
        via: None::<Via>,
        effort: None::<String>,
        loops: None::<i64>,
        pull_merged: true,
    })
    .await?;

    let page = tasks(&app, &lena, "").await;

    assert_eq!((&page["unread"], &page["archives"]), (&json!(1), &json!(1)));
    assert_eq!(counts(&page), (1, 1));
    let numbers = &page["numbers"];
    assert_eq!(numbers["tested_known"], 0);
    for unknown in [
        "working_seconds_per_merged",
        "waiting_seconds",
        "waiting_seconds_per_task",
        "cost_usd_per_merged",
        "interruptions_per_task",
    ] {
        assert_eq!(numbers[unknown], Value::Null, "{unknown}");
    }
    assert_eq!(page["comparison"][0]["label"], "unknown");
    assert_eq!(page["comparison"][0]["is_value"], false);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn the_list_and_the_export_filter_by_what_happened(app: Application) -> laravel::Result<()> {
    let browser = sign_in(&app, &lena()).await;
    let archive = read_archive("lena", "kitchen", 7).await?;
    let plain = worked(&archive, "a").await?;
    let mut other = worked(&archive, "b").await?;
    update!(other {
        via: Via::T3,
        effort: None::<String>,
        tested: Tested::NotRun,
        loops: 2_i64
    })
    .await?;

    for (query, id) in [
        ("via=t3", other.id),
        ("via=direct", plain.id),
        ("effort=HIGH", plain.id),
        ("effort=unknown", other.id),
        ("tested=not_run", other.id),
        ("tested=unknown", plain.id),
        ("loops=yes", other.id),
        ("loops=no", plain.id),
    ] {
        let page = app.get(format!("/stats?{query}")).with_cookies_from(&browser).await;
        let sessions = page.assert_inertia().prop("sessions").unwrap().clone();
        assert_eq!(
            (&sessions["total"], &sessions["sessions"][0]["id"]),
            (&json!(1), &json!(id)),
            "{query}"
        );
    }

    let csv = app
        .get("/stats/sessions/export.csv?loops=yes")
        .with_cookies_from(&browser)
        .await;
    let text = csv.text();
    let mut lines = text.lines();
    assert!(lines.next().unwrap().ends_with(",tested,loops"));
    assert!(lines.next().unwrap().ends_with(",not_run,2"));
    assert_eq!(lines.next(), None);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn an_expired_github_token_is_renewed_and_never_lowers_the_share_merged(app: Application) -> laravel::Result<()> {
    let lena = sign_in(&app, &lena()).await;
    worked(&read_archive("lena", "kitchen", 7).await?, "a").await?;
    outcome("kitchen", 20, "issues/7", PullState::Merged, 40).await?;
    assert_eq!(counts(&tasks(&app, &lena, "").await), (1, 1));

    app::actions::github::set_simulated_trouble(&"moyn-dev/kitchen".parse()?, true).await?;
    let failing = tasks(&app, &lena, "").await;
    assert_eq!(counts(&failing), (1, 0));
    assert_eq!(failing["github_failed"], true, "the page says why");
    app::actions::github::set_simulated_trouble(&"moyn-dev/kitchen".parse()?, false).await?;
    assert_eq!(tasks(&app, &lena, "").await["github_failed"], false);

    let page = app.get("/stats").with_cookies_from(&lena).await;
    let version = page.assert_inertia().page().version.clone();
    app.travel(61.minutes());
    app.get("/stats?weeks=4")
        .header("x-inertia-version", version)
        .header("x-inertia", "true")
        .with_cookies_from(&lena)
        .await
        .assert_status(409)
        .assert_header("x-inertia-location", "/stats?weeks=4");
    app.get("/stats").with_cookies_from(&lena).await.assert_redirect();

    Ok(())
}

/// Ada administers the Kitchen and once launched in `moyn-dev/other`, which she may not read now.
#[laravel::test(app = admin_app)]
async fn an_admins_own_box_opens_nothing_of_a_repository_they_cannot_read(app: Application) -> laravel::Result<()> {
    let ada = sign_in(&app, &ada()).await;
    sign_in(&app, &bob()).await;
    let mut own = worked(&read_archive("ada", "other", 1).await?, "a").await?;
    update!(own { loops: 1_i64 }).await?;
    let mut hidden = worked(&read_archive("bob", "other", 1).await?, "a").await?;
    update!(hidden { pull_opened: true }).await?;
    worked(&read_archive("bob", "other", 2).await?, "a").await?;
    outcome("other", 5, "issues/1", PullState::Merged, 40).await?;
    outcome("other", 6, "issues/2", PullState::Merged, 40).await?;

    let all = tasks(&app, &ada, "").await;
    assert_eq!(counts(&all), (2, 2), "the totals count them");
    assert_eq!(
        all["reading"][0]["stage"], "launched",
        "what is said of a session is what its own Boxes and GitHub tell her"
    );
    let named = tasks(&app, &ada, "?task_repo=moyn-dev/other").await;
    assert_eq!(counts(&named), (1, 0));
    assert_eq!(named["funnel"]["from_github"], 0);

    Ok(())
}

/// The tables of a T3 whose threads are `threads`, instead of the fixture's.
fn t3_with(threads: &[String]) -> String {
    let drop = "DELETE FROM orchestration_v2_projection_threads; DELETE FROM orchestration_v2_projection_turn_items;";
    let provider = "CREATE TABLE orchestration_v2_projection_provider_threads (provider_thread_id TEXT PRIMARY KEY, \
                    thread_id TEXT, provider TEXT, status TEXT, updated_at TEXT, payload_json TEXT);";

    format!("{drop}{provider}{}", threads.concat())
}

fn ago(minutes: i64) -> String {
    (Timestamp::from(laravel::now()) - minutes.minutes()).to_string()
}

/// A thread with one prompt and one `cargo test` that failed. `task` is Claude Code's own ID of the
/// subagent that the thread shows, as T3 records it.
fn thread(id: &str, native: Option<&str>, parent: Option<&str>, task: Option<&str>) -> String {
    let mut payload = json!({"modelSelection": {"model": "claude-opus-5-5"}, "lineage": {"parentThreadId": null}});
    if let Some(parent) = parent {
        payload["lineage"] = json!({"parentThreadId": parent, "relationshipToParent": "subagent"});
    }
    if let Some(task) = task {
        let node = format!("node:provider:claudeAgent:native-item:task%3A{task}");
        payload["forkedFrom"] = json!({"type": "node", "nodeId": node});
    }
    let mut sql = format!(
        "INSERT INTO orchestration_v2_projection_threads VALUES ('{id}','{id}','claudeAgent','{0}','{0}','{payload}');",
        ago(60)
    );
    if let Some(native) = native {
        sql += &format!(
            "INSERT INTO orchestration_v2_projection_provider_threads VALUES ('p{id}','{id}','claudeAgent','idle','{}','{}');",
            ago(1),
            json!({"nativeThreadRef": {"nativeId": native}})
        );
    }

    sql + &format!(
        "INSERT INTO orchestration_v2_projection_turn_items VALUES \
         ('u{id}','{id}',1,'user_message','completed','{}','{}'), \
         ('c{id}','{id}',2,'command_execution','failed','{}','{}');",
        ago(50),
        json!({"createdBy": "user", "text": "go"}),
        ago(48),
        json!({"input": "cargo test", "output": "x"})
    )
}

/// One model call of a million tokens in, $4, that runs `cargo test`, and its result.
fn call(id: &str, minutes: i64, fails: bool) -> Vec<Value> {
    vec![
        json!({"type": "assistant", "timestamp": ago(minutes), "message": {"id": format!("msg_{id}"), "role": "assistant",
            "model": "claude-opus-5-5", "stop_reason": "tool_use",
            "content": [{"type": "tool_use", "id": format!("t{id}"), "name": "Bash", "input": {"command": "cargo test"}}],
            "usage": {"input_tokens": 1_000_000, "output_tokens": 0}}}),
        json!({"type": "user", "timestamp": ago(minutes - 1), "message": {"role": "user",
            "content": [{"type": "tool_result", "tool_use_id": format!("t{id}"), "is_error": fails, "content": "x"}]}}),
    ]
}

fn said(text: &str, minutes: i64) -> Vec<Value> {
    vec![json!({"type": "user", "timestamp": ago(minutes), "message": {"role": "user", "content": text}})]
}

fn file(records: &[Vec<Value>]) -> Vec<u8> {
    let lines: Vec<String> = records.concat().iter().map(|record| format!("{record}\n")).collect();

    lines.concat().into_bytes()
}

/// Lena's task #7 with these files in its archive, every session of it said to be merged.
async fn indexed(app: &Application, disk: &storage::FakeDisk, files: &[(&str, Vec<u8>)]) -> laravel::Result<Value> {
    let lena = sign_in(app, &lena()).await;
    let mut archive = deleted_archive("lena", "kitchen", 7).await?;
    keep(disk, &mut archive, &tar_of(files)).await?;
    index::run(10).await?;
    index::run(10).await?;
    laravel::db::query!("UPDATE agent_sessions SET pull_merged = 1")
        .update()
        .await?;

    Ok(tasks(app, &lena, "").await)
}

#[laravel::test(app = simulated_app)]
async fn an_agents_own_subagent_in_a_thread_counts_once(app: Application) -> laravel::Result<()> {
    let disk = storage::fake("local")?;
    // With what names the subagent, without it, and a thread whose subagent has no file.
    for (task, subagent_file, failures, cost) in [
        (Some("a1"), true, 1, Some(8.0)),
        (None, true, 1, Some(8.0)),
        (Some("gone"), true, 2, None),
        (None, false, 1, None),
    ] {
        let sql = t3_with(&[
            thread("t", Some("s-1"), None, None),
            thread("thread:subagent:1", None, Some("t"), task),
        ]);
        let mut files = vec![
            (CLAUDE_PATH, file(&[said("go", 50), call("1", 49, false)])),
            (T3_PATH, t3_database_then(&sql).await),
        ];
        if subagent_file {
            files.push((SUBAGENT_PATH, file(&[said("go", 49), call("2", 49, true)])));
        }

        let found = indexed(&app, &disk, &files).await?;

        let case = format!("{task:?} {subagent_file}");
        assert_eq!(found["calls"][0]["name"], "cargo test", "{case}");
        assert_eq!(found["calls"][0]["failures"], failures, "{case}");
        assert_eq!(found["numbers"]["cost_usd_per_merged"], json!(cost), "{case}");
        Archive::query().delete().await?;
        AgentSession::query().delete().await?;
        AgentSessionCall::query().delete().await?;
    }

    Ok(())
}

/// Claude Code's fork of a session starts with a copy of its records.
#[laravel::test(app = simulated_app)]
async fn what_a_fork_copied_counts_for_nothing(app: Application) -> laravel::Result<()> {
    let disk = storage::fake("local")?;
    let base = || {
        [
            said("Fix the parser", 50),
            call("1", 49, true),
            call("2", 45, true),
            call("3", 43, true),
        ]
        .concat()
    };
    let copied: Vec<Value> = base()
        .into_iter()
        .map(|mut record| {
            record["forkedFrom"] = json!({"sessionId": "s-1", "messageUuid": "u"});
            record["permissionMode"] = json!("plan");
            record
        })
        .collect();
    let title = vec![json!({"type": "custom-title", "customTitle": "The parser (fork)", "sessionId": "s-2"})];
    let mode = vec![json!({"type": "permission-mode", "permissionMode": "default", "sessionId": "s-3"})];
    let own = [said("Now the lexer", 20), call("4", 19, false)].concat();
    let dir = |name: &str| CLAUDE_PATH.replace("s-1", name);
    let (named, plain, untouched) = (dir("s-2"), dir("s-4"), dir("s-3"));

    let found = indexed(
        &app,
        &disk,
        &[
            (CLAUDE_PATH, file(&[base()])),
            (&named, file(&[copied.clone(), title.clone(), own.clone()])),
            (&plain, file(&[copied.clone(), own])),
            (&untouched, file(&[copied, title, mode])),
        ],
    )
    .await?;

    let rows = AgentSession::query()
        .order_by(AgentSession::session_key.asc())
        .get()
        .await?;
    let keys: Vec<(&str, Option<&str>)> = rows
        .iter()
        .map(|row| (row.session_key.as_str(), row.title.as_deref()))
        .collect();
    assert_eq!(
        keys,
        [
            ("s-1", Some("Fix the parser")),
            ("s-2", Some("The parser (fork)")),
            ("s-4", Some("Now the lexer"))
        ],
        "a fork nobody used is no session"
    );
    let fork = &rows[1];
    assert_eq!(
        (fork.turns, fork.prompts, fork.tool_calls, fork.tool_errors),
        (1, 1, 1, 0)
    );
    assert_eq!((fork.input_tokens, fork.duration_seconds), (1_000_000, 120));
    assert_eq!((fork.loops, rows[0].loops), (Some(0), Some(1)));
    assert_eq!(
        (fork.plan_mode, fork.model_seconds.map(|s| s < 200)),
        (None, Some(true))
    );
    assert_eq!(found["numbers"]["cost_usd_per_merged"], 12.0 + 4.0 + 4.0);
    assert_eq!(
        (&found["calls"][0]["calls"], &found["calls"][0]["failures"]),
        (&json!(3 + 2), &json!(3)),
        "the three of the original, and one of each fork that worked"
    );

    Ok(())
}

/// The share of failed calls is of all calls of that name, and a tool nobody has keeps no name.
#[laravel::test(app = simulated_app)]
async fn failed_calls_are_counted_beside_all_calls(app: Application) -> laravel::Result<()> {
    let disk = storage::fake("local")?;
    let good = [said("Go", 50), call("1", 49, false), call("2", 48, false)].concat();
    let mut missing = call("5", 40, true);
    for record in &mut missing {
        let text = record.to_string().replace("\"name\":\"Bash\"", "\"name\":\"Hunter2\"");
        *record = serde_json::from_str(&text).unwrap();
        if let Some(content) = record.pointer_mut("/message/content/0/content") {
            *content = json!("<tool_use_error>Error: No such tool available: Hunter2</tool_use_error>");
        }
    }
    let bad = [said("Go", 50), call("3", 49, true), call("4", 48, false), missing].concat();

    let found = indexed(
        &app,
        &disk,
        &[
            (CLAUDE_PATH, file(&[good])),
            (&CLAUDE_PATH.replace("s-1", "s-2"), file(&[bad])),
        ],
    )
    .await?;

    let calls: Vec<(&str, i64, i64)> = found["calls"]
        .as_array()
        .unwrap()
        .iter()
        .map(|call| {
            (
                call["name"].as_str().unwrap(),
                call["calls"].as_i64().unwrap(),
                call["failures"].as_i64().unwrap(),
            )
        })
        .collect();
    assert_eq!(calls, [("cargo test", 4, 1), ("unknown tool", 1, 1)]);

    Ok(())
}

/// An index before version 7 gave a forked Codex session its original's key, and kept the row of a fork
/// that has nothing of its own.
#[laravel::test(app = simulated_app)]
async fn a_new_read_puts_the_rows_of_forks_right(app: Application) -> laravel::Result<()> {
    sign_in(&app, &lena()).await;
    let disk = storage::fake("local")?;
    let rollout = |name: &str| format!(".codex/sessions/2026/12/23/rollout-{name}.jsonl");
    let (exec, fork) = (rollout("exec"), rollout("fork"));
    let read = |name: &str| std::fs::read(format!("tests/fixtures/activity/codex-0.120-{name}.jsonl")).unwrap();
    let (original, own) = (
        "01a2a20e-4393-7bf2-8b63-f86df0a62b76",
        "01a2a20e-4510-7452-a715-d60d358049c8",
    );
    let copied: Vec<Value> = said("Fix the parser", 50)
        .into_iter()
        .map(|mut record| {
            record["forkedFrom"] = json!({"sessionId": "s-1", "messageUuid": "u"});
            record
        })
        .collect();
    let untouched = |name: &str| CLAUDE_PATH.replace("s-1", name);
    let mut archive = deleted_archive("lena", "kitchen", 7).await?;
    // The fork's row had the original's key, and the original's was named by its file.
    for (key, member, agent, notes) in [
        (original.to_owned(), fork.clone(), Agent::Codex, Some("the fork")),
        (
            format!("{original}@{exec}"),
            exec.clone(),
            Agent::Codex,
            Some("the original"),
        ),
        ("s-2".to_owned(), untouched("s-2"), Agent::Claude, None),
        ("s-3".to_owned(), untouched("s-3"), Agent::Claude, Some("kept")),
    ] {
        let mut row = worked(&archive, &key).await?;
        update!(row {
            agent: agent,
            member: &member,
            notes: notes.map(str::to_owned)
        })
        .await?;
    }
    let files = [
        (exec.as_str(), read("exec")),
        (fork.as_str(), read("fork")),
        (&untouched("s-2"), file(std::slice::from_ref(&copied))),
        (&untouched("s-3"), file(&[copied])),
    ];
    keep(&disk, &mut archive, &tar_of(&files)).await?;
    index::run(10).await?;

    let rows = AgentSession::query()
        .order_by(AgentSession::session_key.asc())
        .get()
        .await?;
    let found: Vec<(&str, Option<&str>, i64)> = rows
        .iter()
        .map(|row| (row.session_key.as_str(), row.notes.as_deref(), row.input_tokens))
        .collect();
    assert_eq!(
        found,
        [
            (original, Some("the original"), 300),
            (own, Some("the fork"), 700),
            ("s-3", Some("kept"), rows[2].input_tokens),
        ]
    );

    Ok(())
}

/// The fork nobody went on with held the original's key.
#[laravel::test(app = simulated_app)]
async fn the_row_of_an_untouched_fork_leaves_the_originals_key(app: Application) -> laravel::Result<()> {
    let disk = storage::fake("local")?;
    sign_in(&app, &lena()).await;
    let original = "01a2a20e-4393-7bf2-8b63-f86df0a62b76";
    let rollout = |name: &str| format!(".codex/sessions/2026/12/23/rollout-{name}.jsonl");
    let read = |name: &str| std::fs::read_to_string(format!("tests/fixtures/activity/codex-0.120-{name}.jsonl"));
    let whole = read("fork")?;
    let own_turn = whole.rfind("{\"timestamp\":\"2026-12-23T08:39:35.429Z\"").unwrap();
    for (evaluation, keys) in [
        (None, vec![original.to_owned()]),
        (
            Some("{}"),
            vec![original.to_owned(), format!("{original}@{}", rollout("fork"))],
        ),
    ] {
        let mut archive = deleted_archive("lena", "kitchen", 7).await?;
        for (key, name, notes, evaluation) in [
            (original.to_owned(), "fork", None, evaluation),
            (
                format!("{original}@{}", rollout("exec")),
                "exec",
                Some("the original"),
                None,
            ),
        ] {
            let mut row = worked(&archive, &key).await?;
            update!(row {
                agent: Agent::Codex,
                member: rollout(name),
                notes: notes.map(str::to_owned),
                evaluation: evaluation.map(str::to_owned),
            })
            .await?;
        }
        let files = [
            (rollout("exec"), read("exec")?.into_bytes()),
            (rollout("fork"), whole.as_bytes()[..own_turn].to_vec()),
        ];
        let files: Vec<(&str, Vec<u8>)> = files.iter().map(|(path, text)| (path.as_str(), text.clone())).collect();
        keep(&disk, &mut archive, &tar_of(&files)).await?;
        index::run(10).await?;

        let rows = AgentSession::query()
            .order_by(AgentSession::session_key.asc())
            .get()
            .await?;
        let found: Vec<String> = rows.iter().map(|row| row.session_key.clone()).collect();
        assert_eq!(found, keys);
        assert_eq!(rows[0].notes.as_deref(), Some("the original"));
        assert_eq!(rows[0].input_tokens, 300);
        Archive::query().delete().await?;
        AgentSession::query().delete().await?;
    }

    Ok(())
}

/// What an admin gets with and without a Box of someone else that they cannot see: only the totals
/// without a filter may tell them that it is there.
#[laravel::test(app = admin_app)]
async fn a_hidden_box_changes_nothing_an_admin_can_name(app: Application) -> laravel::Result<()> {
    const TOTALS: [&str; 7] = [
        "numbers",
        "funnel",
        "trend",
        "repository_sessions",
        "unread",
        "archives",
        "counts_others",
    ];
    app.freeze_second();
    let ada = sign_in(&app, &ada()).await;
    let bob_page = sign_in(&app, &bob()).await;
    let mut own = worked(&read_archive("ada", "other", 1).await?, "a").await?;
    update!(own {
        loops: 1_i64,
        tested: Tested::NotRun
    })
    .await?;
    create!(AgentSessionCall {
        agent_session_id: own.id,
        name: "cargo test",
        calls: 4_i64,
        failures: 3_i64,
    })
    .await?;
    // Out of every range, on an issue the hidden Box works on now.
    let mut old = worked(&read_archive("ada", "past", 3).await?, "a").await?;
    let long_ago = Timestamp::from(laravel::now()) - 2400.hours();
    update!(old {
        started_at: long_ago,
        ended_at: long_ago
    })
    .await?;
    worked(&read_archive("ada", "kitchen", 4).await?, "a").await?;

    let mut queries = vec![String::new()];
    for filter in [
        "task_size=small",
        "task_size=medium",
        "task_size=large",
        "task_size=unknown",
        "task_agent=mixed",
        "task_agent=unknown",
        "task_agent=Claude%20Code",
        "task_agent=Codex",
        "task_repo=moyn-dev/other",
        "task_repo=moyn-dev/past",
        "task_repo=moyn-dev/kitchen",
        "task_repo=moyn-dev/other&task_size=small",
        "task_repo=moyn-dev/other&task_agent=Codex",
        "weeks=2",
        "weeks=4",
        "effort=low",
        "agent=codex",
        "via=direct",
        "tested=not_run",
        "loops=yes",
        "outcome=merged",
        "repo=moyn-dev/other",
        "q=hidden",
    ] {
        queries.push(filter.to_owned());
    }
    for by in ["agent", "model", "plan", "permission", "via", "size"] {
        queries.push(format!("compare={by}"));
        queries.push(format!("compare={by}&task_size=unknown"));
    }
    let page = async |query: &str| -> (Value, Value, String) {
        let page = app.get(format!("/stats?{query}")).with_cookies_from(&ada).await;
        page.assert_ok();
        let prop = |name: &str| page.assert_inertia().prop(name).expect("a prop").clone();
        let mut named = prop("tasks");
        let mut totals = json!({});
        for field in TOTALS {
            totals[field] = named[field].take();
        }
        for name in ["sessions", "rebuilds", "filters", "github_error"] {
            named[name] = prop(name);
        }
        let csv = app
            .get(format!("/stats/sessions/export.csv?{query}"))
            .with_cookies_from(&ada)
            .await;
        (named, totals, csv.text().to_string())
    };
    let mut before = Vec::new();
    for query in &queries {
        before.push(page(query).await);
    }

    for (repo, number) in [("other", 1), ("other", 2), ("past", 3)] {
        let mut hidden = worked(&read_archive("bob", repo, number).await?, "hidden").await?;
        update!(hidden {
            agent: Agent::Codex,
            effort: "low",
            models: r#"["gpt-5.5"]"#,
            permission_mode: "danger-full-access",
            plan_mode: true,
            via: Via::T3,
            tested: Tested::Failed,
            loops: 5_i64,
        })
        .await?;
        create!(AgentSessionCall {
            agent_session_id: hidden.id,
            name: "go test",
            calls: 9_i64,
            failures: 9_i64,
        })
        .await?;
        outcome(
            repo,
            40 + number,
            &format!("issues/{number}"),
            PullState::Merged,
            30 * number as i64,
        )
        .await?;
    }
    assert_eq!(counts(&tasks(&app, &bob_page, "").await).0, 3, "Bob sees his own");

    for (query, (named, totals, csv)) in queries.iter().zip(before) {
        let (named_now, totals_now, csv_now) = page(query).await;
        assert_eq!(named_now, named, "{query:?}");
        assert_eq!(csv_now, csv, "{query:?}");
        if query.contains("task_") {
            assert_eq!(totals_now, totals, "{query:?}");
        }
    }
    let all = tasks(&app, &ada, "").await;
    assert_eq!(counts(&all), (4, 3), "the totals without a filter count them");
    assert_eq!(all["counts_others"], true, "and the page says so");

    Ok(())
}
