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
