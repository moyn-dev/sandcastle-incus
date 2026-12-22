//! What the agents on a running Box do, on the Box list (#423): the sampler beside the usage
//! sampler, redaction before storage, pruning, and what `/boxes/{machine}/status` answers.

use app::actions::{box_activity, box_usage};
use app::models::{BoxActivitySample, BoxRecord, BoxUsageSample, User};
use laravel::model::create;
use laravel::process::{self, ProcessFake};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

const SIMULATE_TOKEN: &str = "e2e-shared-secret";
const PROJECT: &str = "/sc/acme/boxes";
const GIB: i64 = 1 << 30;
const STATS: &str = "sc stats --project boxes --json";
const SECRET_VALUE: &str = "correct horse battery staple";

fn simulated_app() -> Application {
    app::testing::configure()
        .with_envs([
            ("APP_URL", "https://kitchen.example.dev"),
            ("KITCHEN_GITHUB_ORG", "moyn-dev"),
            ("KITCHEN_SC_BIN", "sc"),
            ("KITCHEN_LAUNCH_PROJECT", PROJECT),
            ("KITCHEN_SIMULATE_GITHUB_TOKEN", SIMULATE_TOKEN),
        ])
        .create()
}

async fn sign_in(app: &Application, login: &str) -> TestResponse {
    app.post("/auth/simulate")
        .form([
            ("token", SIMULATE_TOKEN),
            ("login", login),
            ("write", "moyn-dev/kitchen"),
            ("issues", "moyn-dev/kitchen#7,moyn-dev/kitchen#8"),
        ])
        .await
}

/// The record of a Box launched by `user` for issue `number`.
async fn recorded(user: &User, number: u64) -> laravel::Result<BoxRecord> {
    let machine = format!("{}-kitchen-{number}", user.login);
    create!(BoxRecord {
        machine: &machine,
        user_id: user.id,
        owner: "moyn-dev",
        repo: "kitchen",
        kind: "issues",
        number: number,
        branch: format!("issues/{number}"),
        title: format!("Recorded title {number}"),
        launched_at: laravel::now(),
    })
    .await
}

async fn someone() -> laravel::Result<User> {
    create!(User::factory() { login: "carol" }).await
}

fn running(name: &str) -> Value {
    json!({
        "name": name,
        "state": "running",
        "cpuUsageNs": 0,
        "cpuAllowanceNs": 1_000_000_000_i64,
        "memoryUsageBytes": GIB,
        "memoryPeakBytes": GIB,
        "memoryLimitBytes": 4 * GIB,
    })
}

fn stats(instances: Value) -> process::FakeResult {
    process::result().output(instances.to_string())
}

fn connect(machine: &str) -> String {
    format!("sc connect -q */{machine} -- *python3 -*")
}

/// What `activity.py` prints for a Box whose agents used `tokens` input tokens and made
/// `tool_calls` tool calls.
fn activity(tokens: i64, tool_calls: i64, prompt: &str) -> process::FakeResult {
    process::result().output(
        json!({
            "agents": {
                "claude": { "input": tokens, "output": tokens / 10 },
                "codex": { "input": 0, "output": 0 },
            },
            "tool_calls": tool_calls,
            "tool_errors": 1,
            "prompts": 2,
            "models": { "claude": { "claude-opus-5-5": { "input": tokens, "output": tokens / 10, "cached": 5 } } },
            "threads": { "t-1": {
                "title": format!("Thread about {prompt}"), "agent": "claudeAgent", "tool_calls": 3, "tool_errors": 1, "prompts": 1, "last_at": "2026-12-16T19:35:27.281Z",
                "last_tool": { "at": "2026-12-16T19:35:27.281Z", "name": "command_execution", "text": format!("echo {prompt}"), "failed": false },
            } },
            "tools": { "Read": { "calls": 4, "errors": 1 } },
            "errors": [{ "at": "2026-12-16T19:35:27.281Z", "tool": "Read", "thread": "t-1" }],
            "last_prompt": { "at": "2026-12-16T19:13:06.671Z", "text": prompt },
            "last_tool": {
                "at": "2026-12-16T19:35:27.281Z",
                "kind": "command_execution",
                "text": "cargo test",
                "failed": true,
            },
        })
        .to_string(),
    )
}

fn connect_fails() -> process::FakeResult {
    process::result().error_output("the Box did not answer\n").exit_code(1)
}

fn ran(processes: &ProcessFake, part: &str) -> Vec<String> {
    processes
        .ran()
        .iter()
        .map(|process| process.command().to_owned())
        .filter(|command| command.contains(part))
        .collect()
}

async fn activity_rows() -> laravel::Result<Vec<BoxActivitySample>> {
    BoxActivitySample::query()
        .order_by(BoxActivitySample::machine)
        .order_by(BoxActivitySample::sampled_at)
        .get()
        .await
}

fn machines(rows: &[BoxActivitySample]) -> Vec<&str> {
    rows.iter().map(|row| row.machine.as_str()).collect()
}

#[laravel::test(app = simulated_app)]
async fn a_sample_reads_the_activity_of_each_running_box_the_kitchen_launched(
    _app: Application,
) -> laravel::Result<()> {
    let user = someone().await?;
    let seven = recorded(&user, 7).await?.machine;
    let eight = recorded(&user, 8).await?.machine;
    let processes = process::fake()
        .with(
            STATS,
            stats(json!([
                running(&seven),
                { "name": eight, "state": "stopped" },
                running("not-a-box"),
            ])),
        )
        .with(&connect(&seven), activity(1_000, 30, "fix the flaky test"))
        .prevent_stray_processes();

    box_usage::sample().await?;

    processes.assert_ran_times(STATS, 1);
    assert_eq!(
        ran(&processes, "sc connect"),
        [format!("sc connect -q {PROJECT}/{seven} -- 'python3 -'")]
    );
    processes.assert_ran_where(|process| {
        process.command().starts_with("sc connect")
            && process.input() == Some(include_bytes!("../src/actions/activity.py").as_slice())
    });
    let rows = activity_rows().await?;
    assert_eq!(machines(&rows), [seven.as_str()]);
    let row = &rows[0];
    assert_eq!((row.input_tokens, row.output_tokens), (1_000, 100));
    assert_eq!((row.tool_calls, row.tool_errors, row.prompts), (30, 1, 2));
    assert_eq!(row.last_prompt.as_deref(), Some("fix the flaky test"));
    assert_eq!(row.last_tool.as_deref(), Some("cargo test"));
    assert_eq!(row.last_tool_kind.as_deref(), Some("command_execution"));
    assert!(row.last_tool_failed);
    let usage = BoxUsageSample::all().await?;
    assert_eq!(usage.len(), 1);
    assert_eq!(usage[0].sampled_at, row.sampled_at);
    assert_eq!(row.box_id, usage[0].box_id);
    assert_eq!(row.minutes, 1);
    assert!(row.box_id.is_some());
    let threads: Value = serde_json::from_str(row.threads.as_deref().expect("threads")).expect("threads json");
    assert_eq!(threads["t-1"]["tool_calls"], 3);
    let tools: Value = serde_json::from_str(row.tools.as_deref().expect("tools")).expect("tools json");
    assert_eq!(tools["Read"], json!({"calls": 4, "errors": 1}));
    let models: Value = serde_json::from_str(&row.models).expect("models json");
    assert_eq!(models["claude"]["claude-opus-5-5"]["cached"], 5);
    let errors: Value = serde_json::from_str(row.errors.as_deref().expect("errors")).expect("errors json");
    assert_eq!(errors[0]["tool"], "Read");

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_value_the_kitchen_holds_is_stored_redacted(_app: Application) -> laravel::Result<()> {
    let user = someone().await?;
    let machine = recorded(&user, 7).await?.machine;
    app::actions::repository_secrets::set(
        &app::testing::repository("moyn-dev/kitchen"),
        &app::actions::launch::SecretName::parse("DEPLOY_PHRASE").unwrap(),
        SECRET_VALUE,
        &user,
    )
    .await?;
    let _processes = process::fake()
        .with(STATS, stats(json!([running(&machine)])))
        .with(
            &connect(&machine),
            activity(
                1,
                1,
                &format!("deploy with {SECRET_VALUE} and ghp_0123456789abcdefghijABCDEFGHIJ"),
            ),
        )
        .prevent_stray_processes();

    box_usage::sample().await?;

    let rows = activity_rows().await?;
    let prompt = rows[0].last_prompt.as_deref().expect("a prompt");
    assert!(!prompt.contains(SECRET_VALUE), "{prompt}");
    assert!(!prompt.contains("ghp_"), "{prompt}");
    assert_eq!(prompt, "deploy with [secret] and [secret]");
    let stored = format!("{:?} {:?} {:?}", rows[0].threads, rows[0].tools, rows[0].errors);
    assert!(!stored.contains(SECRET_VALUE), "{stored}");
    assert!(!stored.contains("ghp_"), "{stored}");
    assert!(
        stored.contains("Thread about deploy with [secret] and [secret]"),
        "{stored}"
    );
    let threads = box_activity::threads(rows[0].box_id.expect("a Box")).await?;
    let tool = threads["t-1"].last_tool.as_ref().expect("the thread's tool");
    assert_eq!(tool.text.as_deref(), Some("echo deploy with [secret] and [secret]"));

    Ok(())
}

/// The running command, a failing one and a direct session's title hold what a person typed.
#[laravel::test(app = simulated_app)]
async fn the_texts_of_the_signals_are_stored_redacted_and_cut(_app: Application) -> laravel::Result<()> {
    let user = someone().await?;
    let machine = recorded(&user, 7).await?.machine;
    let token = "ghp_0123456789abcdefghijABCDEFGHIJ";
    let mut printed: Value = serde_json::from_str(
        r#"{"agents": {}, "tool_calls": 0, "tool_errors": 0, "prompts": 0, "last_prompt": null, "last_tool": null}"#,
    )
    .unwrap();
    printed["threads"] = json!({"s-1": {"title": format!("Use {token}"), "agent": "claude", "direct": true, "signals": {
        "working": true, "asking": false, "last_record_at": "2026-12-16T19:35:27.281Z",
        "running": {"at": null, "tool": "Bash", "text": format!("curl -H {token} {}", "x".repeat(1000)), "usual_seconds": 1.6},
        "failures": {"count": 2, "hash": "0123456789abcdef", "tool": "Bash", "text": format!("echo {token}"), "since": null, "at": null},
        "effort": null, "permission_mode": format!("mode {token}"), "a_newer_signal": 1,
    }}});
    let _processes = process::fake()
        .with(STATS, stats(json!([running(&machine)])))
        .with(&connect(&machine), process::result().output(printed.to_string()))
        .prevent_stray_processes();

    box_usage::sample().await?;

    let rows = activity_rows().await?;
    let stored = rows[0].threads.clone().expect("threads");
    assert!(!stored.contains("ghp_"), "{stored}");
    let latest = box_activity::latest(rows[0].box_id.expect("a Box"))
        .await?
        .expect("a sample");
    assert_eq!(latest.sampled_at, rows[0].sampled_at);
    let thread = &latest.threads["s-1"];
    assert!(thread.direct);
    assert_eq!(thread.title, "Use [secret]");
    let signals = thread.signals.as_ref().expect("signals");
    let running = signals.running.as_ref().expect("a running tool");
    assert!(running.text.as_ref().unwrap().starts_with("curl -H [secret] x"));
    assert_eq!(running.text.as_ref().unwrap().chars().count(), 300);
    assert_eq!(running.usual_seconds, Some(2));
    assert_eq!(
        signals.failures.as_ref().unwrap().text.as_deref(),
        Some("echo [secret]")
    );
    assert_eq!(signals.permission_mode.as_deref(), Some("mode [secret]"));
    assert_eq!(
        (signals.context_tokens, &signals.spent, &signals.effort),
        (None, &None, &None)
    );

    Ok(())
}

/// Every place the script prints a text, holding `text`.
fn everywhere(text: &str) -> Value {
    let tool = json!({"at": "2026-12-16T19:35:27.281Z", "name": "Bash", "kind": "Bash", "text": text, "failed": false});
    json!({
        "agents": {}, "tool_calls": 1, "tool_errors": 0, "prompts": 1,
        "last_prompt": {"at": "2026-12-16T19:35:27.281Z", "text": text},
        "last_tool": tool,
        "threads": {"s-1": {"title": text, "agent": "claude", "last_tool": tool, "signals": {
            "running": {"at": null, "tool": "Bash", "text": text},
            "failures": {"count": 3, "hash": "h", "tool": "Bash", "text": text},
            "model": text, "effort": text, "permission_mode": text,
        }}},
    })
}

/// A Box whose repository holds [`SECRET_VALUE`].
async fn box_with_a_secret() -> laravel::Result<String> {
    let user = someone().await?;
    let machine = recorded(&user, 7).await?.machine;
    app::actions::repository_secrets::set(
        &app::testing::repository("moyn-dev/kitchen"),
        &app::actions::launch::SecretName::parse("DEPLOY_PHRASE").unwrap(),
        SECRET_VALUE,
        &user,
    )
    .await?;

    Ok(machine)
}

/// What the Kitchen stores of each text of [`everywhere`].
async fn stored_everywhere(machine: &str, text: &str) -> laravel::Result<Vec<String>> {
    let _processes = process::fake()
        .with(STATS, stats(json!([running(machine)])))
        .with(
            &connect(machine),
            process::result().output(everywhere(text).to_string()),
        )
        .prevent_stray_processes();
    box_usage::sample().await?;
    let row = activity_rows().await?.remove(0);
    let thread = box_activity::threads(row.box_id.expect("a Box"))
        .await?
        .remove("s-1")
        .expect("the thread");
    let signals = thread.signals.expect("signals");
    Ok([
        row.last_prompt,
        row.last_tool,
        Some(thread.title),
        thread.last_tool.expect("a tool").text,
        signals.running.expect("a running tool").text,
        signals.failures.expect("failures").text,
        signals.model,
        signals.effort,
        signals.permission_mode,
    ]
    .into_iter()
    .map(|text| text.expect("a text"))
    .collect())
}

/// The script cut the text inside the secret. A long token before it becomes one word, so the end
/// of the text would be within what the Kitchen stores: it stores nothing of it instead.
#[laravel::test(app = simulated_app)]
async fn a_secret_the_boxs_cut_goes_through_is_never_stored(_app: Application) -> laravel::Result<()> {
    let machine = box_with_a_secret().await?;
    let token = format!("ghp_{}", "a".repeat(3_970));
    let text: String = format!("run {token} {SECRET_VALUE}").chars().take(4_000).collect();
    assert!(
        text.ends_with("correct horse battery"),
        "the cut is inside the value: {}",
        &text[3_970..]
    );

    for stored in stored_everywhere(&machine, &text).await? {
        assert!(!stored.contains("correct"), "{stored}");
    }

    Ok(())
}

/// A password in a URL is known by the `@` after it, which the cut took away, and the Kitchen does
/// not know the value. However long it is, none of it is stored.
#[laravel::test(app = simulated_app)]
async fn a_long_url_password_the_boxs_cut_goes_through_is_never_stored(_app: Application) -> laravel::Result<()> {
    let machine = box_with_a_secret().await?;
    for length in [600, 1_500, 3_900] {
        BoxActivitySample::query().delete().await?;
        let token = format!("ghp_{}", "a".repeat(3_970 - length));
        let text: String = format!("run {token} postgres://app:{}@db/app", "p%2F".repeat(1_000))
            .chars()
            .take(4_000)
            .collect();
        for stored in stored_everywhere(&machine, &text).await? {
            assert!(!stored.contains("p%2F"), "{length}: {stored}");
        }
    }

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_text_the_box_cut_is_still_shown_from_its_start(_app: Application) -> laravel::Result<()> {
    let machine = box_with_a_secret().await?;
    let text: String = "word ".repeat(1_000).chars().take(4_000).collect();
    for stored in stored_everywhere(&machine, &text).await? {
        assert!(stored.starts_with("word word"), "{stored}");
        assert!([100, 120, 300].contains(&stored.chars().count()), "{stored}");
    }

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_secret_the_kitchens_cut_goes_through_is_redacted_whole(_app: Application) -> laravel::Result<()> {
    let machine = box_with_a_secret().await?;
    for before in [95, 115, 295] {
        BoxActivitySample::query().delete().await?;
        let text = format!("{} {SECRET_VALUE}  and\n more {}", "x".repeat(before), "y".repeat(500));
        for stored in stored_everywhere(&machine, &text).await? {
            assert!(!stored.contains("corr"), "{stored}");
            assert!(
                !stored.contains("  ") && !stored.contains('\n'),
                "on one line: {stored}"
            );
            assert!(stored.chars().count() <= 300);
        }
    }

    Ok(())
}

/// Each odd value costs itself: the counters and every other thread are stored.
#[laravel::test(app = simulated_app)]
async fn an_odd_value_in_the_answer_costs_only_itself(_app: Application) -> laravel::Result<()> {
    let user = someone().await?;
    let machine = recorded(&user, 7).await?.machine;
    let mut printed = everywhere("fine");
    printed["agents"] = json!({"claude": {"input": 5, "output": 1}});
    printed["last_prompt"]["text"] = Value::Null;
    printed["last_tool"]["at"] = json!("yesterday");
    printed["threads"]["s-2"] = json!({"title": "Odd signals", "tool_calls": 4, "signals": {"running": 7}});
    printed["threads"]["s-3"] = json!({"title": 3});
    printed["errors"] = json!([{"at": "never"}, {"at": "2026-12-16T19:35:27.281Z", "tool": "Read"}]);
    let _processes = process::fake()
        .with(STATS, stats(json!([running(&machine)])))
        .with(&connect(&machine), process::result().output(printed.to_string()))
        .prevent_stray_processes();

    box_usage::sample().await?;

    let rows = activity_rows().await?;
    assert_eq!(rows.len(), 1, "the sample is stored");
    assert_eq!((rows[0].input_tokens, rows[0].tool_calls), (5, 1));
    assert_eq!(rows[0].last_tool, None);
    let threads = box_activity::threads(rows[0].box_id.expect("a Box")).await?;
    assert!(threads["s-1"].signals.is_some());
    assert_eq!((threads["s-2"].tool_calls, &threads["s-2"].signals), (4, &None));
    assert!(!threads.contains_key("s-3"));
    let errors: Value = serde_json::from_str(rows[0].errors.as_deref().expect("errors")).expect("errors json");
    assert_eq!(errors.as_array().unwrap().len(), 1);

    Ok(())
}

/// A thread's tool text is cut after redaction, as the Box-level one is.
#[laravel::test(app = simulated_app)]
async fn a_threads_tool_text_is_cut_to_the_text_limit(_app: Application) -> laravel::Result<()> {
    let user = someone().await?;
    let machine = recorded(&user, 7).await?.machine;
    let _processes = process::fake()
        .with(STATS, stats(json!([running(&machine)])))
        .with(&connect(&machine), activity(1, 1, &"x".repeat(1000)))
        .prevent_stray_processes();

    box_usage::sample().await?;

    let rows = activity_rows().await?;
    let threads = box_activity::threads(rows[0].box_id.expect("a Box")).await?;
    let text = threads["t-1"]
        .last_tool
        .as_ref()
        .and_then(|tool| tool.text.clone())
        .expect("a text");
    assert_eq!(text.chars().count(), 300);
    assert_eq!(rows[0].last_prompt.as_deref().map(|p| p.chars().count()), Some(300));

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_box_that_cannot_be_read_still_gets_its_usage_and_holds_up_no_other(
    _app: Application,
) -> laravel::Result<()> {
    let user = someone().await?;
    let seven = recorded(&user, 7).await?.machine;
    let eight = recorded(&user, 8).await?.machine;
    let _processes = process::fake()
        .with(STATS, stats(json!([running(&seven), running(&eight)])))
        .with(&connect(&seven), connect_fails())
        .with(&connect(&eight), activity(10, 1, "go"))
        .prevent_stray_processes();

    box_usage::sample().await?;

    let usage: Vec<String> = BoxUsageSample::query()
        .order_by(BoxUsageSample::machine)
        .pluck(BoxUsageSample::machine)
        .await?;
    assert_eq!(usage, [seven.clone(), eight.clone()]);
    assert_eq!(machines(&activity_rows().await?), [eight.as_str()]);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn compaction_runs_only_after_a_usage_sample_that_worked(app: Application) -> laravel::Result<()> {
    let user = someone().await?;
    let machine = recorded(&user, 7).await?.machine;
    let _processes = process::fake()
        .with(
            STATS,
            process::sequence(vec![
                stats(json!([running(&machine)])),
                process::result()
                    .error_output("the remote did not answer\n")
                    .exit_code(1),
                stats(json!([running(&machine)])),
            ]),
        )
        .with(
            &connect(&machine),
            process::sequence(vec![activity(10, 1, "first"), activity(20, 2, "second")]),
        )
        .prevent_stray_processes();
    app.freeze_second();
    box_usage::sample().await?;

    app.travel(26.hours());
    assert!(box_usage::sample().await.is_err());
    let rows = activity_rows().await?;
    assert_eq!(rows.iter().map(|row| row.minutes).collect::<Vec<_>>(), [1]);

    box_usage::sample().await?;

    let rows = activity_rows().await?;
    assert_eq!(rows.iter().map(|row| row.minutes).collect::<Vec<_>>(), [15, 1]);
    assert_eq!(rows[0].last_prompt.as_deref(), Some("first"));

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn threads_tools_and_errors_are_stored_only_when_they_differ_from_the_boxs_previous(
    app: Application,
) -> laravel::Result<()> {
    let user = someone().await?;
    let machine = recorded(&user, 7).await?.machine;
    let _processes = process::fake()
        .with(STATS, stats(json!([running(&machine)])))
        .with(
            &connect(&machine),
            process::sequence(vec![
                activity(10, 1, "same"),
                activity(20, 2, "same"),
                activity(30, 3, "same"),
                activity(40, 4, "changed"),
                activity(50, 5, "changed"),
            ]),
        )
        .prevent_stray_processes();
    app.freeze_second();

    for _ in 0..5 {
        box_usage::sample().await?;
        app.travel(1.minute());
    }

    let rows = activity_rows().await?;
    let stored: Vec<_> = rows.iter().map(|row| row.threads.is_some()).collect();
    assert_eq!(stored, [true, false, false, true, false]);
    assert!(
        rows.iter()
            .all(|row| row.threads.is_some() == row.tools.is_some() && row.tools.is_some() == row.errors.is_some())
    );
    assert_eq!(
        rows.iter().map(|row| row.input_tokens).collect::<Vec<_>>(),
        [10, 20, 30, 40, 50]
    );
    assert!(
        rows[3]
            .threads
            .as_deref()
            .is_some_and(|t| t.contains("Thread about changed"))
    );

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn the_status_of_a_running_box_carries_its_activity_and_runs_no_sc(app: Application) -> laravel::Result<()> {
    let bob = sign_in(&app, "bob").await;
    let user = User::first_where(User::login.eq("bob")).await?.expect("signed in");
    let sampled = recorded(&user, 7).await?.machine;
    let never = recorded(&user, 8).await?.machine;
    let sampling = process::fake()
        .with(STATS, stats(json!([running(&sampled)])))
        .with(
            &connect(&sampled),
            process::sequence(vec![activity(1_000, 10, "first"), activity(3_000, 25, "second")]),
        )
        .prevent_stray_processes();
    app.freeze_second();
    box_usage::sample().await?;
    app.travel(1.minute());
    box_usage::sample().await?;
    drop(sampling);

    let processes = process::fake().prevent_stray_processes();
    app.get(format!("/boxes/{sampled}/status"))
        .with_cookies_from(&bob)
        .await
        .assert_ok()
        .assert_json(json!({
            "activity": {
                "points": [
                    { "tokens": null, "tool_calls": null, "tool_errors": null },
                    { "tokens": 2_200, "tool_calls": 15, "tool_errors": 0 },
                ],
                "hour": {
                    "tokens": 2_200,
                    "input_tokens": 2_000,
                    "output_tokens": 200,
                    "tool_calls": 15,
                    "tool_errors": 0,
                    "prompts": 0,
                },
                "total": {
                    "input_tokens": 3_000,
                    "output_tokens": 300,
                    "tool_calls": 25,
                    "tool_errors": 1,
                    "prompts": 2,
                    "agents": {
                        "claude": { "input": 3_000, "output": 300 },
                        "codex": { "input": 0, "output": 0 },
                    },
                },
                "last_prompt": { "text": "second" },
                "last_tool": { "kind": "command_execution", "text": "cargo test", "failed": true },
                "stale": false,
            },
        }));
    app.get(format!("/boxes/{never}/status"))
        .with_cookies_from(&bob)
        .await
        .assert_ok()
        .assert_json(json!({ "activity": null }));

    processes.assert_nothing_ran();

    Ok(())
}
