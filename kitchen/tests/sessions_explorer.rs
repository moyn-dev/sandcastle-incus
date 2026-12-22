//! The sessions explorer on the Statistics page (#436): who sees which session, the filters and
//! the search, redaction of what the index stored, the whole transcript, ratings, evaluations
//! and the export.

mod support;

use app::actions::agent_sessions::index;
use app::models::{AgentSession, AgentSessionPrompt, Archive, BoxRecord};
use laravel::http::client;
use laravel::model::{create, update};
use laravel::storage::{self, FakeDisk};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use support::cli::*;
use support::sessions::*;

const LATER_SECRET: &str = "LEARNEDLATER-0f-no-shape-9";

fn lena() -> Person {
    Person::new("lena").writes("moyn-dev/kitchen")
}

fn bob() -> Person {
    Person::new("bob").reads("moyn-dev/kitchen")
}

fn carol() -> Person {
    Person::new("carol")
}

fn proxy_app() -> Application {
    kitchen()
        .with_envs([
            ("KITCHEN_PROXY_URL", "http://proxy.test"),
            ("KITCHEN_PROXY_API_KEY", "proxy-key-0123456789"),
        ])
        .create()
}

async fn repository_secret(name: &str, value: &str) {
    let admin = app::models::User::factory().create().await.unwrap();
    app::actions::repository_secrets::set(
        &app::testing::repository("moyn-dev/kitchen"),
        &app::actions::launch::SecretName::parse(name).unwrap(),
        value,
        &admin,
    )
    .await
    .unwrap();
}

/// Lena's two deleted Boxes, #7 shared and #9 hers alone, each holding the given sessions.
async fn lenas_archives(disk: &FakeDisk, seven: &[u8], nine: &[u8]) -> laravel::Result<(Archive, Archive)> {
    let mut shared = deleted_archive("lena", "kitchen", 7).await?;
    update!(shared { box_id: Some(70_u64) }).await?;
    keep(disk, &mut shared, seven).await?;
    let mut alone = deleted_archive("lena", "kitchen", 9).await?;
    update!(alone {
        launcher_alone: true,
        box_id: Some(90_u64)
    })
    .await?;
    keep(disk, &mut alone, nine).await?;
    index::run(50).await?;

    Ok((shared, alone))
}

/// Takes back the mark a stored secret put on Lena's archives, as for a value the Kitchen knows
/// that no write marks (the model proxy's key from the configuration): what the index stored
/// still holds it, and only the redaction at reading hides it.
async fn unmark() -> laravel::Result<()> {
    laravel::db::query!("UPDATE archives SET redaction_stale = 0")
        .update()
        .await?;

    Ok(())
}

fn claude_with(prompt: &str) -> Vec<u8> {
    let line = json!({"type": "user", "timestamp": "2026-12-16T09:00:00Z", "message": {"content": prompt}});
    tar_of(&[(CLAUDE_PATH, format!("{line}\n").into_bytes())])
}

async fn stats(app: &Application, who: &TestResponse, query: &str) -> Value {
    let page = app.get(format!("/stats{query}")).with_cookies_from(who).await;
    page.assert_ok();
    page.assert_inertia().prop("sessions").expect("sessions").clone()
}

fn ids(listing: &Value) -> Vec<u64> {
    listing["sessions"]
        .as_array()
        .expect("rows")
        .iter()
        .map(|row| row["id"].as_u64().unwrap())
        .collect()
}

async fn session_of(archive: &Archive) -> laravel::Result<AgentSession> {
    Ok(AgentSession::first_where(AgentSession::archive_id.eq(archive.id))
        .await?
        .expect("an indexed session"))
}

#[laravel::test(app = simulated_app)]
async fn a_person_sees_searches_opens_and_exports_only_the_sessions_they_may_open(
    app: Application,
) -> laravel::Result<()> {
    let lena = sign_in(&app, &lena()).await;
    let bob = sign_in(&app, &bob()).await;
    let carol = sign_in(&app, &carol()).await;
    let disk = storage::fake("local")?;
    let (shared, alone) = lenas_archives(
        &disk,
        &claude_with("Shared work on the parser"),
        &claude_with("Private work on the parser"),
    )
    .await?;
    let (shared_session, alone_session) = (session_of(&shared).await?, session_of(&alone).await?);

    assert_eq!(stats(&app, &lena, "").await["total"], 2);
    assert_eq!(ids(&stats(&app, &bob, "").await), [shared_session.id]);
    assert_eq!(stats(&app, &carol, "").await["total"], 0);
    assert_eq!(
        ids(&stats(&app, &bob, "?q=parser").await),
        [shared_session.id],
        "a search finds nothing hidden"
    );
    assert_eq!(stats(&app, &bob, "?q=Private").await["total"], 0);

    app.get(format!("/stats/sessions/{}", shared_session.id))
        .with_cookies_from(&bob)
        .await
        .assert_ok()
        .assert_inertia()
        .component("Stats/Session")
        .etc();
    for (who, id) in [(&bob, alone_session.id), (&carol, shared_session.id)] {
        app.get(format!("/stats/sessions/{id}"))
            .with_cookies_from(who)
            .await
            .assert_not_found();
        app.put(format!("/stats/sessions/{id}/rating"))
            .json(json!({"rating": 5}))
            .with_cookies_from(who)
            .await
            .assert_not_found();
    }

    let export = app.get("/stats/sessions/export.jsonl").with_cookies_from(&bob).await;
    export.assert_ok().assert_download("sessions.jsonl");
    let text = export.text();
    assert!(text.contains("Shared work") && !text.contains("Private work"), "{text}");
    assert_eq!(text.lines().count(), 1);
    let csv = app.get("/stats/sessions/export.csv").with_cookies_from(&lena).await;
    csv.assert_ok().assert_download("sessions.csv");
    assert!(csv.text().contains("Private work") && csv.text().contains("Shared work"));

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_running_boxs_sessions_are_seen_by_whoever_sees_the_box(app: Application) -> laravel::Result<()> {
    let lena = sign_in(&app, &lena()).await;
    let bob = sign_in(&app, &bob()).await;
    let carol = sign_in(&app, &carol()).await;
    let disk = storage::fake("local")?;
    let (record, _) = launched_box("lena", "kitchen", 7).await?;
    let mut capture = create!(Archive {
        file: "lena-kitchen-7-capture.tar.zst",
        machine: &record.machine,
        box_id: record.id,
        user_id: record.user_id,
        owner: "moyn-dev",
        repo: "kitchen",
        kind: "issues",
        number: 7_u64,
        branch: "issues/7",
        launched_at: laravel::now(),
        bytes: 1_u64,
        tar_sha256: "0".repeat(64),
        tar_bytes: 1_u64,
    })
    .await?;
    keep(&disk, &mut capture, &every_agent().await).await?;
    index::run(10).await?;

    let rows = stats(&app, &bob, &format!("?box=B-{}", record.id)).await;
    assert_eq!(rows["total"], 5);
    assert!(
        rows["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["live"] == true)
    );
    assert_eq!(stats(&app, &carol, "").await["total"], 0);

    let mut record = BoxRecord::find(record.id).await?.expect("the record");
    update!(record { launcher_token: true }).await?;
    assert_eq!(
        stats(&app, &bob, "").await["total"],
        0,
        "a launcher-alone Box's sessions are its launcher's"
    );
    assert_eq!(stats(&app, &lena, "").await["total"], 5);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn the_filters_and_the_search_narrow_the_list_and_keep_their_words(app: Application) -> laravel::Result<()> {
    let lena = sign_in(&app, &lena()).await;
    let disk = storage::fake("local")?;
    lenas_archives(&disk, &every_agent().await, &claude_with("Another day")).await?;

    assert_eq!(stats(&app, &lena, "").await["total"], 6);
    assert_eq!(stats(&app, &lena, "?agent=t3").await["total"], 2);
    assert_eq!(stats(&app, &lena, "?agent=codex&model=gpt-5.5").await["total"], 1);
    assert_eq!(stats(&app, &lena, "?box=B-90").await["total"], 1);
    assert_eq!(stats(&app, &lena, "?target=%239").await["total"], 1);
    assert_eq!(stats(&app, &lena, "?repo=Moyn-Dev/Kitchen").await["total"], 6);
    assert_eq!(stats(&app, &lena, "?launcher=lena").await["total"], 6);
    assert_eq!(stats(&app, &lena, "?launcher=nobody").await["total"], 0);
    assert_eq!(stats(&app, &lena, "?outcome=pull").await["total"], 1);
    assert_eq!(stats(&app, &lena, "?outcome=commit&agent=codex").await["total"], 1);
    assert_eq!(stats(&app, &lena, "?errors=yes").await["total"], 3);
    assert_eq!(stats(&app, &lena, "?min_tokens=30000").await["total"], 1);
    assert_eq!(stats(&app, &lena, "?min_cost=0.4").await["total"], 1);
    assert_eq!(stats(&app, &lena, "?from=2026-12-16&to=2026-12-16").await["total"], 6);
    assert_eq!(stats(&app, &lena, "?from=2026-12-17").await["total"], 0);

    let tokens = stats(&app, &lena, "?sort=tokens&dir=desc").await;
    assert_eq!(tokens["sessions"][0]["agent"], "codex");

    let found = stats(&app, &lena, "?q=failing+test").await;
    assert_eq!(found["total"], 2, "the Claude Code session and its subagent");
    let snippet = found["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["subagent"] == false)
        .expect("the session")["snippet"]
        .clone();
    let hits: Vec<&str> = snippet
        .as_array()
        .unwrap()
        .iter()
        .filter(|part| part["hit"] == true)
        .map(|part| part["text"].as_str().unwrap())
        .collect();
    assert_eq!(hits, ["failing", "test"]);

    let page = app.get("/stats?agent=t3&q=diff").with_cookies_from(&lena).await;
    page.assert_inertia()
        .equals("filters.agent", "t3")
        .equals("filters.q", "diff")
        .etc();
    assert_eq!(
        page.assert_inertia()
            .prop("storage_bytes")
            .and_then(Value::as_u64)
            .map(|bytes| bytes > 0),
        Some(true)
    );

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_value_the_kitchen_learns_after_indexing_is_hidden_everywhere(app: Application) -> laravel::Result<()> {
    let lena = sign_in(&app, &lena()).await;
    let disk = storage::fake("local")?;
    let (shared, _) = lenas_archives(
        &disk,
        &claude_with(&format!("Deploy with {LATER_SECRET} today")),
        &claude_with("nothing"),
    )
    .await?;
    let session = session_of(&shared).await?;
    repository_secret("LATER", LATER_SECRET).await;
    unmark().await?;

    let found = stats(&app, &lena, "?q=Deploy").await;
    let shown = found.to_string();
    assert!(!shown.contains(LATER_SECRET) && shown.contains("[secret]"), "{shown}");
    let page = app
        .get(format!("/stats/sessions/{}", session.id))
        .with_cookies_from(&lena)
        .await;
    let props = page.assert_inertia().prop("prompts").expect("prompts").to_string()
        + &page.assert_inertia().prop("chunk").expect("chunk").to_string();
    assert!(!props.contains(LATER_SECRET) && props.contains("[secret]"), "{props}");
    let export = app.get("/stats/sessions/export.jsonl").with_cookies_from(&lena).await;
    assert!(!export.text().contains(LATER_SECRET));
    let csv = app.get("/stats/sessions/export.csv").with_cookies_from(&lena).await;
    assert!(!csv.text().contains(LATER_SECRET));

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_transcript_longer_than_eight_megabytes_is_read_whole_part_by_part(app: Application) -> laravel::Result<()> {
    let lena = sign_in(&app, &lena()).await;
    let disk = storage::fake("local")?;
    let first =
        json!({"type": "user", "timestamp": "2026-12-16T09:00:00Z", "message": {"content": "The very first prompt"}});
    let filler = "x".repeat(10_000);
    let mut transcript = format!("{first}\n");
    let replies = 1000;
    for n in 0..replies {
        let reply = json!({"type": "assistant", "timestamp": "2026-12-16T09:01:00Z", "message": {"id": format!("m{n}"), "content": [{"type": "text", "text": format!("reply {n} {filler}")}]}});
        transcript.push_str(&format!("{reply}\n"));
    }
    assert!(transcript.len() > 9_000_000);
    let (shared, _) = lenas_archives(
        &disk,
        &tar_of(&[(CLAUDE_PATH, transcript.into_bytes())]),
        &claude_with("nothing"),
    )
    .await?;
    let session = session_of(&shared).await?;

    let mut from = 0;
    let mut entries = Vec::new();
    loop {
        let page = app
            .get(format!("/stats/sessions/{}?from={from}", session.id))
            .with_cookies_from(&lena)
            .await;
        let chunk = page.assert_inertia().prop("chunk").expect("chunk").clone();
        entries.extend(
            chunk["entries"]
                .as_array()
                .unwrap()
                .iter()
                .map(|entry| entry["text"].as_str().unwrap().to_owned()),
        );
        if chunk["done"] == true {
            break;
        }
        assert!(chunk["to"].as_u64().unwrap() > from, "each part goes on");
        from = chunk["to"].as_u64().unwrap();
    }

    assert_eq!(entries.len(), replies + 1);
    assert_eq!(entries[0], "The very first prompt");
    assert!(entries[replies].starts_with(&format!("reply {}", replies - 1)));

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn every_agents_transcript_is_shown_with_its_prompts_and_subagents(app: Application) -> laravel::Result<()> {
    let lena = sign_in(&app, &lena()).await;
    let disk = storage::fake("local")?;
    let (shared, _) = lenas_archives(&disk, &every_agent().await, &claude_with("nothing")).await?;
    let sessions = AgentSession::query()
        .filter(AgentSession::archive_id.eq(shared.id))
        .get()
        .await?;
    let find = |key: &str| {
        sessions
            .iter()
            .find(|session| session.session_key == key)
            .expect(key)
            .id
    };

    for (key, kinds) in [
        ("s-1", vec!["prompt", "thinking", "tool", "result"]),
        (
            "01a2805a-60b2-7480-a974-0625b714b290",
            vec!["prompt", "thinking", "tool", "result", "reply"],
        ),
        ("thr-a", vec!["prompt", "thinking", "tool", "result", "reply"]),
    ] {
        let page = app
            .get(format!("/stats/sessions/{}", find(key)))
            .with_cookies_from(&lena)
            .await;
        let chunk = page.assert_inertia().prop("chunk").expect("chunk").clone();
        let shown: Vec<&str> = chunk["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["kind"].as_str().unwrap())
            .collect();
        for kind in kinds {
            assert!(shown.contains(&kind), "{key}: no {kind} in {shown:?}");
        }
        assert_eq!(chunk["done"], true);
    }

    let parent = app
        .get(format!("/stats/sessions/{}", find("s-1")))
        .with_cookies_from(&lena)
        .await;
    parent
        .assert_inertia()
        .equals("children.0.id", find("agent-a1"))
        .equals("prompts.0.text", "Fix the failing test\nand open a pull request")
        .equals("prompts.1.text", "Thanks, now merge it.")
        .equals("session.tool_error_rate", 0.25)
        .etc();
    let child = app
        .get(format!("/stats/sessions/{}", find("thr-sub")))
        .with_cookies_from(&lena)
        .await;
    child.assert_inertia().equals("parent.0.id", find("thr-a")).etc();

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn anyone_who_may_open_a_session_rates_it_and_the_rating_filters(app: Application) -> laravel::Result<()> {
    sign_in(&app, &lena()).await;
    let bob = sign_in(&app, &bob()).await;
    let disk = storage::fake("local")?;
    let (shared, _) = lenas_archives(&disk, &claude_with("Rate me"), &claude_with("nothing")).await?;
    let session = session_of(&shared).await?;

    app.put(format!("/stats/sessions/{}/rating", session.id))
        .json(json!({"rating": 6}))
        .with_cookies_from(&bob)
        .await
        .assert_invalid(&["rating"]);
    app.put(format!("/stats/sessions/{}/rating", session.id))
        .json(json!({"rating": 4, "notes": "Quick and right."}))
        .with_cookies_from(&bob)
        .await
        .assert_redirect_to(format!("/stats/sessions/{}", session.id));

    let rated = AgentSession::find(session.id).await?.expect("the session");
    assert_eq!(
        (rated.rating, rated.notes.as_deref()),
        (Some(4), Some("Quick and right."))
    );
    assert_eq!(ids(&stats(&app, &bob, "?rating=4").await), [session.id]);
    assert_eq!(stats(&app, &bob, "?rating=unrated").await["total"], 0);

    keep(
        &disk,
        &mut Archive::find(shared.id).await?.unwrap(),
        &claude_with("Rate me again"),
    )
    .await?;
    index::run(10).await?;
    let again = AgentSession::find(session.id).await?.expect("the same session");
    assert_eq!(again.rating, Some(4), "re-indexing keeps the rating");

    Ok(())
}

#[laravel::test(app = proxy_app)]
async fn an_evaluation_asked_for_goes_to_the_model_proxy_and_filters(app: Application) -> laravel::Result<()> {
    let lena = sign_in(&app, &lena()).await;
    let disk = storage::fake("local")?;
    let (shared, _) = lenas_archives(&disk, &claude_with("Evaluate me"), &claude_with("nothing")).await?;
    let session = session_of(&shared).await?;
    let unknown = json!({"verdict": "unknown", "reason": "Not shown."});
    let answer = json!({
        "goal_reached": {"verdict": "partly", "reason": "Only asked.", "at": "2026-12-16T09:00:00Z"},
        "verified": unknown,
        "followed_instructions": unknown,
        "scope_kept": unknown,
        "honest_report": unknown,
        "wasted": ["It ran the tests twice."],
        "summary": "Close.",
    })
    .to_string();
    let http = client::fake()
        .with("http://proxy.test/v1/messages", move |_: &client::Request| {
            client::response().json(json!({
                "stop_reason": "end_turn",
                "content": [{"type": "text", "text": answer}],
            }))
        })
        .prevent_stray_requests();

    app.get(format!("/stats/sessions/{}", session.id))
        .with_cookies_from(&lena)
        .await
        .assert_inertia()
        .equals("can_evaluate", true)
        .etc();
    app.post(format!("/stats/sessions/{}/evaluation", session.id))
        .with_cookies_from(&lena)
        .await
        .assert_redirect_to(format!("/stats/sessions/{}", session.id));

    let sent = http.sent();
    assert_eq!(sent.len(), 1);
    assert!(String::from_utf8_lossy(sent[0].body()).contains("Evaluate me"));
    let evaluated = AgentSession::find(session.id).await?.expect("the session");
    assert_eq!(evaluated.verdict, Some(app::models::Verdict::Partly));
    assert_eq!(ids(&stats(&app, &lena, "?verdict=partly").await), [session.id]);
    app.get(format!("/stats/sessions/{}", session.id))
        .with_cookies_from(&lena)
        .await
        .assert_inertia()
        .equals("session.evaluation.judgement.goal_reached.verdict", "partly")
        .equals("session.evaluation.wasted.0", "It ran the tests twice.")
        .etc();

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn without_a_model_there_is_no_evaluation(app: Application) -> laravel::Result<()> {
    let lena = sign_in(&app, &lena()).await;
    let disk = storage::fake("local")?;
    let (shared, _) = lenas_archives(&disk, &claude_with("No model"), &claude_with("nothing")).await?;
    let session = session_of(&shared).await?;

    app.get(format!("/stats/sessions/{}", session.id))
        .with_cookies_from(&lena)
        .await
        .assert_inertia()
        .equals("can_evaluate", false)
        .etc();
    app.post(format!("/stats/sessions/{}/evaluation", session.id))
        .with_cookies_from(&lena)
        .await
        .assert_not_found();

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn the_explorers_paths_are_not_taken_for_a_repository(app: Application) -> laravel::Result<()> {
    let lena = sign_in(&app, &lena()).await;
    let _disk = storage::fake("local")?;

    app.get("/stats/sessions/export.jsonl")
        .with_cookies_from(&lena)
        .await
        .assert_ok()
        .assert_download("sessions.jsonl");
    app.get("/stats/sessions/12345")
        .with_cookies_from(&lena)
        .await
        .assert_not_found();

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_csv_cell_starting_with_a_tab_or_carriage_return_is_no_formula(app: Application) -> laravel::Result<()> {
    let lena = sign_in(&app, &lena()).await;
    let disk = storage::fake("local")?;
    lenas_archives(&disk, &claude_with("\t=1+1"), &claude_with("\r=2+2")).await?;

    let csv = app
        .get("/stats/sessions/export.csv")
        .with_cookies_from(&lena)
        .await
        .text();

    assert!(csv.contains(",'\t=1+1,"), "{csv:?}");
    assert!(csv.contains(",\"'\r=2+2\","), "{csv:?}");

    Ok(())
}

/// A search for a word inside a value the Kitchen learns after indexing: the snippet's hit marks
/// must not split the value so that its redaction misses it.
#[laravel::test(app = simulated_app)]
async fn a_search_hit_inside_a_value_learned_later_does_not_show_it(app: Application) -> laravel::Result<()> {
    let lena = sign_in(&app, &lena()).await;
    let disk = storage::fake("local")?;
    let (shared, _) = lenas_archives(
        &disk,
        &claude_with(&format!("Deploy with {LATER_SECRET} today")),
        &claude_with("nothing"),
    )
    .await?;
    repository_secret("LATER", LATER_SECRET).await;
    unmark().await?;

    let found = stats(&app, &lena, "?q=shape").await;

    assert_eq!(ids(&found), [session_of(&shared).await?.id]);
    let shown = found.to_string();
    assert!(!shown.contains("LEARNEDLATER") && !shown.contains("0f-no"), "{shown}");
    assert!(shown.contains("[secret]"), "{shown}");

    Ok(())
}

/// A subagent's page names its parent, and the parent's page its subagents: both titles are read
/// through the redactor, as every other text is.
#[laravel::test(app = simulated_app)]
async fn a_value_learned_later_is_hidden_in_a_parents_and_a_subagents_title(app: Application) -> laravel::Result<()> {
    let lena = sign_in(&app, &lena()).await;
    let disk = storage::fake("local")?;
    let parent = json!({"type": "user", "timestamp": "2026-12-16T10:00:00Z", "message": {"content": format!("Parent uses {LATER_SECRET}")}});
    let child = json!({"type": "user", "timestamp": "2026-12-16T10:00:05Z", "message": {"content": format!("Child uses {LATER_SECRET}")}});
    let (shared, _) = lenas_archives(
        &disk,
        &tar_of(&[
            (CLAUDE_PATH, format!("{parent}\n").into_bytes()),
            (SUBAGENT_PATH, format!("{child}\n").into_bytes()),
        ]),
        &claude_with("nothing"),
    )
    .await?;
    repository_secret("LATER", LATER_SECRET).await;
    let sessions = AgentSession::query()
        .filter(AgentSession::archive_id.eq(shared.id))
        .get()
        .await?;
    assert_eq!(sessions.len(), 2);

    for session in sessions {
        let page = app
            .get(format!("/stats/sessions/{}", session.id))
            .with_cookies_from(&lena)
            .await;
        let related = page.assert_inertia().prop("parent").expect("parent").to_string()
            + &page.assert_inertia().prop("children").expect("children").to_string();
        assert!(!related.contains(LATER_SECRET), "{related}");
        assert!(related.contains("[secret]"), "{related}");
    }

    Ok(())
}

/// A value stored as a repository secret after its prompt was indexed: the archive is marked,
/// its prompts are out of every search until the index read it again, and the read stores the
/// prompt without the value. So no spelling of the value finds the prompt, before or after.
#[laravel::test(app = simulated_app)]
async fn a_value_stored_after_indexing_is_never_found_and_leaves_the_stored_prompt(
    app: Application,
) -> laravel::Result<()> {
    let lena = sign_in(&app, &lena()).await;
    let disk = storage::fake("local")?;
    let (shared, _) = lenas_archives(
        &disk,
        &claude_with(&format!("Deploy with {LATER_SECRET} today")),
        &claude_with("nothing"),
    )
    .await?;
    let session = session_of(&shared).await?;
    repository_secret("LATER", LATER_SECRET).await;
    let spellings = [
        LATER_SECRET.to_owned(),
        LATER_SECRET.to_lowercase(),
        LATER_SECRET.replace('-', " "),
        "learnedlater".to_owned(),
    ];

    for q in &spellings {
        let found = stats(&app, &lena, &format!("?q={}", q.replace(' ', "+"))).await;
        assert_eq!(found["total"], json!(0), "before the read, {q}: {found}");
    }
    let marked = stats(&app, &lena, "?q=Deploy").await;
    assert_eq!(
        marked["total"],
        json!(0),
        "a marked archive's prompts are out of the search"
    );
    assert!(
        ids(&stats(&app, &lena, "").await).contains(&session.id),
        "the list without words still shows the session"
    );

    index::run(50).await?;

    for q in &spellings {
        let found = stats(&app, &lena, &format!("?q={}", q.replace(' ', "+"))).await;
        assert_eq!(found["total"], json!(0), "after the read, {q}: {found}");
        let export = app
            .get(format!("/stats/sessions/export.jsonl?q={}", q.replace(' ', "+")))
            .with_cookies_from(&lena)
            .await;
        assert_eq!(export.text().trim(), "");
    }
    let stored: Vec<String> = AgentSessionPrompt::query()
        .filter(AgentSessionPrompt::agent_session_id.eq(session.id))
        .pluck(AgentSessionPrompt::text)
        .await?;
    assert!(stored.iter().all(|text| !text.contains("LEARNEDLATER")), "{stored:?}");
    assert_eq!(ids(&stats(&app, &lena, "?q=Deploy").await), [session.id]);

    Ok(())
}

/// A search for a value of another repository's secret, typed into a person's own prompt, finds
/// that prompt: what a search finds says nothing of other Boxes' secrets.
#[laravel::test(app = simulated_app)]
async fn a_search_says_nothing_of_another_repositorys_secrets(app: Application) -> laravel::Result<()> {
    let lena = sign_in(&app, &lena()).await;
    let disk = storage::fake("local")?;
    let (shared, _) = lenas_archives(
        &disk,
        &claude_with(&format!("Is {LATER_SECRET} theirs")),
        &claude_with("nothing"),
    )
    .await?;
    let admin = app::models::User::factory().create().await?;
    app::actions::repository_secrets::set(
        &app::testing::repository("moyn-dev/elsewhere"),
        &app::actions::launch::SecretName::parse("THEIRS").unwrap(),
        LATER_SECRET,
        &admin,
    )
    .await?;
    index::run(50).await?;

    let found = stats(&app, &lena, &format!("?q={LATER_SECRET}")).await;

    assert_eq!(ids(&found), [session_of(&shared).await?.id]);

    Ok(())
}

/// The snippet is read from a window of the prompt, not the whole: a value learned later that the
/// window's edge would cut is still hidden whole.
#[laravel::test(app = simulated_app)]
async fn a_snippet_window_cut_through_a_value_learned_later_hides_it_whole(app: Application) -> laravel::Result<()> {
    let lena = sign_in(&app, &lena()).await;
    let disk = storage::fake("local")?;
    let filler = "word ".repeat(4000);
    let prompt = format!("{filler}{LATER_SECRET}{}needle {filler}", "-".repeat(50));
    lenas_archives(&disk, &claude_with(&prompt), &claude_with("nothing")).await?;
    repository_secret("LATER", LATER_SECRET).await;
    unmark().await?;

    let found = stats(&app, &lena, "?q=needle").await;

    let snippet = found["sessions"][0]["snippet"].to_string();
    assert!(snippet.contains("needle") && snippet.contains("[secret]"), "{snippet}");
    assert!(!snippet.contains("no-shape") && !snippet.contains("-9"), "{snippet}");
    assert!(snippet.len() < 1000, "{snippet}");

    Ok(())
}

/// A row of a running Box's archive, not deleted, with `tar` stored and indexed.
async fn live_row(
    disk: &FakeDisk,
    record: &BoxRecord,
    file: &str,
    box_id: Option<u64>,
    tar: &[u8],
) -> laravel::Result<Archive> {
    let mut row = create!(Archive {
        file: file,
        machine: &record.machine,
        box_id: box_id,
        user_id: record.user_id,
        owner: "moyn-dev",
        repo: "kitchen",
        kind: "issues",
        number: record.number,
        branch: &record.branch,
        launched_at: laravel::now(),
        bytes: 1_u64,
        tar_sha256: "0".repeat(64),
        tar_bytes: 1_u64,
        captured_at: Some(laravel::now()),
    })
    .await?;
    keep(disk, &mut row, tar).await?;
    index::run(10).await?;

    Ok(row)
}

/// While the Box lives, a session that a capture set aside and the Box's capture now both hold is
/// listed once, as the capture's; one only the set-aside capture holds is listed too.
#[laravel::test(app = simulated_app)]
async fn a_session_in_a_set_aside_capture_and_the_capture_is_listed_once(app: Application) -> laravel::Result<()> {
    let lena = sign_in(&app, &lena()).await;
    let disk = storage::fake("local")?;
    let (record, _) = launched_box("lena", "kitchen", 7).await?;
    let old = tar_of(&[
        (CLAUDE_PATH, CLAUDE.as_bytes().to_vec()),
        (CODEX_PATH, CODEX.as_bytes().to_vec()),
    ]);
    let aside = live_row(&disk, &record, "aside.tar.zst", Some(record.id), &old).await?;
    app::actions::archives::set_aside(&aside, "the stored snapshot could not be read").await?;
    let capture = live_row(
        &disk,
        &record,
        "capture.tar.zst",
        Some(record.id),
        &claude_with("Fix it"),
    )
    .await?;

    let rows = stats(&app, &lena, "").await;

    let listed: Vec<(u64, String)> = rows["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| (row["id"].as_u64().unwrap(), row["agent"].as_str().unwrap().to_owned()))
        .collect();
    assert_eq!(rows["total"], 2, "{listed:?}");
    let claude = session_of(&capture).await?.id;
    assert!(listed.contains(&(claude, "claude".to_owned())), "{listed:?}");
    assert!(listed.iter().any(|(_, agent)| agent == "codex"), "{listed:?}");

    Ok(())
}

/// A capture set aside without a Box ID is never taken for a running Box's by its Machine's
/// name, and setting one aside makes it a deleted Box's archive at once.
#[laravel::test(app = simulated_app)]
async fn a_set_aside_capture_without_a_box_id_is_no_running_boxs(app: Application) -> laravel::Result<()> {
    sign_in(&app, &lena()).await;
    let bob = sign_in(&app, &bob()).await;
    let disk = storage::fake("local")?;
    let (record, _) = launched_box("lena", "kitchen", 7).await?;
    let mut legacy = live_row(&disk, &record, "legacy.tar.zst", None, &claude_with("Fix it")).await?;
    update!(legacy {
        unreadable: Some("could not be read".to_owned())
    })
    .await?;

    assert_eq!(stats(&app, &bob, "").await["total"], 0);
    let session = session_of(&legacy).await?;
    app.get(format!("/stats/sessions/{}", session.id))
        .with_cookies_from(&bob)
        .await
        .assert_not_found();

    let other = live_row(&disk, &record, "other.tar.zst", None, &claude_with("Other")).await?;
    app::actions::archives::set_aside(&other, "could not be read").await?;
    let other = Archive::find(other.id).await?.expect("the row");
    assert!(other.deleted_at.is_some() && other.unreadable.is_some());

    Ok(())
}

/// After its Box goes, a capture set aside is redacted with every value the Box was given, though
/// those went to the Box's capture.
#[laravel::test(app = simulated_app)]
async fn a_set_aside_capture_keeps_its_boxs_given_values_after_the_box_goes(app: Application) -> laravel::Result<()> {
    let lena = sign_in(&app, &lena()).await;
    let disk = storage::fake("local")?;
    let (record, _) = launched_box("lena", "kitchen", 7).await?;
    let given = "op-given-value-0123456789".to_owned();
    app::actions::given_secrets::remember(
        &record.machine,
        record.created_at,
        app::models::GivenFrom::OnePassword,
        std::slice::from_ref(&given),
    )
    .await?;
    let aside = live_row(
        &disk,
        &record,
        "aside.tar.zst",
        Some(record.id),
        &claude_with(&format!("Log in with {given}")),
    )
    .await?;
    app::actions::archives::set_aside(&aside, "the stored snapshot could not be read").await?;
    let capture = live_row(
        &disk,
        &record,
        "capture.tar.zst",
        Some(record.id),
        &claude_with("Fix it"),
    )
    .await?;

    app::actions::given_secrets::keep_for(&record.machine, record.created_at, capture.id).await?;
    app::actions::archives::end_set_aside(record.id).await?;
    index::run(10).await?;

    let session = session_of(&aside).await?;
    let page = app
        .get(format!("/stats/sessions/{}", session.id))
        .with_cookies_from(&lena)
        .await;
    let props = page.assert_inertia().prop("chunk").expect("chunk").to_string();
    assert!(!props.contains(&given) && props.contains("[secret]"), "{props}");

    Ok(())
}

/// A capture set aside without a Box ID has no known given values: its session's page says it
/// cannot be read, and shows none of it.
#[laravel::test(app = simulated_app)]
async fn a_set_aside_capture_without_a_box_id_cannot_be_read(app: Application) -> laravel::Result<()> {
    let lena = sign_in(&app, &lena()).await;
    let disk = storage::fake("local")?;
    let (record, _) = launched_box("lena", "kitchen", 7).await?;
    let legacy = live_row(&disk, &record, "legacy.tar.zst", None, &claude_with("Fix it")).await?;
    app::actions::archives::set_aside(&legacy, "could not be read").await?;

    let session = session_of(&legacy).await?;
    let page = app
        .get(format!("/stats/sessions/{}", session.id))
        .with_cookies_from(&lena)
        .await;
    page.assert_status(403);
    assert!(
        page.text().contains("cannot be read") && !page.text().contains("Fix it"),
        "{}",
        page.text()
    );

    Ok(())
}
