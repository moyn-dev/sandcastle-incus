use std::sync::{Arc, Mutex};

use app::jobs::DeleteBox;
use app::jobs::SummarizeArchive;
use app::models::{Archive, BoxRecord, GivenFrom, GivenSecret, Job, JobKind, JobState, Summary, SummaryState, User};
use laravel::http::client::{self, Request};
use laravel::model::create;
use laravel::process::{self, Invocation, ProcessFake};
use laravel::queue;
use laravel::storage;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const SIMULATE_TOKEN: &str = "e2e-shared-secret";
const PROJECT: &str = "/sc/acme/boxes";
const BOX: &str = "bob-kitchen-7";
const SESSION: &str = "0b9c-session";
const BRAIN_TOKEN: &str = "brain-token-not-a-known-shape-and-long-enough-to-be-cut-12345";
const MODEL_KEY: &str = "model-key-not-a-known-shape";
const PROXY_KEY: &str = "proxy-key-the-box-was-given";
const GITHUB_TOKEN: &str = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";
/// A private name that only the shared table of shapes knows (`actions::redact`).
const TAILNET_NAME: &str = "bobs-box.tail1a2b3.ts.net";
const REPOSITORY_SECRET: &str = "repo-value-0f-N0-kn0wn-shape-at-all";
const SUMMARY: &str = "## Result\n\nThe agent fixed the archive.";

fn app_with(brain: bool) -> Application {
    let mut builder = app::testing::configure().with_envs([
        ("APP_URL", "https://kitchen.example.dev"),
        ("KITCHEN_GITHUB_ORG", "moyn-dev"),
        ("KITCHEN_SC_BIN", "sc"),
        ("KITCHEN_LAUNCH_PROJECT", PROJECT),
        ("KITCHEN_SIMULATE_GITHUB_TOKEN", SIMULATE_TOKEN),
        ("KITCHEN_PROXY_API_KEY", PROXY_KEY),
        // Archives are kept for good unless an operator sets a keep time; these tests set one.
        ("KITCHEN_ARCHIVE_DAYS", "90"),
    ]);
    if brain {
        builder = builder.with_envs([
            ("KITCHEN_BRAIN_URL", "http://brain.test"),
            ("KITCHEN_BRAIN_TOKEN", BRAIN_TOKEN),
            ("KITCHEN_BRAIN_PAGE_URL", "https://brain.test/pages/"),
            ("KITCHEN_SUMMARY_MODEL_URL", "http://model.test/"),
            ("KITCHEN_SUMMARY_MODEL_KEY", MODEL_KEY),
            ("KITCHEN_SUMMARY_MODEL", "test-model"),
        ]);
    }
    builder.create()
}

fn brain_app() -> Application {
    app_with(true)
}

fn plain_app() -> Application {
    app_with(false)
}

/// Only the model's key is missing: the brain is not configured.
fn half_app() -> Application {
    app::testing::configure()
        .with_envs([
            ("APP_URL", "https://kitchen.example.dev"),
            ("KITCHEN_GITHUB_ORG", "moyn-dev"),
            ("KITCHEN_SC_BIN", "sc"),
            ("KITCHEN_LAUNCH_PROJECT", PROJECT),
            ("KITCHEN_SIMULATE_GITHUB_TOKEN", SIMULATE_TOKEN),
            ("KITCHEN_BRAIN_URL", "http://brain.test"),
            ("KITCHEN_BRAIN_TOKEN", BRAIN_TOKEN),
            ("KITCHEN_SUMMARY_MODEL_URL", "http://model.test"),
            ("KITCHEN_SUMMARY_MODEL_KEY", ""),
        ])
        .create()
}

async fn sign_in(app: &Application, login: &str) -> TestResponse {
    app.post("/auth/simulate")
        .form([
            ("token", SIMULATE_TOKEN),
            ("login", login),
            ("read", "moyn-dev/kitchen"),
        ])
        .await
}

/// Bob launched a Box for moyn-dev/kitchen#7 and signs in.
async fn bob(app: &Application) -> laravel::Result<TestResponse> {
    let bob = sign_in(app, "bob").await;
    let launcher = User::first_where(User::login.eq("bob")).await?.expect("bob signed in");
    if BoxRecord::first_where(BoxRecord::machine.eq(BOX)).await?.is_none() {
        create!(BoxRecord {
            machine: BOX,
            user_id: launcher.id,
            owner: "moyn-dev",
            repo: "kitchen",
            kind: "issues",
            number: 7_u64,
            branch: "issues/7",
            title: "Delete a Box",
            launched_at: laravel::now(),
        })
        .await?;
    }

    Ok(bob)
}

/// A Box's sessions, which show a GitHub token, a private address and the proxy's key.
fn box_tar() -> Vec<u8> {
    let prompt = json!({"type": "user", "timestamp": "2026-12-04T10:00:00Z", "message": {"content":
        format!("Fix the archive. My token is {GITHUB_TOKEN}, the Box is at 10.20.30.40 or {TAILNET_NAME}")}});
    let call = json!({"type": "assistant", "timestamp": "2026-12-04T10:00:05Z", "message": {"content": [
        {"type": "tool_use", "id": "call-1", "name": "Bash", "input": {"command": format!("curl -H 'x-api-key: {PROXY_KEY}' http://proxy")}},
        {"type": "tool_use", "id": "call-2", "name": "Bash", "input": {"command": format!("echo {} {GITHUB_TOKEN}", "x".repeat(180))}}
    ]}});
    let reply = json!({"type": "assistant", "timestamp": "2026-12-04T10:00:09Z", "message": {"content": [
        {"type": "text", "text": "The archive is fixed."}
    ]}});
    let transcript = format!("{prompt}\n{call}\n{reply}\n");

    let mut tar = tar::Builder::new(Vec::new());
    let mut header = tar::Header::new_gnu();
    header.set_size(transcript.len() as u64);
    header.set_mode(0o644);
    header.set_mtime(1_800_000_000);
    header.set_cksum();
    tar.append_data(
        &mut header,
        format!(".claude/projects/-home-bob-kitchen/{SESSION}.jsonl"),
        transcript.as_bytes(),
    )
    .unwrap();
    tar.into_inner().unwrap()
}

fn sha256(data: &[u8]) -> String {
    Sha256::digest(data).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A fake `sc` for a stopped Box that archives honestly and is deleted.
fn sc() -> ProcessFake {
    sc_with(box_tar())
}

fn sc_with(tar: Vec<u8>) -> ProcessFake {
    let packed = format!("{} {}\n", sha256(&tar), tar.len());
    let machines = Arc::new(Mutex::new(vec!["stopped"]));
    let (listed, started, deleted) = (machines.clone(), machines.clone(), machines.clone());

    process::fake()
        .with("sc ls --json *", move |_: &Invocation| {
            let entries: Vec<Value> = listed
                .lock()
                .unwrap()
                .iter()
                .map(|state| json!({ "name": BOX, "kind": "machine", "state": state, "privateIP": "10.0.0.5" }))
                .collect();
            process::result().output(
                json!({ "listings": [{ "path": PROJECT, "level": "project", "entries": entries }] }).to_string(),
            )
        })
        .with("sc start *", move |_: &Invocation| {
            started.lock().unwrap().iter_mut().for_each(|state| *state = "running");
            process::result()
        })
        .with("sc delete *", move |_: &Invocation| {
            deleted.lock().unwrap().clear();
            process::result().output("Deleted.\n")
        })
        .with(format!("sc connect -q {PROJECT}/{BOX} -- true").as_str(), "")
        .with("sc connect -q *bash -s*", move |_: &Invocation| {
            process::result().output(format!("Creating archive\n{packed}"))
        })
        .with("sc connect -q *cat ~/.kitchen-archive.tar*", move |_: &Invocation| {
            process::result().output(tar.clone())
        })
        .with("sc connect -q *rm -f ~/.kitchen-archive.tar*", "")
        .prevent_stray_processes()
}

/// The brain as MCP over HTTP, answering `put_page` with `put`.
fn brain(request: &Request, put: Value) -> client::FakeResponse {
    let message = request.data();
    match message["method"].as_str() {
        Some("initialize") => client::response()
            .header("mcp-session-id", "session-1")
            .json(json!({"jsonrpc": "2.0", "id": 1, "result": {"protocolVersion": "2025-06-18"}})),
        Some("tools/call") => client::response().json(json!({"jsonrpc": "2.0", "id": 2, "result": put})),
        _ => client::response().status(202),
    }
}

fn written() -> Value {
    json!({"content": [{"type": "text", "text": "ok"}]})
}

fn model() -> client::FakeResponse {
    client::response().json(json!({
        "content": [{"type": "text", "text": format!("{SUMMARY}\n\nThe Box used the key {PROXY_KEY}.")}],
        "stop_reason": "end_turn",
    }))
}

fn sent_text(request: &Request) -> String {
    format!("{} {}", request.url(), String::from_utf8_lossy(request.body()))
}

fn puts(http: &client::HttpFake) -> Vec<Value> {
    http.sent()
        .iter()
        .filter(|request| request.data()["method"] == "tools/call")
        .map(|request| request.data()["params"]["arguments"].clone())
        .collect()
}

async fn delete_box(app: &Application) -> laravel::Result<Archive> {
    let bob = bob(app).await?;
    app.delete(format!("/boxes/{BOX}")).with_cookies_from(&bob).await;
    let job = Job::query().first().await?.expect("a delete job");
    assert_eq!(
        job.state,
        JobState::Done,
        "the delete itself ends whatever the brain does"
    );

    Ok(Archive::query().first().await?.expect("an archive"))
}

async fn archive_page(app: &Application, archive: &Archive) -> TestResponse {
    let bob = sign_in(app, "bob").await;
    app.get(format!("/archives/{}", archive.id))
        .with_cookies_from(&bob)
        .await
}

#[laravel::test(app = brain_app)]
async fn a_deleted_box_gets_a_page_in_the_brain_and_its_archive_links_to_it(app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    let _processes = sc();
    let http = client::fake()
        .with("http://model.test/v1/messages", model())
        .with("http://brain.test/mcp", |request: &Request| brain(request, written()))
        .prevent_stray_requests();

    let archive = delete_box(&app).await?;

    let summary = Summary::query().first().await?.expect("a summary");
    let slug = format!(
        "boxes/moyn-dev/kitchen/{BOX}-{}",
        summary.deleted_at.strftime("%Y-%m-%d")
    );
    assert_eq!(
        (summary.state, summary.slug.as_deref(), summary.error.as_deref()),
        (SummaryState::Written, Some(slug.as_str()), None)
    );

    http.assert_sent(|request| {
        request.url() == "http://model.test/v1/messages"
            && request.has_header("x-api-key", MODEL_KEY)
            && request.has_header("anthropic-version", "2023-06-01")
            && request.data()["model"] == "test-model"
            && request.data()["max_tokens"] == 4000
            && request.data()["messages"][0]["content"]
                .as_str()
                .is_some_and(|prompt| prompt.contains("Fix the archive") && prompt.contains("- Bash: curl"))
    });
    http.assert_sent(|request| {
        request.data()["method"] == "tools/call"
            && request.has_header("mcp-session-id", "session-1")
            && request.has_header("authorization", &format!("Bearer {BRAIN_TOKEN}"))
            && request.has_header("accept", "application/json, text/event-stream")
            && request.has_header("mcp-protocol-version", "2025-06-18")
            && request.data()["params"]["arguments"]["content_origin"] == "inferred"
    });
    http.assert_sent(|request| {
        request.data()["method"] == "notifications/initialized" && request.has_header("mcp-session-id", "session-1")
    });
    http.assert_sent(|request| {
        request.url() == "http://model.test/v1/messages"
            && request.has_header("authorization", &format!("Bearer {MODEL_KEY}"))
    });
    let pages = puts(&http);
    assert_eq!(pages.len(), 2, "the Box's page, then the repository's: {pages:?}");
    assert_eq!(pages[0]["slug"], slug.as_str());
    assert_eq!(
        (pages[0]["source_id"].as_str(), pages[0]["force"].as_bool()),
        (Some("sessions"), Some(true))
    );
    let content = pages[0]["content"].as_str().unwrap_or_default();
    assert!(content.contains(SUMMARY), "{content}");
    assert!(
        content.contains("record: \"box-run\"") && content.contains("issue: 7"),
        "{content}"
    );
    assert!(
        content.contains(&format!("https://kitchen.example.dev/archives/{}", archive.id)),
        "{content}"
    );
    assert_eq!(pages[1]["slug"], "repos/moyn-dev/kitchen");
    assert!(
        pages[1]["content"]
            .as_str()
            .unwrap_or_default()
            .contains(&format!("[[{slug}]]"))
    );

    for request in http.sent() {
        let text = sent_text(&request);
        for secret in [&GITHUB_TOKEN[..14], PROXY_KEY, "10.20.30.40", TAILNET_NAME] {
            assert!(!text.contains(secret), "{secret} left the Kitchen: {text}");
        }
    }

    archive_page(&app, &archive)
        .await
        .assert_ok()
        .assert_inertia()
        .equals("brain.state", "written")
        .equals("brain.slug", slug.as_str())
        .equals("brain.url", format!("https://brain.test/pages/{slug}").as_str())
        .etc();

    Ok(())
}

#[laravel::test(app = plain_app)]
async fn without_the_brain_no_job_is_queued_and_no_page_shows_it(app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    let _processes = sc();
    let http = client::fake().prevent_stray_requests();
    let jobs = queue::fake().only::<SummarizeArchive>();

    let archive = delete_box(&app).await?;

    jobs.assert_not_pushed::<SummarizeArchive>();
    http.assert_sent_count(0);
    app.assert_database_count("summaries", 0).await;
    archive_page(&app, &archive)
        .await
        .assert_ok()
        .assert_inertia()
        .missing("brain")
        .etc();

    Ok(())
}

#[laravel::test(app = half_app)]
async fn a_brain_without_a_model_key_is_off(app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    let _processes = sc();
    let jobs = queue::fake().only::<SummarizeArchive>();

    let archive = delete_box(&app).await?;

    jobs.assert_not_pushed::<SummarizeArchive>();
    archive_page(&app, &archive)
        .await
        .assert_inertia()
        .missing("brain")
        .etc();

    Ok(())
}

#[laravel::test(app = brain_app)]
async fn a_failed_attempt_is_tried_again_then_given_up_and_the_archive_says_so(
    app: Application,
) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    let _processes = sc();
    let jobs = queue::fake().only::<SummarizeArchive>();
    let echo = |request: &Request| {
        client::response().status(500).body(format!(
            "bad request {} from {}",
            "x".repeat(240),
            request
                .header("authorization")
                .unwrap_or_default()
                .trim_start_matches("Bearer ")
        ))
    };
    let http = client::fake()
        .with("http://model.test/v1/messages", model())
        .with("http://brain.test/mcp", echo)
        .prevent_stray_requests();

    let archive = delete_box(&app).await?;
    jobs.assert_pushed_times::<SummarizeArchive>(1);
    let summary = Summary::query().first().await?.expect("a summary");

    app.job(SummarizeArchive {
        summary: summary.clone(),
    })
    .attempt(1)
    .await
    .assert_failed();
    let tried = Summary::find(summary.id).await?.expect("the summary");
    let error = tried.error.clone().unwrap_or_default();
    assert_eq!((tried.state, tried.tries), (SummaryState::Pending, 1));
    assert!(error.contains("the brain answered HTTP 500"), "{error}");
    assert!(
        !error.contains(&BRAIN_TOKEN[..10]),
        "the failure shows the brain's token: {error}"
    );
    archive_page(&app, &archive)
        .await
        .assert_inertia()
        .equals("brain.state", "pending")
        .equals("brain.tries", 1)
        .equals("brain.url", Value::Null)
        .etc();

    // The queue gives up after the last try and calls the job's `failed` hook.
    drop(jobs);
    SummarizeArchive { summary: tried }.dispatch().await.ok();
    let given_up = Summary::find(summary.id).await?.expect("the summary");
    assert_eq!(given_up.state, SummaryState::Failed);
    archive_page(&app, &archive)
        .await
        .assert_inertia()
        .equals("brain.state", "failed")
        .equals("brain.slug", Value::Null)
        .equals("brain.url", Value::Null)
        .satisfies("brain.error", |error: String| {
            error.contains("HTTP 500") && !error.contains(&BRAIN_TOKEN[..10])
        })
        .etc();
    http.assert_sent(|request| request.has_header("authorization", &format!("Bearer {BRAIN_TOKEN}")));

    Ok(())
}

#[laravel::test(app = brain_app)]
async fn a_model_answer_cut_at_its_limit_writes_no_page(app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    let _processes = sc();
    let jobs = queue::fake().only::<SummarizeArchive>();
    let http = client::fake()
        .with(
            "http://model.test/v1/messages",
            client::response()
                .json(json!({"content": [{"type": "text", "text": "## Res"}], "stop_reason": "max_tokens"})),
        )
        .with("http://brain.test/mcp", |request: &Request| brain(request, written()))
        .prevent_stray_requests();

    delete_box(&app).await?;
    let summary = Summary::query().first().await?.expect("a summary");
    drop(jobs);

    app.job(SummarizeArchive {
        summary: summary.clone(),
    })
    .attempt(1)
    .await
    .assert_failed();

    assert!(puts(&http).is_empty());
    let tried = Summary::find(summary.id).await?.expect("the summary");
    assert_eq!(tried.error.as_deref(), Some("the model's answer was cut at max_tokens"));

    Ok(())
}

#[laravel::test(app = brain_app)]
async fn a_brain_that_refuses_the_page_is_a_failed_attempt(app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    let _processes = sc();
    let jobs = queue::fake().only::<SummarizeArchive>();
    let _http = client::fake()
        .with("http://model.test/v1/messages", model())
        .with("http://brain.test/mcp", |request: &Request| {
            brain(
                request,
                json!({"isError": true, "content": [{"type": "text", "text": "slug is read-only"}]}),
            )
        })
        .prevent_stray_requests();

    delete_box(&app).await?;
    let summary = Summary::query().first().await?.expect("a summary");
    drop(jobs);

    app.job(SummarizeArchive {
        summary: summary.clone(),
    })
    .attempt(2)
    .await
    .assert_failed();

    let tried = Summary::find(summary.id).await?.expect("the summary");
    assert_eq!(
        (tried.state, tried.tries, tried.error.as_deref()),
        (
            SummaryState::Pending,
            2,
            Some("the brain refused put_page: slug is read-only")
        )
    );

    Ok(())
}

#[laravel::test(app = brain_app)]
async fn a_box_without_a_session_gets_a_page_without_asking_the_model(app: Application) -> laravel::Result<()> {
    let bob = sign_in(&app, "bob").await;
    let user = User::first_where(User::login.eq("bob")).await?.expect("bob");
    let disk = storage::fake("local")?;
    let mut empty = tar::Builder::new(Vec::new());
    let mut header = tar::Header::new_gnu();
    header.set_size(2);
    header.set_mode(0o644);
    header.set_cksum();
    empty.append_data(&mut header, ".codex/sessions/rollout.jsonl", &b"{}"[..])?;
    disk.put("archives/empty.tar.zst", zstd::encode_all(&empty.into_inner()?[..], 3)?)
        .await?;
    let archive = create!(Archive {
        file: "empty.tar.zst",
        machine: BOX,
        user_id: user.id,
        owner: "moyn-dev",
        repo: "kitchen",
        kind: "repo",
        branch: "main",
        launched_at: laravel::now(),
        bytes: 1_u64,
        tar_sha256: "0".repeat(64),
        tar_bytes: 1_u64,
        deleted_at: laravel::now(),
    })
    .await?;
    let http = client::fake()
        .with("http://brain.test/mcp", |request: &Request| brain(request, written()))
        .prevent_stray_requests();

    app::actions::brain::queue(&archive, laravel::now().into()).await?;
    app::actions::brain::queue(&archive, laravel::now().into()).await?;

    app.assert_database_count("summaries", 1).await;
    assert!(http.sent().iter().all(|request| !request.url().contains("model.test")));
    let pages = puts(&http);
    assert_eq!(pages.len(), 2, "{pages:?}");
    assert!(
        pages[0]["content"]
            .as_str()
            .unwrap_or_default()
            .contains("No Claude Code session on this box.")
    );
    app.get(format!("/archives/{}", archive.id))
        .with_cookies_from(&bob)
        .await
        .assert_inertia()
        .equals("brain.state", "written")
        .etc();

    Ok(())
}

#[laravel::test(app = brain_app)]
async fn a_brain_that_answers_with_events_takes_the_page(app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    let _processes = sc();
    let events = |request: &Request| {
        let id = request.data()["id"].clone();
        if id.is_null() {
            return client::response().status(202);
        }
        let result = if request.data()["method"] == "initialize" {
            json!({"protocolVersion": "2025-06-18"})
        } else {
            written()
        };
        client::response()
            .header("content-type", "text/event-stream")
            .header("mcp-session-id", "session-sse")
            .body(format!(
                "event: message\ndata: {}\n\n",
                json!({"jsonrpc": "2.0", "id": id, "result": result})
            ))
    };
    let _http = client::fake()
        .with("http://model.test/v1/messages", model())
        .with("http://brain.test/mcp", events)
        .prevent_stray_requests();

    delete_box(&app).await?;

    let summary = Summary::query().first().await?.expect("a summary");
    assert_eq!(summary.state, SummaryState::Written, "{:?}", summary.error);

    Ok(())
}

#[laravel::test(app = brain_app)]
async fn a_delete_retried_after_its_archive_was_shown_still_queues_the_page(app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    let jobs = queue::fake().only::<SummarizeArchive>();
    let _ = bob(&app).await?;
    let launcher = User::first_where(User::login.eq("bob")).await?.expect("bob");
    let job = create!(Job {
        kind: JobKind::Delete,
        machine: BOX,
        user_id: launcher.id,
        owner: "moyn-dev",
        repo: "kitchen",
        state: JobState::Running,
    })
    .await?;
    // The first attempt deleted the Machine and showed the archive, and died before queueing.
    create!(Archive {
        file: format!("{BOX}-{}.tar.zst", job.created_at.strftime("%Y%m%d-%H%M%S")),
        machine: BOX,
        user_id: launcher.id,
        owner: "moyn-dev",
        repo: "kitchen",
        kind: "issues",
        number: 7_u64,
        branch: "issues/7",
        launched_at: laravel::now(),
        bytes: 1_u64,
        tar_sha256: "0".repeat(64),
        tar_bytes: 1_u64,
        deleted_at: laravel::now(),
    })
    .await?;
    let empty = json!({ "listings": [{ "path": PROJECT, "level": "project", "entries": [] }] }).to_string();
    let _processes = process::fake()
        .with("sc ls --json *", empty.as_str())
        .prevent_stray_processes();

    app.job(DeleteBox { job }).attempt(2).await.assert_succeeded();

    jobs.assert_pushed_times::<SummarizeArchive>(1);
    app.assert_database_count("summaries", 1).await;

    Ok(())
}

#[laravel::test(app = plain_app)]
async fn a_page_pending_when_the_brain_is_turned_off_is_given_up(app: Application) -> laravel::Result<()> {
    let summary = create!(Summary {
        archive_id: 1_u64,
        machine: BOX,
        owner: "moyn-dev",
        repo: "kitchen",
        kind: "issues",
        number: 7_u64,
        login: "bob",
        deleted_at: laravel::now(),
        state: SummaryState::Pending,
        tries: 1_u32,
    })
    .await?;

    app.job(SummarizeArchive {
        summary: summary.clone(),
    })
    .attempt(2)
    .await
    .assert_succeeded();

    let after = Summary::find(summary.id).await?.expect("the summary");
    assert_eq!(after.state, SummaryState::Failed);
    assert!(after.error.is_some_and(|error| error.contains("turned off")));

    Ok(())
}

/// A Box whose agent echoed `value`, in a short command and at the end of a long one.
fn tar_that_echoes(value: &str) -> Vec<u8> {
    let prompt =
        json!({"type": "user", "timestamp": "2026-12-04T10:00:00Z", "message": {"content": "Charge the card."}});
    let call = json!({"type": "assistant", "timestamp": "2026-12-04T10:00:05Z", "message": {"content": [
        {"type": "tool_use", "id": "call-1", "name": "Bash", "input": {"command": format!("stripe charge {value}")}},
        {"type": "tool_use", "id": "call-2", "name": "Bash", "input": {"command": format!("echo {} {value}", "x".repeat(2000))}},
        {"type": "text", "text": format!("I used {value}.")}
    ]}});
    let transcript = format!("{prompt}\n{call}\n");

    let mut tar = tar::Builder::new(Vec::new());
    let mut header = tar::Header::new_gnu();
    header.set_size(transcript.len() as u64);
    header.set_mode(0o644);
    header.set_mtime(1_800_000_000);
    header.set_cksum();
    tar.append_data(
        &mut header,
        format!(".claude/projects/-home-bob-kitchen/{SESSION}.jsonl"),
        transcript.as_bytes(),
    )
    .unwrap();
    tar.into_inner().unwrap()
}

async fn repository_secret(value: &str) -> laravel::Result<()> {
    let admin = User::factory().create().await?;
    app::actions::repository_secrets::set(
        &app::testing::repository("moyn-dev/kitchen"),
        &app::actions::launch::SecretName::parse("STRIPE")?,
        value,
        &admin,
    )
    .await
}

#[laravel::test(app = brain_app)]
async fn a_repository_secret_without_a_token_shape_reaches_neither_the_model_nor_the_brain(
    app: Application,
) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    let _processes = sc_with(tar_that_echoes(REPOSITORY_SECRET));
    let http = client::fake()
        .with(
            "http://model.test/v1/messages",
            client::response().json(json!({
                "content": [{"type": "text", "text": format!("{SUMMARY}\n\nThe agent charged with {REPOSITORY_SECRET}.")}],
                "stop_reason": "end_turn",
            })),
        )
        .with("http://brain.test/mcp", |request: &Request| brain(request, written()))
        .prevent_stray_requests();
    repository_secret(REPOSITORY_SECRET).await?;

    delete_box(&app).await?;

    let summary = Summary::query().first().await?.expect("a summary");
    assert_eq!(summary.state, SummaryState::Written, "{:?}", summary.error);
    let prompt = http
        .sent()
        .iter()
        .find(|request| request.url() == "http://model.test/v1/messages")
        .map(sent_text)
        .expect("the model was asked");
    assert!(prompt.contains("stripe charge [secret]"), "{prompt}");
    assert!(puts(&http)[0]["content"].as_str().unwrap_or_default().contains(SUMMARY));
    for request in http.sent() {
        let text = sent_text(&request);
        assert!(
            !text.contains(&REPOSITORY_SECRET[..12]),
            "the repository's secret left the Kitchen: {text}"
        );
    }

    Ok(())
}

#[laravel::test(app = brain_app)]
async fn a_repository_secret_that_cannot_be_read_sends_nothing(app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    let _processes = sc_with(tar_that_echoes(REPOSITORY_SECRET));
    let http = client::fake()
        .with("http://model.test/v1/messages", model())
        .with("http://brain.test/mcp", |request: &Request| brain(request, written()))
        .prevent_stray_requests();
    repository_secret(REPOSITORY_SECRET).await?;
    laravel::db::query!("UPDATE repository_secrets SET value = 'written with another key'")
        .update()
        .await?;

    let archive = delete_box(&app).await?;

    assert!(http.sent().is_empty(), "something was sent: {:?}", puts(&http));
    let summary = Summary::query().first().await?.expect("a summary");
    assert_ne!(summary.state, SummaryState::Written);
    let error = summary.error.unwrap_or_default();
    assert!(error.contains("the repository's secrets could not be read"), "{error}");
    // The archive's page lists session paths, which it cannot redact without the values, so it
    // shows nothing either.
    archive_page(&app, &archive).await.assert_status(500);

    Ok(())
}

const GIVEN_AT_LAUNCH: &str = "hunter2-plain-value";
const GIVEN_AT_RELAUNCH: &str = "hunter3-plain-value";
const STORED_NOW: &str = "hunter9-plain-value";
const SECRETS_PAGE: &str = "/moyn-dev/kitchen/secrets";

const ASKS_API_KEY: &str = r#"
[secrets.API_KEY]
description = "the key of the test API"
required = false
"#;

/// A fake `sc` for a Box that is launched, whose agent then echoes `echoed`, and that is deleted.
fn sc_for_a_launch_and_a_delete(echoed: &[&str]) -> ProcessFake {
    let tar = tar_that_echoes(&echoed.join(" and "));
    let packed = format!("{} {}\n", sha256(&tar), tar.len());
    let machines = Arc::new(Mutex::new(Vec::<&str>::new()));
    let (listed, created, deleted) = (machines.clone(), machines.clone(), machines.clone());

    process::fake()
        .with("sc ls --json *", move |_: &Invocation| {
            let entries: Vec<Value> = listed
                .lock()
                .unwrap()
                .iter()
                .map(|state| json!({ "name": BOX, "kind": "machine", "state": state, "privateIP": "10.0.0.5" }))
                .collect();
            process::result().output(
                json!({ "listings": [{ "path": PROJECT, "level": "project", "entries": entries }] }).to_string(),
            )
        })
        .with("sc create *", move |_: &Invocation| {
            created.lock().unwrap().push("running");
            process::result()
        })
        .with("sc delete *", move |_: &Invocation| {
            deleted.lock().unwrap().clear();
            process::result().output("Deleted.\n")
        })
        .with(
            "sc connect -q *box.sh secrets*",
            "== 4. box\n-- repo: clone moyn-dev/kitchen\n   done 3s\nThread path: /threads/abc\n== 5. pairing\n\
             Pairing URL: http://0.0.0.0:3773/pair#token=ghu_PairingToken1234567890\n\
             App link: t3code://pair?token=ghu_PairingToken1234567890\n",
        )
        .with("sc connect -q *bash -s*", move |_: &Invocation| {
            process::result().output(format!("Creating archive\n{packed}"))
        })
        .with("sc connect -q *cat ~/.kitchen-archive.tar*", move |_: &Invocation| {
            process::result().output(tar.clone())
        })
        .with("sc connect *", "")
        .prevent_stray_processes()
}

/// The model repeats what it read and adds every value in `echoed` itself.
fn brain_and_a_model_that_echoes(echoed: &[&str]) -> client::HttpFake {
    client::fake()
        .with(
            "http://model.test/v1/messages",
            client::response().json(json!({
                "content": [{"type": "text", "text": format!("{SUMMARY}\n\nThe agent used {}.", echoed.join(" and "))}],
                "stop_reason": "end_turn",
            })),
        )
        .with("http://brain.test/mcp", |request: &Request| brain(request, written()))
        .prevent_stray_requests()
}

async fn repository_admin(app: &Application) -> TestResponse {
    app.post("/auth/simulate")
        .form([
            ("token", SIMULATE_TOKEN),
            ("login", "alice"),
            ("admin", "moyn-dev/kitchen"),
            ("kitchen_setup", ASKS_API_KEY),
        ])
        .await
}

async fn set_api_key(app: &Application, admin: &TestResponse, value: &str) {
    app.post(SECRETS_PAGE)
        .with_cookies_from(admin)
        .form([("name", "API_KEY"), ("value", value)])
        .await
        .assert_redirect_to(SECRETS_PAGE);
}

/// Bob launches his Box for moyn-dev/kitchen#7, or launches it again.
async fn launch_box(app: &Application) -> laravel::Result<TestResponse> {
    let bob = app
        .post("/auth/simulate")
        .form([
            ("token", SIMULATE_TOKEN),
            ("login", "bob"),
            ("write", "moyn-dev/kitchen"),
            ("issues", "moyn-dev/kitchen#7"),
            ("kitchen_setup", ASKS_API_KEY),
        ])
        .await;
    app.post("/moyn-dev/kitchen/issues/7").with_cookies_from(&bob).await;
    let job = Job::query().order_by(Job::id.desc()).first().await?.expect("a launch");
    assert_eq!(
        (job.kind, job.state),
        (JobKind::Launch, JobState::Done),
        "{:?}",
        job.failure
    );

    Ok(bob)
}

async fn delete_launched_box(app: &Application, bob: &TestResponse) -> laravel::Result<()> {
    app.delete(format!("/boxes/{BOX}")).with_cookies_from(bob).await;
    let job = Job::query().order_by(Job::id.desc()).first().await?.expect("a delete");
    assert_eq!(
        (job.kind, job.state),
        (JobKind::Delete, JobState::Done),
        "{:?}",
        job.failure
    );

    Ok(())
}

fn assert_never_sent(http: &client::HttpFake, values: &[&str]) {
    assert!(
        http.sent()
            .iter()
            .any(|request| request.url() == "http://model.test/v1/messages"),
        "the model was not asked"
    );
    assert!(!puts(http).is_empty(), "no page was written");
    for request in http.sent() {
        let text = sent_text(&request);
        for value in values {
            assert!(
                !text.contains(&value[..7]),
                "a value the Box was given left the Kitchen: {text}"
            );
        }
    }
}

#[laravel::test(app = brain_app)]
async fn a_secret_rotated_after_the_launch_reaches_neither_the_model_nor_the_brain(
    app: Application,
) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    let _processes = sc_for_a_launch_and_a_delete(&[GIVEN_AT_LAUNCH]);
    let http = brain_and_a_model_that_echoes(&[GIVEN_AT_LAUNCH]);
    let admin = repository_admin(&app).await;
    set_api_key(&app, &admin, GIVEN_AT_LAUNCH).await;
    let bob = launch_box(&app).await?;

    set_api_key(&app, &admin, STORED_NOW).await;
    delete_launched_box(&app, &bob).await?;

    let summary = Summary::query().first().await?.expect("a summary");
    assert_eq!(summary.state, SummaryState::Written, "{:?}", summary.error);
    assert_never_sent(&http, &[GIVEN_AT_LAUNCH]);
    app.assert_database_count("given_secrets", 0).await;

    Ok(())
}

#[laravel::test(app = brain_app)]
async fn a_secret_removed_after_the_launch_reaches_neither_the_model_nor_the_brain(
    app: Application,
) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    let _processes = sc_for_a_launch_and_a_delete(&[GIVEN_AT_LAUNCH]);
    let http = brain_and_a_model_that_echoes(&[GIVEN_AT_LAUNCH]);
    let admin = repository_admin(&app).await;
    set_api_key(&app, &admin, GIVEN_AT_LAUNCH).await;
    let bob = launch_box(&app).await?;

    app.delete(format!("{SECRETS_PAGE}/API_KEY"))
        .with_cookies_from(&admin)
        .await
        .assert_redirect_to(SECRETS_PAGE);
    app.assert_database_count("repository_secrets", 0).await;
    delete_launched_box(&app, &bob).await?;

    let summary = Summary::query().first().await?.expect("a summary");
    assert_eq!(summary.state, SummaryState::Written, "{:?}", summary.error);
    assert_never_sent(&http, &[GIVEN_AT_LAUNCH]);
    app.assert_database_count("given_secrets", 0).await;

    Ok(())
}

#[laravel::test(app = brain_app)]
async fn a_relaunch_keeps_the_value_of_the_launch_before_it(app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    let _processes = sc_for_a_launch_and_a_delete(&[GIVEN_AT_LAUNCH, GIVEN_AT_RELAUNCH]);
    let http = brain_and_a_model_that_echoes(&[GIVEN_AT_LAUNCH, GIVEN_AT_RELAUNCH]);
    let admin = repository_admin(&app).await;
    set_api_key(&app, &admin, GIVEN_AT_LAUNCH).await;
    launch_box(&app).await?;
    set_api_key(&app, &admin, GIVEN_AT_RELAUNCH).await;
    let bob = launch_box(&app).await?;

    set_api_key(&app, &admin, STORED_NOW).await;
    delete_launched_box(&app, &bob).await?;

    let summary = Summary::query().first().await?.expect("a summary");
    assert_eq!(summary.state, SummaryState::Written, "{:?}", summary.error);
    assert_never_sent(&http, &[GIVEN_AT_LAUNCH, GIVEN_AT_RELAUNCH]);

    Ok(())
}

#[laravel::test(app = plain_app)]
async fn without_the_brain_what_a_box_was_given_goes_with_the_box(app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    let _processes = sc_for_a_launch_and_a_delete(&[GIVEN_AT_LAUNCH]);
    let _http = client::fake().prevent_stray_requests();
    let admin = repository_admin(&app).await;
    set_api_key(&app, &admin, GIVEN_AT_LAUNCH).await;
    let bob = launch_box(&app).await?;
    app.assert_database_count("given_secrets", 1).await;
    app.assert_database_missing("given_secrets", json!({ "value": GIVEN_AT_LAUNCH }))
        .await;

    delete_launched_box(&app, &bob).await?;

    app.assert_database_count("given_secrets", 0).await;

    Ok(())
}

/// Bob's Box, which he then deletes, given `values` at a Launch.
async fn box_given(app: &Application, values: &[&str]) -> laravel::Result<()> {
    let _ = bob(app).await?;
    let record = BoxRecord::first_where(BoxRecord::machine.eq(BOX))
        .await?
        .expect("the Box");
    let values: Vec<String> = values.iter().map(|value| (*value).to_owned()).collect();
    app::actions::given_secrets::remember(BOX, record.created_at, GivenFrom::Stored, &values).await
}

#[laravel::test(app = brain_app)]
async fn a_proxy_key_changed_after_the_launch_reaches_neither_the_model_nor_the_brain(
    app: Application,
) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    let _processes = sc_with(tar_that_echoes(GIVEN_AT_LAUNCH));
    let http = brain_and_a_model_that_echoes(&[GIVEN_AT_LAUNCH]);
    // The Launch handed the Box the proxy key of then; the deploy has another now.
    box_given(&app, &[GIVEN_AT_LAUNCH]).await?;

    delete_box(&app).await?;

    let summary = Summary::query().first().await?.expect("a summary");
    assert_eq!(summary.state, SummaryState::Written, "{:?}", summary.error);
    assert_never_sent(&http, &[GIVEN_AT_LAUNCH]);

    Ok(())
}

#[laravel::test(app = brain_app)]
async fn what_a_box_was_given_and_cannot_be_read_sends_nothing_and_goes_when_the_page_is_given_up(
    app: Application,
) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    let _processes = sc_with(tar_that_echoes(GIVEN_AT_LAUNCH));
    let http = brain_and_a_model_that_echoes(&[GIVEN_AT_LAUNCH]);
    box_given(&app, &[GIVEN_AT_LAUNCH]).await?;
    laravel::db::query!("UPDATE given_secrets SET value = 'written with another key'")
        .update()
        .await?;

    let archive = delete_box(&app).await?;

    assert!(http.sent().is_empty(), "something was sent: {:?}", puts(&http));
    let summary = Summary::query().first().await?.expect("a summary");
    assert_eq!(
        summary.state,
        SummaryState::Failed,
        "every try failed and the page is given up"
    );
    let shown = archive_page(&app, &archive).await;
    shown.assert_dont_see(GIVEN_AT_LAUNCH);
    shown
        .assert_inertia()
        .satisfies("brain.error", |error: String| {
            error.contains("what the Box was given could not be read")
        })
        .etc();
    app.assert_database_count("given_secrets", 0).await;

    Ok(())
}

#[laravel::test(app = brain_app)]
async fn what_a_box_was_given_goes_with_its_archive_at_the_latest(app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    let _processes = sc_with(tar_that_echoes(GIVEN_AT_LAUNCH));
    let _http = client::fake().with("*", 502);
    let _jobs = queue::fake().only::<SummarizeArchive>();
    box_given(&app, &[GIVEN_AT_LAUNCH]).await?;

    delete_box(&app).await?;
    app.assert_database_count("given_secrets", 1).await;

    app.travel((91 * 24).hours());
    app::actions::archives::expire().await?;

    app.assert_database_count("given_secrets", 0).await;

    Ok(())
}

const FROM_1PASSWORD: &str = "op-value-0f-N0-kn0wn-shape-at-all";

/// Bob's Box, given a stored value and a value from 1Password at a Launch.
async fn box_given_both(app: &Application) -> laravel::Result<()> {
    box_given(app, &[GIVEN_AT_LAUNCH]).await?;
    let record = BoxRecord::first_where(BoxRecord::machine.eq(BOX))
        .await?
        .expect("the Box");
    app::actions::given_secrets::remember(
        BOX,
        record.created_at,
        GivenFrom::OnePassword,
        &[FROM_1PASSWORD.to_owned()],
    )
    .await
}

/// ADR-0002, decision 6: the Kitchen stores no copy of a value from 1Password, so the archive's
/// pages know it from its row alone. The summary takes the stored values' rows and leaves it.
#[laravel::test(app = brain_app)]
async fn a_value_from_1password_outlives_the_summary_and_goes_when_the_archive_expires(
    app: Application,
) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    let _processes = sc_with(tar_that_echoes(FROM_1PASSWORD));
    let http = brain_and_a_model_that_echoes(&[FROM_1PASSWORD]);
    box_given_both(&app).await?;

    let archive = delete_box(&app).await?;

    let summary = Summary::query().first().await?.expect("a summary");
    assert_eq!(summary.state, SummaryState::Written, "{:?}", summary.error);
    assert_never_sent(&http, &[FROM_1PASSWORD]);
    app.assert_database_count("given_secrets", 1).await;
    app.assert_database_has(
        "given_secrets",
        json!({ "archive_id": archive.id, "source": "1password" }),
    )
    .await;
    let bob = sign_in(&app, "bob").await;
    app.get(format!("/archives/{}/sessions/{SESSION}", archive.id))
        .with_cookies_from(&bob)
        .await
        .assert_ok()
        .assert_dont_see(FROM_1PASSWORD);

    app.travel((91 * 24).hours());
    app::actions::archives::expire().await?;

    app.assert_database_count("given_secrets", 0).await;

    Ok(())
}

/// Without the brain the stored values' rows go at the delete, and the value from 1Password
/// stays with the archive.
#[laravel::test(app = plain_app)]
async fn without_the_brain_a_value_from_1password_stays_with_the_archive(app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    let _processes = sc_with(tar_that_echoes(FROM_1PASSWORD));
    let _http = client::fake().prevent_stray_requests();
    box_given_both(&app).await?;

    let archive = delete_box(&app).await?;

    app.assert_database_count("given_secrets", 1).await;
    app.assert_database_has(
        "given_secrets",
        json!({ "archive_id": archive.id, "source": "1password" }),
    )
    .await;

    app.travel((91 * 24).hours());
    app::actions::archives::expire().await?;

    app.assert_database_count("given_secrets", 0).await;

    Ok(())
}

async fn given(value: &str) -> laravel::Result<()> {
    create!(GivenSecret {
        machine: BOX,
        value: value,
        source: GivenFrom::Stored,
        created_at: laravel::now(),
    })
    .await?;

    Ok(())
}

#[laravel::test(app = brain_app)]
async fn a_box_does_not_inherit_what_an_earlier_box_of_its_name_was_given(app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    let _jobs = queue::fake().only::<SummarizeArchive>();
    let _processes = sc();
    // An earlier Box of this name is gone, and what it was given was left behind.
    given("left-by-the-earlier-box").await?;
    app.travel(1.hours());
    let bob = bob(&app).await?;
    given(GIVEN_AT_LAUNCH).await?;

    app.delete(format!("/boxes/{BOX}")).with_cookies_from(&bob).await;

    let archive = Archive::query().first().await?.expect("an archive");
    let kept = GivenSecret::query()
        .filter(GivenSecret::archive_id.eq(archive.id))
        .get()
        .await?;
    assert_eq!(
        kept.len(),
        1,
        "the summary removes what this Box was given, and nothing else"
    );
    assert_eq!(kept[0].value.clone().into_inner(), GIVEN_AT_LAUNCH);
    app.assert_database_count("given_secrets", 1).await;

    Ok(())
}

/// The database refuses the write that hands what the Box was given to its archive, as a busy
/// SQLite does. Nothing may be left half done: the delete runs again and then all of it holds.
#[laravel::test(app = brain_app)]
async fn a_delete_whose_last_writes_fail_runs_again_and_loses_neither_the_page_nor_what_was_given(
    app: Application,
) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    let jobs = queue::fake().only::<SummarizeArchive>();
    let _processes = sc();
    let _ = bob(&app).await?;
    given(GIVEN_AT_LAUNCH).await?;
    let launcher = User::first_where(User::login.eq("bob")).await?.expect("bob");
    let job = create!(Job {
        kind: JobKind::Delete,
        machine: BOX,
        user_id: launcher.id,
        owner: "moyn-dev",
        repo: "kitchen",
        state: JobState::Queued,
    })
    .await?;
    laravel::db::query!(
        "CREATE TRIGGER busy BEFORE UPDATE ON given_secrets BEGIN SELECT RAISE(ABORT, 'database is locked'); END"
    )
    .update()
    .await?;

    app.job(DeleteBox { job: job.clone() }).await.assert_failed();

    jobs.assert_pushed_times::<SummarizeArchive>(0);
    app.assert_database_count("summaries", 0).await;
    app.assert_database_count("boxes", 1).await;
    let archive = Archive::query().first().await?.expect("the verified archive");
    assert!(
        archive.deleted_at.is_none(),
        "the archive is shown as a deleted Box's before its delete finished"
    );

    laravel::db::query!("DROP TRIGGER busy").update().await?;
    app.job(DeleteBox { job }).attempt(2).await.assert_succeeded();

    jobs.assert_pushed_times::<SummarizeArchive>(1);
    app.assert_database_count("summaries", 1).await;
    app.assert_database_count("boxes", 0).await;
    let archive = Archive::find_or_fail(archive.id).await?;
    assert!(archive.deleted_at.is_some());
    let kept = GivenSecret::query()
        .filter(GivenSecret::archive_id.eq(archive.id))
        .count()
        .await?;
    assert_eq!(kept, 1, "what the Box was given is the archive's");
    app.assert_database_count("given_secrets", 1).await;

    Ok(())
}

/// What `db::transaction` returns when its writes are committed and the work after the commit
/// failed, which is where a job is pushed.
async fn failed_after_commit() -> laravel::Error {
    laravel::db::transaction(async |_tx| {
        laravel::db::after_commit(async move || Err::<(), _>(laravel::Error::msg("the push failed"))).await
    })
    .await
    .expect_err("the work after the commit failed")
}

#[laravel::test(app = brain_app)]
async fn a_page_whose_job_was_never_pushed_is_queued_again_by_the_next_attempt(
    app: Application,
) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    let jobs = queue::fake().only::<SummarizeArchive>();
    let _processes = sc();
    let archive = delete_box(&app).await?;
    let since = laravel::now().into();
    jobs.assert_pushed_times::<SummarizeArchive>(1);

    // The row committed and its job did not reach the queue: nothing would ever run it.
    let settled = app::actions::brain::settle(&archive, failed_after_commit().await).await;

    assert!(settled.is_err(), "the delete's attempt must fail so that it runs again");
    app.assert_database_count("summaries", 0).await;
    app::actions::brain::queue(&archive, since).await?;
    app.assert_database_count("summaries", 1).await;
    jobs.assert_pushed_times::<SummarizeArchive>(2);

    // A page that ran where it was queued and failed has its own tries; the delete goes on.
    laravel::db::query!("UPDATE summaries SET tries = 1").update().await?;
    app::actions::brain::settle(&archive, failed_after_commit().await).await?;
    app.assert_database_count("summaries", 1).await;
    // A write that failed is no page's failure, whatever the page's state.
    let refused = app::actions::brain::settle(&archive, laravel::Error::msg("database is locked")).await;
    assert!(refused.is_err());

    Ok(())
}

const BOX_PAGE: &str = "boxes/moyn-dev/kitchen/bob-kitchen-7-2026-12-06";

/// Bob launches a Box of the same name again and deletes it at `at`. Answers its archive.
async fn delete_box_at(app: &Application, at: &str) -> laravel::Result<Archive> {
    app.travel_to(at.parse::<laravel::time::Timestamp>()?);
    let _processes = sc();
    let bob = bob(app).await?;
    app.delete(format!("/boxes/{BOX}")).with_cookies_from(&bob).await;

    Ok(Archive::query()
        .order_by(Archive::id.desc())
        .first()
        .await?
        .expect("an archive"))
}

async fn summary_of(archive: &Archive) -> laravel::Result<Summary> {
    Ok(Summary::first_where(Summary::archive_id.eq(archive.id))
        .await?
        .expect("the archive's summary"))
}

#[laravel::test(app = brain_app)]
async fn two_boxes_of_one_name_deleted_on_one_day_get_a_page_each(app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    let http = client::fake()
        .with("http://model.test/v1/messages", model())
        .with("http://brain.test/mcp", |request: &Request| brain(request, written()))
        .prevent_stray_requests();
    let second_page = format!("{BOX_PAGE}-2");

    let first = delete_box_at(&app, "2026-12-06T14:36:00Z").await?;
    let second = delete_box_at(&app, "2026-12-06T16:44:00Z").await?;

    assert_ne!(first.id, second.id);
    let summaries = (summary_of(&first).await?, summary_of(&second).await?);
    assert_eq!(
        (summaries.0.state, summaries.0.slug.as_deref()),
        (SummaryState::Written, Some(BOX_PAGE)),
        "the first delete of a name on a day keeps the slug it always had"
    );
    assert_eq!(
        (summaries.1.state, summaries.1.slug.as_deref()),
        (SummaryState::Written, Some(second_page.as_str()))
    );

    let pages = puts(&http);
    let slugs: Vec<&str> = pages.iter().filter_map(|page| page["slug"].as_str()).collect();
    assert_eq!(
        slugs,
        [
            BOX_PAGE,
            "repos/moyn-dev/kitchen",
            second_page.as_str(),
            "repos/moyn-dev/kitchen"
        ],
        "each Box's page, each followed by the repository's"
    );
    for (page, archive) in [(&pages[0], &first), (&pages[2], &second)] {
        let content = page["content"].as_str().unwrap_or_default();
        assert!(
            content.contains(&format!("https://kitchen.example.dev/archives/{})", archive.id)),
            "{content}"
        );
    }
    let index = pages[3]["content"].as_str().unwrap_or_default();
    for slug in [BOX_PAGE, second_page.as_str()] {
        assert_eq!(index.matches(&format!("[[{slug}]]")).count(), 1, "{slug} in {index}");
    }
    assert!(index.contains("runs: 2"), "{index}");

    for (archive, slug) in [(&first, BOX_PAGE), (&second, second_page.as_str())] {
        archive_page(&app, archive)
            .await
            .assert_inertia()
            .equals("brain.state", "written")
            .equals("brain.slug", slug)
            .etc();
    }

    Ok(())
}

#[laravel::test(app = brain_app)]
async fn a_page_tried_again_keeps_the_slug_of_its_first_attempt(app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    let working = || {
        client::fake()
            .with("http://model.test/v1/messages", model())
            .with("http://brain.test/mcp", |request: &Request| brain(request, written()))
            .prevent_stray_requests()
    };
    let http = working();
    delete_box_at(&app, "2026-12-06T14:36:00Z").await?;
    drop(http);

    // The second Box's first attempt fails at the brain.
    let jobs = queue::fake().only::<SummarizeArchive>();
    let second = summary_of(&delete_box_at(&app, "2026-12-06T16:44:00Z").await?).await?;
    let http = client::fake()
        .with("http://model.test/v1/messages", model())
        .with("http://brain.test/mcp", client::response().status(500))
        .prevent_stray_requests();
    app.job(SummarizeArchive {
        summary: second.clone(),
    })
    .attempt(1)
    .await
    .assert_failed();
    drop(http);

    // A third Box of the name is deleted and written before the second is tried again.
    let http = working();
    let third = summary_of(&delete_box_at(&app, "2026-12-06T16:50:00Z").await?).await?;
    app.job(SummarizeArchive { summary: third.clone() })
        .attempt(1)
        .await
        .assert_succeeded();
    app.job(SummarizeArchive {
        summary: second.clone(),
    })
    .attempt(2)
    .await
    .assert_succeeded();
    drop(jobs);

    let slug = async |summary: &Summary| -> laravel::Result<Option<String>> {
        Ok(Summary::find(summary.id).await?.and_then(|summary| summary.slug))
    };
    assert_eq!(slug(&third).await?, Some(format!("{BOX_PAGE}-3")));
    assert_eq!(slug(&second).await?, Some(format!("{BOX_PAGE}-2")));
    let slugs: Vec<Value> = puts(&http).into_iter().map(|page| page["slug"].clone()).collect();
    assert_eq!(
        slugs,
        [
            json!(format!("{BOX_PAGE}-3")),
            json!("repos/moyn-dev/kitchen"),
            json!(format!("{BOX_PAGE}-2")),
            json!("repos/moyn-dev/kitchen")
        ]
    );

    Ok(())
}

/// The brain is read by more people than the Box's launcher, and the page would be written from
/// the Box's sessions.
#[laravel::test(app = brain_app)]
async fn a_box_that_asked_for_siblings_is_archived_for_its_launcher_alone_and_gets_no_page(
    app: Application,
) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    let _processes = sc();
    let http = client::fake().prevent_stray_requests();
    let jobs = queue::fake().only::<SummarizeArchive>();
    let _ = bob(&app).await?;
    let record = BoxRecord::first_where(BoxRecord::machine.eq(BOX))
        .await?
        .expect("bob's Box");
    let siblings = app::actions::launch::Siblings::of(&["studio"]).unwrap();
    app::actions::box_github::note_asked(&record, &siblings).await?;

    let archive = delete_box(&app).await?;

    assert!(archive.launcher_alone, "the archive holds the Box's sessions");
    let delete = Job::query().first().await?.expect("the delete job");
    assert!(delete.launcher_alone, "the delete's log names what the Box held");
    jobs.assert_not_pushed::<SummarizeArchive>();
    http.assert_sent_count(0);
    app.assert_database_count("summaries", 0).await;
    let carol = app
        .post("/auth/simulate")
        .form([
            ("token", SIMULATE_TOKEN),
            ("login", "carol"),
            ("admin", "moyn-dev/kitchen"),
        ])
        .await;
    app.get(format!("/archives/{}", archive.id))
        .with_cookies_from(&carol)
        .await
        .assert_not_found();
    archive_page(&app, &archive).await.assert_ok();

    Ok(())
}

/// ADR-0008, decision 4: what a Link Box said is its launcher's alone, and no page of it is in
/// the brain, which more people read.
#[laravel::test(app = brain_app)]
async fn a_deleted_link_box_gets_no_page_and_its_archive_is_its_launchers_alone(
    app: Application,
) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    let _processes = sc();
    let http = client::fake().prevent_stray_requests();
    sign_in(&app, "bob").await;
    create!(BoxRecord {
        machine: BOX,
        user_id: User::first_where(User::login.eq("bob")).await?.expect("bob").id,
        owner: "",
        repo: "",
        kind: "link",
        branch: "",
        launched_at: laravel::now(),
        link_url: Some("https://x.com/i/status/1870000000000000020".to_owned()),
    })
    .await?;

    let archive = delete_box(&app).await?;

    assert_eq!(Summary::query().count().await?, 0);
    assert!(http.sent().is_empty(), "neither the model nor the brain hears of it");
    archive_page(&app, &archive).await.assert_ok();
    let bob = sign_in(&app, "bob").await;
    app.get("/?view=deleted").with_cookies_from(&bob).await.assert_see(BOX);
    let carol = sign_in(&app, "carol").await;
    app.get("/?view=deleted")
        .with_cookies_from(&carol)
        .await
        .assert_ok()
        .assert_dont_see(BOX);
    for page in ["", "/download", &format!("/sessions/{SESSION}")] {
        app.get(format!("/archives/{}{page}", archive.id))
            .with_cookies_from(&carol)
            .await
            .assert_not_found();
    }

    Ok(())
}
