//! What happened in a session (`docs/session-insights.md`), as the index stores it and a
//! session's page gives it.

mod support;

use app::actions::agent_sessions::counted::counted;
use app::actions::agent_sessions::index;
use app::actions::agent_sessions::insights::{FindingKind, Insight, Tone};
use app::models::{Agent, AgentSession, AgentSessionInsight, Archive, Tested, Via};
use laravel::model::update;
use laravel::storage;
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use support::cli::*;
use support::sessions::*;

const SECRET: &str = "T3SECRETVALUE42";

fn lena() -> Person {
    Person::new("lena").writes("moyn-dev/kitchen")
}

async fn repository_secret() {
    let admin = app::models::User::factory().create().await.unwrap();
    app::actions::repository_secrets::set(
        &app::testing::repository("moyn-dev/kitchen"),
        &app::actions::launch::SecretName::parse("API_KEY").unwrap(),
        SECRET,
        &admin,
    )
    .await
    .unwrap();
}

async fn rows(archive: &Archive) -> laravel::Result<Vec<AgentSession>> {
    AgentSession::query()
        .filter(AgentSession::archive_id.eq(archive.id))
        .order_by(AgentSession::id.asc())
        .get()
        .await
}

async fn session(archive: &Archive, key: &str) -> laravel::Result<AgentSession> {
    Ok(rows(archive)
        .await?
        .into_iter()
        .find(|session| session.session_key == key)
        .expect("the session"))
}

async fn document(session: &AgentSession) -> laravel::Result<String> {
    let mut stored = AgentSessionInsight::query()
        .filter(AgentSessionInsight::agent_session_id.eq(session.id))
        .get()
        .await?;
    assert_eq!(stored.len(), 1, "one insight per session");

    Ok(stored.remove(0).document)
}

async fn insight(session: &AgentSession) -> laravel::Result<Insight> {
    Ok(Insight::from_stored(&document(session).await?).expect("an insight"))
}

#[laravel::test(app = simulated_app)]
async fn a_session_is_indexed_with_what_happened_in_it(app: Application) -> laravel::Result<()> {
    sign_in(&app, &lena()).await;
    repository_secret().await;
    let disk = storage::fake("local")?;
    let mut archive = deleted_archive("lena", "kitchen", 7).await?;
    keep(
        &disk,
        &mut archive,
        &tar_of(&[(INSIGHTS_PATH, INSIGHTS.as_bytes().to_vec())]),
    )
    .await?;
    index::run(10).await?;

    let found = session(&archive, "s-insights").await?;
    assert_eq!(found.via, Some(Via::Direct));
    assert_eq!(found.effort.as_deref(), Some("high"));
    assert_eq!(found.permission_mode.as_deref(), Some("acceptEdits"), "the last one");
    assert_eq!(found.plan_mode, Some(true), "a turn ran in plan mode");
    assert_eq!(found.cli_version.as_deref(), Some("2.1.336"));
    assert_eq!(found.prompts, 2, "a background task that ended is no prompt");
    // Two parallel calls from second 10 to 40 count once, an edit 1, three test runs 10 each, a
    // background command 1; the 45 minutes of one command are idle.
    assert_eq!(found.tool_seconds, Some(30 + 1 + 30 + 1));
    // 10 to the first call; 10 and 9 around the edit; 10 before each other call; 10 after the
    // long command; 10 and 2 after the answer; 8 and 4 after the second prompt; 10 at the end.
    assert_eq!(found.model_seconds, Some(10 + 10 + 9 + 30 + 10 + 12 + 12 + 10));
    // The question, and the prompt that came ten minutes after the turn ended. The wait for the
    // background task is no wait for a person.
    assert_eq!(found.waiting_seconds, Some(120 + 600));
    assert_eq!(found.interruptions, Some(1));
    assert_eq!(found.tested, Some(Tested::Passed), "by the background run");
    assert_eq!(found.loops, Some(1));

    let insight = insight(&found).await?;
    let kinds: Vec<(&str, Tone)> = insight
        .findings
        .iter()
        .map(|finding| {
            let kind = match finding.kind {
                FindingKind::Loop { .. } => "loop",
                FindingKind::Compaction { .. } => "compaction",
                FindingKind::TestedFinish => "tested_finish",
                _ => "another",
            };
            (kind, finding.tone)
        })
        .collect();
    assert_eq!(
        kinds,
        [
            ("loop", Tone::Bad),
            ("compaction", Tone::Warn),
            ("tested_finish", Tone::Good)
        ]
    );
    let FindingKind::Loop {
        call,
        failures,
        seconds,
        cost_usd,
        ..
    } = &insight.findings[0].kind
    else {
        panic!("not a loop");
    };
    assert_eq!(call, "KITCHEN_VALUE=[secret] cargo test archive");
    assert_eq!((*failures, *seconds), (3, Some(50)));
    // Three turns of 1,000 tokens in at 4, 29,000 from the cache at 0.2 and 100 out at 20.
    assert!((cost_usd.unwrap() - 3.0 * 0.0118).abs() < 1e-9);
    assert_eq!(
        insight.findings[1].kind,
        FindingKind::Compaction {
            context_tokens_before: Some(20_000),
            context_tokens_after: Some(8_000),
        },
        "the boundary and the summary are one compaction"
    );
    assert_eq!(insight.series.len() as i64, found.turns);
    assert_eq!(insight.series[0].context_tokens, 20_000);
    assert!(insight.added_tokens_estimate.shell_output > 0);
    assert!(!document(&found).await?.contains(SECRET));

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn what_an_agent_does_not_record_is_null(app: Application) -> laravel::Result<()> {
    sign_in(&app, &lena()).await;
    let disk = storage::fake("local")?;
    let mut archive = deleted_archive("lena", "kitchen", 7).await?;
    keep(&disk, &mut archive, &every_native_agent().await).await?;
    index::run(10).await?;

    let agy = session(&archive, AGY_ID).await?;
    assert_eq!((agy.effort, agy.permission_mode, agy.cli_version), (None, None, None));
    assert_eq!(
        (agy.model_seconds, agy.tool_seconds, agy.waiting_seconds),
        (None, None, None)
    );
    assert_eq!((agy.plan_mode, agy.interruptions), (None, None));
    assert_eq!(agy.tested, None, "it wrote a text file, which no test covers");

    let codex = session(&archive, "01a2805a-60b2-7480-a974-0625b714b290").await?;
    assert_eq!(
        (codex.waiting_seconds, codex.interruptions),
        (None, None),
        "no turn end"
    );
    assert_eq!(codex.tool_seconds, Some(1 + 5 + 5));
    assert_eq!(codex.tested, None, "nothing was edited");

    let thread = session(&archive, "thr-a").await?;
    assert_eq!((thread.waiting_seconds, thread.permission_mode), (None, None));

    Ok(())
}

/// The tables of T3 that say how a thread ran, for `thr-a`: a run in plan mode a person cut off,
/// and one with a question.
const RUNS: &str = r#"
ALTER TABLE orchestration_v2_projection_threads ADD COLUMN runtime_mode TEXT;
ALTER TABLE orchestration_v2_projection_threads ADD COLUMN interaction_mode TEXT;
UPDATE orchestration_v2_projection_threads SET runtime_mode = 'full-access', interaction_mode = 'default';
CREATE TABLE orchestration_v2_projection_runs (run_id TEXT, thread_id TEXT, ordinal INTEGER, status TEXT, completed_at TEXT, payload_json TEXT);
INSERT INTO orchestration_v2_projection_runs VALUES
 ('r1', 'thr-a', 1, 'interrupted', '2026-12-16T19:00:10.000Z', '{"modelSelection":{"model":"gpt-5.5","options":[{"id":"reasoningEffort","value":"low"}]}}'),
 ('r2', 'thr-a', 2, 'completed', '2026-12-16T19:02:00.000Z', '{"modelSelection":{"model":"gpt-5.5","options":[{"id":"reasoningEffort","value":"xhigh"}]}}');
CREATE TABLE orchestration_v2_projection_run_attempts (attempt_id TEXT, thread_id TEXT, payload_json TEXT);
INSERT INTO orchestration_v2_projection_run_attempts VALUES
 ('a1', 'thr-a', '{"startedModes":{"runtimeMode":"full-access","interactionMode":"plan"}}'),
 ('a2', 'thr-a', '{"startedModes":{"runtimeMode":"full-access","interactionMode":"default"}}');
CREATE TABLE orchestration_v2_projection_runtime_requests (runtime_request_id TEXT, thread_id TEXT, created_at TEXT, resolved_at TEXT);
INSERT INTO orchestration_v2_projection_runtime_requests VALUES
 ('q1', 'thr-a', '2026-12-16T19:01:20.000Z', '2026-12-16T19:01:50.000Z');
INSERT INTO orchestration_v2_projection_turn_items VALUES
 ('i08', 'thr-a', 6, 'user_message', 'completed', '2026-12-16T19:01:10.000Z', '{"createdBy":"user","text":"Go on"}'),
 ('i09', 'thr-a', 7, 'dynamic_tool', 'completed', '2026-12-16T19:01:55.000Z', '{"toolName":"t3-code.pull_request_create","input":{"title":"Fix"},"startedAt":"2026-12-16T19:01:52.000Z"}'),
 ('i10', 'thr-a', 8, 'approval_request', 'completed', '2026-12-16T19:01:50.000Z', '{"startedAt":"2026-12-16T19:01:20.000Z"}');
"#;

#[laravel::test(app = simulated_app)]
async fn a_thread_and_the_session_it_runs_on_count_once(app: Application) -> laravel::Result<()> {
    sign_in(&app, &lena()).await;
    let disk = storage::fake("local")?;
    let mut archive = deleted_archive("lena", "kitchen", 7).await?;
    keep(
        &disk,
        &mut archive,
        &tar_of(&[
            (CLAUDE_PATH, CLAUDE.as_bytes().to_vec()),
            (SUBAGENT_PATH, SUBAGENT.as_bytes().to_vec()),
            (TURNS_PATH, TURNS.as_bytes().to_vec()),
            (INSIGHTS_PATH, INSIGHTS.as_bytes().to_vec()),
            (CODEX_PATH, CODEX.as_bytes().to_vec()),
            (T3_PATH, t3_database_then(&format!("{PROVIDER_THREADS}{RUNS}")).await),
        ]),
    )
    .await?;
    index::run(10).await?;

    let thread = session(&archive, "thr-a").await?;
    assert_eq!(thread.via, Some(Via::T3));
    assert_eq!(thread.permission_mode.as_deref(), Some("full-access"));
    assert_eq!(thread.plan_mode, Some(true), "one run was in plan mode");
    assert_eq!(thread.effort.as_deref(), Some("xhigh"), "the last run's");
    assert_eq!(thread.interruptions, Some(1));
    assert_eq!(
        thread.waiting_seconds,
        Some(60 + 30),
        "for the second prompt and the answer"
    );
    assert!(thread.pull_opened, "by T3's tool");

    for (key, expected) in [
        ("01a2805a-60b2-7480-a974-0625b714b290", Via::T3),
        ("s-turns", Via::T3),
        ("s-1", Via::T3),
        ("agent-a1", Via::T3),
        ("s-insights", Via::Direct),
    ] {
        assert_eq!(session(&archive, key).await?.via, Some(expected), "{key}");
    }

    let rows = rows(&archive).await?;
    assert_eq!(rows.len(), 7);
    let sessions = counted(rows.clone());
    assert_eq!(sessions.len(), 5, "two threads run on two of the others");
    let merged = sessions
        .iter()
        .find(|counted| counted.session.agent == Agent::Codex)
        .expect("Codex's session");
    assert_eq!(merged.session.input_tokens, 31_554);
    assert_eq!(
        merged.titled().title.as_deref(),
        Some("Review the diff"),
        "the thread's"
    );
    assert_eq!(merged.permission_mode().as_deref(), Some("full-access"));
    assert_eq!(merged.plan_mode(), Some(true));
    assert_eq!(merged.waiting_seconds(), Some(90), "Codex did not record it, T3 did");
    let threads: Vec<AgentSession> = rows.into_iter().filter(|row| row.agent == Agent::T3).collect();
    assert_eq!(
        counted(threads).len(),
        2,
        "a thread whose session is not among the rows counts by itself"
    );

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn reading_again_replaces_the_insight_and_keeps_what_a_person_wrote(app: Application) -> laravel::Result<()> {
    sign_in(&app, &lena()).await;
    let disk = storage::fake("local")?;
    let mut archive = deleted_archive("lena", "kitchen", 7).await?;
    keep(
        &disk,
        &mut archive,
        &tar_of(&[(INSIGHTS_PATH, INSIGHTS.as_bytes().to_vec())]),
    )
    .await?;
    index::run(10).await?;
    let mut rated = session(&archive, "s-insights").await?;
    update!(rated {
        rating: Some(2_i64),
        evaluation: Some(json!({"state": "done"}).to_string()),
        via: None::<Via>,
        loops: None::<i64>,
    })
    .await?;
    AgentSessionInsight::query().delete().await?;
    let id = archive.id;
    laravel::db::query!("UPDATE archives SET index_version = 4 WHERE id = {id}")
        .update()
        .await?;

    assert_eq!(index::run(10).await?, 1, "an archive of the index before is read again");

    let again = session(&archive, "s-insights").await?;
    assert_eq!((again.id, again.rating), (rated.id, Some(2)));
    assert_eq!(again.evaluation, rated.evaluation);
    assert_eq!((again.via, again.loops), (Some(Via::Direct), Some(1)));
    assert_eq!(insight(&again).await?.findings.len(), 3);

    index::forget(archive.id).await?;
    assert_eq!(AgentSessionInsight::query().count().await?, 0);

    Ok(())
}

/// A secret the Kitchen learns later is taken out of the stored insight, also when the archive's
/// file is gone, and is hidden on the page before that.
#[laravel::test(app = simulated_app)]
async fn a_secret_learned_later_leaves_the_stored_insight_and_the_page(app: Application) -> laravel::Result<()> {
    let browser = sign_in(&app, &lena()).await;
    let disk = storage::fake("local")?;
    let mut archive = deleted_archive("lena", "kitchen", 7).await?;
    keep(
        &disk,
        &mut archive,
        &tar_of(&[(INSIGHTS_PATH, INSIGHTS.as_bytes().to_vec())]),
    )
    .await?;
    index::run(10).await?;
    let found = session(&archive, "s-insights").await?;
    assert!(document(&found).await?.contains(SECRET), "nobody knew it yet");

    repository_secret().await;
    let page = app
        .get(format!("/stats/sessions/{}", found.id))
        .with_cookies_from(&browser)
        .await;
    page.assert_ok();
    let shown = page.assert_inertia().prop("insight").expect("insight").clone();
    assert_eq!(
        shown["findings"][0],
        json!({
            "at": "2026-12-21T09:01:50Z",
            "tone": "bad",
            "kind": "loop",
            "tool": "Bash",
            "call": "KITCHEN_VALUE=[secret] cargo test archive",
            "failures": 3,
            "seconds": 50,
            "cost_usd": shown["findings"][0]["cost_usd"],
        })
    );
    assert_eq!((&shown["via"], &shown["tested"]), (&json!("direct"), &json!("passed")));
    assert_eq!(shown["idle_seconds"], json!(found.duration_seconds - 62 - 103 - 720));

    disk.put(&archive.path(), b"not a tar".to_vec()).await?;
    index::run(10).await?;
    let redacted = document(&found).await?;
    assert!(!redacted.contains(SECRET));
    assert_eq!(insight(&found).await?.findings.len(), 3);

    Ok(())
}

/// A value the Kitchen learns later, with spaces in it, that crosses the place where a page cuts
/// a finding or a title: nothing of it is left, though the archive cannot be read again.
#[laravel::test(app = simulated_app)]
async fn a_value_across_the_cut_leaves_nothing_behind(app: Application) -> laravel::Result<()> {
    let browser = sign_in(&app, &lena()).await;
    let disk = storage::fake("local")?;
    let value = "correct horse battery staple of the kitchen";
    let across = |cut: usize| {
        format!(
            "{}{value} and more words after it, so that a page still has to cut this text",
            "x ".repeat((cut - 20) / 2)
        )
    };
    let user =
        |content: Value| json!({"type": "user", "timestamp": "2026-12-21T09:00:00Z", "message": {"content": content}});
    let mut lines = vec![user(json!(across(200)))];
    for n in 0..3 {
        let id = format!("t{n}");
        lines.push(
            json!({"type": "assistant", "timestamp": "2026-12-21T09:00:00Z", "message": {"content": [
            {"type": "tool_use", "id": id, "name": "Bash", "input": {"command": across(300)}}]}}),
        );
        lines.push(user(
            json!([{"type": "tool_result", "tool_use_id": id, "is_error": true, "content": "Exit code 1"}]),
        ));
    }
    let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
    let mut archive = deleted_archive("lena", "kitchen", 7).await?;
    keep(&disk, &mut archive, &tar_of(&[(INSIGHTS_PATH, text.into_bytes())])).await?;
    index::run(10).await?;
    disk.put(&archive.path(), b"not a tar".to_vec()).await?;

    let admin = app::models::User::factory().create().await?;
    app::actions::repository_secrets::set(
        &app::testing::repository("moyn-dev/kitchen"),
        &app::actions::launch::SecretName::parse("PHRASE").unwrap(),
        value,
        &admin,
    )
    .await
    .unwrap();
    index::run(10).await?;

    let found = session(&archive, "s-insights").await?;
    let stored = format!(
        "{} {}",
        document(&found).await?,
        found.title.clone().unwrap_or_default()
    );
    assert!(!stored.contains("correct"), "{stored}");
    let page = app
        .get(format!("/stats/sessions/{}", found.id))
        .with_cookies_from(&browser)
        .await;
    let shown = page.assert_inertia().prop("insight").expect("insight").clone();
    let call = shown["findings"][0]["call"].as_str().expect("a call");
    assert_eq!(call.chars().count(), 300, "a page still shows a short text");
    let title = page.assert_inertia().prop("session").expect("session")["title"].clone();
    assert_eq!(title.as_str().expect("a title").chars().count(), 200);

    Ok(())
}

/// A title an older index cut in the middle of a value.
#[laravel::test(app = simulated_app)]
async fn a_title_cut_before_loses_the_start_of_a_value_too(app: Application) -> laravel::Result<()> {
    sign_in(&app, &lena()).await;
    let disk = storage::fake("local")?;
    let mut archive = deleted_archive("lena", "kitchen", 7).await?;
    keep(
        &disk,
        &mut archive,
        &tar_of(&[(INSIGHTS_PATH, INSIGHTS.as_bytes().to_vec())]),
    )
    .await?;
    index::run(10).await?;
    let mut old = session(&archive, "s-insights").await?;
    update!(old {
        title: Some(format!("{}T3SECRET", "x ".repeat(96)))
    })
    .await?;
    disk.put(&archive.path(), b"not a tar".to_vec()).await?;

    repository_secret().await;
    index::run(10).await?;

    let title = session(&archive, "s-insights").await?.title.expect("a title");
    assert!(!title.contains("T3SEC"), "{title}");

    Ok(())
}

/// A thread a person forked goes on by itself; one that a thread's agent started is its subagent.
#[laravel::test(app = simulated_app)]
async fn a_fork_of_a_thread_is_no_subagent(app: Application) -> laravel::Result<()> {
    sign_in(&app, &lena()).await;
    let disk = storage::fake("local")?;
    for (number, relation, parent) in [(7, "fork", None), (8, "subagent", Some("thr-a"))] {
        let mut archive = deleted_archive("lena", "kitchen", number).await?;
        let database = t3_database_then(&format!(
            "UPDATE orchestration_v2_projection_threads \
             SET payload_json = json_set(payload_json, '$.lineage.relationshipToParent', '{relation}') \
             WHERE thread_id = 'thr-sub';"
        ))
        .await;
        keep(&disk, &mut archive, &tar_of(&[(T3_PATH, database)])).await?;
        index::run(10).await?;

        assert_eq!(
            session(&archive, "thr-sub").await?.parent_key.as_deref(),
            parent,
            "{relation}"
        );
    }

    Ok(())
}
