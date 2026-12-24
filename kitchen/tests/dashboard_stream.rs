//! The Dashboard's cards and its stream (#567), through a real listener: the first response
//! holds every card, and the stream sends what changes, asks again who may see what, and ends
//! when the session or the server does.

mod support;

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU16, Ordering};
use std::time::{Duration, Instant};

use app::actions::box_list::View;
use app::actions::cards::{self, Samples, Statuses, T3Allowed};
use app::actions::github::{self, RepositoryAccess};
use app::actions::others_counts::Others;
use app::actions::sc::{self, MachineState};
use app::actions::visibility::Viewer;
use app::http::handlers::dashboard_streams::{self, Pace};
use app::models::{BoxActivitySample, BoxUsageSample, Job, JobKind, JobState, User};
use laravel::http::client;
use laravel::model::row;
use laravel::model::{create, update};
use laravel::process;
use laravel::queue;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::time::{SignedDuration, Timestamp};
use rustix::process::{Signal, getpid, kill_process};
use serde_json::{Value, json};
use support::cli::*;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::task::JoinHandle;

/// A frame every 100 ms and an access ask every 300 ms, so a test sees a recheck at once.
const QUICK: Pace = Pace {
    frame_every: Duration::from_millis(100),
    recheck_after: Duration::from_millis(300),
    ask_limit: Duration::from_secs(5),
    github_tolerance: Duration::from_secs(300),
    ping_every: Duration::from_secs(15),
    lifetime: Duration::from_secs(600),
    ask_budget: 1_000_000,
    budget_window: Duration::from_secs(3600),
};

/// The statuses of a stream whose own ask just allowed `moyn-dev/kitchen`.
fn kept() -> Statuses<'static, 'static> {
    Statuses::Kept {
        allowed: HashMap::from([("moyn-dev/kitchen".to_owned(), Timestamp::now())]),
        refused: HashMap::new(),
    }
}

fn quick_app() -> Application {
    dashboard_streams::set_pace(QUICK);
    kitchen().create()
}

/// Sessions in the database, as a deployed Kitchen keeps them, so the stream reads them again.
fn database_sessions_app() -> Application {
    dashboard_streams::set_pace(QUICK);
    kitchen().with_env("SESSION_DRIVER", "database").create()
}

/// A Kitchen that asks GitHub itself, with `client::fake()` as GitHub.
fn live_app() -> Application {
    dashboard_streams::set_pace(QUICK);
    app::testing::configure()
        .with_envs([
            ("APP_URL", KITCHEN),
            ("GITHUB_CLIENT_ID", "Iv23-kitchen"),
            ("GITHUB_CLIENT_SECRET", "kitchen-secret"),
            ("KITCHEN_GITHUB_ORG", ORG),
            ("KITCHEN_SC_BIN", "sc"),
            ("KITCHEN_LAUNCH_PROJECT", PROJECT),
        ])
        .create()
}

/// What GitHub lets Alice do with `moyn-dev/kitchen`: `2` write, `1` read, `0` nothing.
fn github_for_alice(kitchen: &Arc<AtomicU16>) -> client::HttpFake {
    let kitchen = kitchen.clone();
    client::fake()
        .with(
            "github.com/login/oauth/access_token",
            json!({ "access_token": "ghu_alice", "refresh_token": "ghr_alice", "expires_in": 28800 }),
        )
        .with(
            "api.github.com/user/memberships/orgs/moyn-dev",
            json!({ "state": "active" }),
        )
        .with("api.github.com/user/emails", 404)
        .with("api.github.com/user", json!({ "id": 4242, "login": "alice" }))
        .with(
            "api.github.com/repos/moyn-dev/kitchen",
            move |_: &client::Request| match kitchen.load(Ordering::SeqCst) {
                2 => client::response().json(json!({ "permissions": { "pull": true, "push": true } })),
                1 => client::response().json(json!({ "permissions": { "pull": true, "push": false } })),
                // GitHub does not answer.
                3 => client::response().status(502),
                // GitHub's rate limit is used up for an hour.
                4 => client::response()
                    .status(403)
                    .header("x-ratelimit-remaining", "0")
                    .header("x-ratelimit-reset", &(Timestamp::now().as_second() + 3600).to_string()),
                _ => client::response().status(404),
            },
        )
        .prevent_stray_requests()
}

async fn alice_through_github(app: &Application) -> TestResponse {
    let start = app.get("/auth/github/redirect").await;
    let location = start.header("location").expect("a redirect to GitHub").to_owned();
    let state = location
        .split(['?', '&'])
        .find_map(|pair| pair.strip_prefix("state="))
        .expect("a state");

    app.get(format!("/auth/github/callback?code=c&state={state}"))
        .with_cookies_from(&start)
        .await
}

fn listing(running: &[&str]) -> String {
    let entries: Vec<Value> = running
        .iter()
        .map(|name| json!({ "name": name, "kind": "machine", "state": "running", "privateIP": "10.0.0.5" }))
        .collect();

    json!({ "listings": [{ "path": PROJECT, "level": "project", "entries": entries }] }).to_string()
}

/// Keeps what `sc ls` answers, as the `t3-attention` tick does, then lets no process run.
async fn keep_listing(running: &[&str]) -> process::ProcessFake {
    let listed = process::fake()
        .with("sc ls --json *", listing(running))
        .prevent_stray_processes();
    let _ = app::actions::sc::machines().await;
    drop(listed);

    process::fake().prevent_stray_processes()
}

fn cookies_of(response: &TestResponse) -> String {
    response
        .headers()
        .get_all("set-cookie")
        .iter()
        .filter_map(|cookie| cookie.to_str().ok()?.split(';').next())
        .collect::<Vec<_>>()
        .join("; ")
}

/// The Kitchen on a real port.
struct Served {
    port: u16,
    server: JoinHandle<std::io::Result<()>>,
}

async fn serve(app: &Application) -> Served {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let server = tokio::spawn(app.clone().serve(("127.0.0.1", port)));
    let deadline = Instant::now() + Duration::from_secs(10);
    while TcpStream::connect(("127.0.0.1", port)).await.is_err() {
        assert!(Instant::now() < deadline, "the Kitchen did not start listening");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    Served { port, server }
}

/// One event of the stream: its name and its data.
type Received = (String, Value);

/// The stream as a browser reads it, over HTTP/1.1 with a chunked body.
struct EventReader {
    reader: BufReader<TcpStream>,
    headers: String,
    text: String,
}

impl Served {
    async fn stream(&self, query: &str, cookies: &str) -> EventReader {
        let mut socket = TcpStream::connect(("127.0.0.1", self.port)).await.unwrap();
        let request = format!(
            "GET /dashboard/stream{query} HTTP/1.1\r\nHost: 127.0.0.1\r\nAccept: text/event-stream\r\n\
             Accept-Encoding: gzip, br\r\nCookie: {cookies}\r\n\r\n"
        );
        socket.write_all(request.as_bytes()).await.unwrap();
        let mut reader = BufReader::new(socket);
        let mut headers = String::new();
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).await.unwrap();
            if line == "\r\n" || line.is_empty() {
                break;
            }
            headers.push_str(&line.to_ascii_lowercase());
        }

        EventReader {
            reader,
            headers,
            text: String::new(),
        }
    }
}

impl EventReader {
    /// The next event within `limit`, `None` when the stream ended. Panics when none came.
    async fn next(&mut self, limit: Duration) -> Option<Received> {
        let deadline = tokio::time::Instant::now() + limit;
        loop {
            if let Some(end) = self.text.find("\n\n") {
                let block: String = self.text.drain(..end + 2).collect();
                let mut name = None;
                let mut data = String::new();
                for line in block.lines() {
                    if let Some(value) = line.strip_prefix("event:") {
                        name = Some(value.trim().to_owned());
                    } else if let Some(value) = line.strip_prefix("data:") {
                        data.push_str(value.trim_start());
                    }
                }
                // A comment keeps the connection open; it is no event.
                let Some(name) = name else { continue };
                return Some((name, serde_json::from_str(&data).unwrap_or(Value::Null)));
            }
            let chunk = tokio::time::timeout_at(deadline, self.chunk())
                .await
                .expect("an event within the limit")?;
            self.text.push_str(&chunk);
        }
    }

    /// The events of the next `window`, which must end with no other.
    async fn quiet_for(&mut self, window: Duration) -> Vec<Received> {
        let deadline = tokio::time::Instant::now() + window;
        let mut seen = Vec::new();
        while let Ok(Some(event)) = tokio::time::timeout_at(deadline, self.next(window + Duration::from_secs(1))).await
        {
            seen.push(event);
        }
        seen
    }

    /// The next event named `name`, skipping pings.
    async fn next_named(&mut self, name: &str, limit: Duration) -> Value {
        let deadline = Instant::now() + limit;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.next(left).await {
                Some((seen, data)) if seen == name => return data,
                Some((seen, _)) if seen == "ping" => {}
                other => panic!("waiting for {name}, got {other:?}"),
            }
        }
    }

    /// The next update that changes a card or the order, skipping those of panels alone: a
    /// count behind that settles, or a frame read while a job was written, sends a panel first.
    async fn next_card_update(&mut self, limit: Duration) -> Value {
        let deadline = Instant::now() + limit;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let update = self.next_named("update", left).await;
            if update["cards"] != json!([]) || !update["order"].is_null() {
                return update;
            }
        }
    }

    /// The `end` event within `limit`, skipping pings and the updates a clock that moved brings.
    async fn end_within(&mut self, limit: Duration) -> Value {
        let deadline = Instant::now() + limit;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.next(left).await {
                Some((seen, data)) if seen == "end" => return data,
                Some((seen, _)) if seen == "ping" || seen == "update" => {}
                other => panic!("waiting for end, got {other:?}"),
            }
        }
    }

    async fn chunk(&mut self) -> Option<String> {
        let mut size = String::new();
        if self.reader.read_line(&mut size).await.ok()? == 0 {
            return None;
        }
        let size = usize::from_str_radix(size.trim(), 16).ok()?;
        if size == 0 {
            return None;
        }
        let mut bytes = vec![0; size + 2];
        self.reader.read_exact(&mut bytes).await.ok()?;
        bytes.truncate(size);
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }
}

fn machines(cards: &Value) -> Vec<String> {
    cards
        .as_array()
        .expect("cards")
        .iter()
        .map(|card| card["machine"].as_str().unwrap().to_owned())
        .collect()
}

/// The first response holds every card complete: its row, its status and its T3 part, so the
/// page asks nothing per card.
#[laravel::test(app = quick_app)]
async fn the_first_response_holds_every_card_complete(app: Application) -> laravel::Result<()> {
    let lena = sign_in(&app, &Person::new("lena").writes("moyn-dev/kitchen")).await;
    launched_box("lena", "kitchen", 7).await?;
    launched_box("lena", "kitchen", 8).await?;
    let processes = keep_listing(&["lena-kitchen-7", "lena-kitchen-8"]).await;

    let page = app.get("/").with_cookies_from(&lena).await;
    let page = page.assert_inertia();
    page.equals("protocol", 1)
        .equals("boxes.0.machine", "lena-kitchen-8")
        .etc();
    for card in page.prop("boxes").and_then(Value::as_array).expect("cards") {
        assert!(card["v"].is_string(), "{card}");
        assert!(card["status"]["pulls"].is_array(), "the status is in the card: {card}");
        assert_eq!(card["t3"]["state"], "unavailable", "the T3 part is in the card: {card}");
    }
    processes.assert_nothing_ran();

    Ok(())
}

/// The stream's first event is the complete frame, uncompressed and at once; a changed store
/// reaches it within two seconds, and only the card that changed is sent again.
#[laravel::test(app = quick_app)]
async fn a_change_reaches_the_stream_at_once_with_that_card_alone(app: Application) -> laravel::Result<()> {
    let lena = cookies_of(&sign_in(&app, &Person::new("lena").writes("moyn-dev/kitchen")).await);
    let (seven, _) = launched_box("lena", "kitchen", 7).await?;
    launched_box("lena", "kitchen", 8).await?;
    let processes = keep_listing(&["lena-kitchen-7", "lena-kitchen-8"]).await;
    let kitchen = serve(&app).await;

    let mut stream = kitchen.stream("", &lena).await;
    assert!(
        stream.headers.contains("content-type: text/event-stream"),
        "{}",
        stream.headers
    );
    assert!(
        !stream.headers.contains("content-encoding"),
        "an event stream is not compressed: {}",
        stream.headers
    );
    let frame = stream.next_named("frame", Duration::from_secs(2)).await;
    assert_eq!(machines(&frame["cards"]), ["lena-kitchen-8", "lena-kitchen-7"]);
    assert_eq!(frame["order"], json!(["lena-kitchen-8", "lena-kitchen-7"]));
    assert!(
        frame["authorized_at"].is_string(),
        "a frame says when access was decided: {frame}"
    );

    // Nothing changed, so nothing is sent.
    let quiet = stream.quiet_for(Duration::from_millis(700)).await;
    assert!(quiet.iter().all(|(name, _)| name == "ping"), "{quiet:?}");

    let changed = Instant::now();
    let stop = create!(Job {
        kind: JobKind::Stop,
        machine: &seven.machine,
        user_id: seven.user_id,
        owner: ORG,
        repo: "kitchen",
        state: JobState::Running,
    })
    .await?;
    let update = stream.next_card_update(Duration::from_secs(2)).await;
    assert!(changed.elapsed() < Duration::from_secs(2));
    assert_eq!(
        machines(&update["cards"]),
        ["lena-kitchen-7"],
        "only the card that changed: {update}"
    );
    assert_eq!(update["cards"][0]["job"]["id"], stop.id);
    assert!(update["authorized_at"].is_string(), "{update}");
    assert_eq!(update["order"], Value::Null);
    processes.assert_nothing_ran();

    Ok(())
}

/// The stream asks GitHub about the person's own Boxes alone (#567): a person who loses read
/// access to the repository of their own Box keeps the card and loses its title within one
/// recheck. An idle stream asks GitHub about access alone and runs no `sc`.
#[laravel::test(app = live_app)]
async fn a_lost_access_reaches_the_open_stream_and_asks_github_no_data(app: Application) -> laravel::Result<()> {
    let access = Arc::new(AtomicU16::new(2));
    let http = github_for_alice(&access);
    let alice = cookies_of(&alice_through_github(&app).await);
    launched_box("alice", "kitchen", 7).await?;
    let processes = keep_listing(&["alice-kitchen-7"]).await;
    let kitchen = serve(&app).await;
    let before = http.sent().len();

    let mut stream = kitchen.stream("", &alice).await;
    let frame = stream.next_named("frame", Duration::from_secs(5)).await;
    assert_eq!(frame["cards"][0]["title"], "Recorded title 7", "{frame}");

    access.store(0, Ordering::SeqCst);
    let update = stream.next_card_update(Duration::from_secs(3)).await;
    assert_eq!(machines(&update["cards"]), ["alice-kitchen-7"], "{update}");
    assert_eq!(update["cards"][0]["title"], Value::Null, "{update}");

    let asked: Vec<String> = http.sent()[before..]
        .iter()
        .map(|request| request.url().to_owned())
        .collect();
    assert!(
        asked
            .iter()
            .all(|url| url.ends_with("/repos/moyn-dev/kitchen") || url.ends_with("/user/memberships/orgs/moyn-dev")),
        "an open stream asks GitHub about access only: {asked:?}"
    );
    processes.assert_nothing_ran();

    Ok(())
}

/// The launcher's own card goes through the same gate on the stream as on the page (#567): a
/// cached status older than 20 seconds shows only while the stream's own last ask allowed the
/// repository, until its next recheck plus the ask's deadline, and once GitHub refuses them the repository, the next frame drops
/// the pull request, the title and the issue state.
#[laravel::test(app = quick_app)]
async fn the_open_stream_hides_a_launchers_github_fields_once_the_allow_lapses_or_github_refuses(
    app: Application,
) -> laravel::Result<()> {
    let browser = sign_in(
        &app,
        &Person::new("lena")
            .writes("moyn-dev/kitchen")
            .issues("moyn-dev/kitchen#7")
            .with("heads", "moyn-dev/kitchen#15=issues/7"),
    )
    .await;
    launched_box("lena", "kitchen", 7).await?;
    let _processes = keep_listing(&["lena-kitchen-7"]).await;
    support::answered(&app, &browser, "/boxes/lena-kitchen-7/status")
        .await
        .assert_json(json!({ "pull": { "number": 15 } }));
    let kitchen = serve(&app).await;
    // The stream's own allow counts for the next recheck plus the ask's deadline: 1.3 seconds.
    dashboard_streams::set_pace(Pace {
        ask_limit: Duration::from_secs(1),
        ..QUICK
    });
    let mut stream = kitchen.stream("", &cookies_of(&browser)).await;
    let frame = stream.next_named("frame", Duration::from_secs(3)).await;
    assert_eq!(frame["cards"][0]["status"]["pull"]["number"], 15, "{frame}");

    // GitHub hangs, so no allow is new: the status is six minutes old, and the stream's last
    // allow lapses within 1.3 seconds.
    let repository = "moyn-dev/kitchen".parse()?;
    github::set_simulated_hang(&repository, true).await?;
    app.travel(6.minutes());
    let lapsed = stream.next_card_update(Duration::from_secs(3)).await;
    let card = &lapsed["cards"][0];
    assert_eq!(card["status"]["pull"], Value::Null, "{lapsed}");
    assert_eq!(card["status"]["checked_at"], Value::Null, "{lapsed}");
    assert_eq!(
        card["title"], "Recorded title 7",
        "an allow that lapsed refuses nothing: {lapsed}"
    );

    github::set_simulated_hang(&repository, false).await?;
    github::set_simulated_answer("lena", &repository, Some(RepositoryAccess::None)).await?;
    let refused = stream.next_card_update(Duration::from_secs(3)).await;
    let card = &refused["cards"][0];
    assert_eq!(card["title"], Value::Null, "{refused}");
    assert_eq!(card["issue_state"], Value::Null, "{refused}");
    assert_eq!(card["status"]["title"], Value::Null, "{refused}");
    assert_eq!(card["status"]["issue_state"], Value::Null, "{refused}");
    assert_eq!(card["status"]["pull"], Value::Null, "{refused}");
    assert!(!refused.to_string().contains("Recorded title 7"), "{refused}");

    Ok(())
}

/// The stream's recheck is the launcher's own ask: its allow counts on that stream until the next
/// recheck could replace it, so their own card keeps its pull request between two rechecks. The
/// allow is the stream's alone: a page asked meanwhile shows the same old status without GitHub's
/// fields until its own ask answers.
#[laravel::test(app = quick_app)]
async fn a_launchers_card_keeps_its_pull_request_between_two_rechecks(app: Application) -> laravel::Result<()> {
    let browser = sign_in(
        &app,
        &Person::new("lena")
            .writes("moyn-dev/kitchen")
            .issues("moyn-dev/kitchen#7")
            .with("heads", "moyn-dev/kitchen#15=issues/7"),
    )
    .await;
    launched_box("lena", "kitchen", 7).await?;
    let _processes = keep_listing(&["lena-kitchen-7"]).await;
    support::answered(&app, &browser, "/boxes/lena-kitchen-7/status")
        .await
        .assert_json(json!({ "pull": { "number": 15 } }));
    let kitchen = serve(&app).await;
    dashboard_streams::set_pace(Pace {
        recheck_after: Duration::from_secs(60),
        ask_limit: Duration::from_secs(10),
        ..QUICK
    });
    let mut stream = kitchen.stream("", &cookies_of(&browser)).await;
    let frame = stream.next_named("frame", Duration::from_secs(3)).await;
    assert_eq!(frame["cards"][0]["status"]["pull"]["number"], 15, "{frame}");

    // The status and the allow are 25 seconds old; the next recheck is 35 seconds away.
    app.travel(25.seconds());
    let seen = stream.quiet_for(Duration::from_secs(1)).await;
    assert!(
        seen.iter().all(|(_, data)| data["cards"]
            .as_array()
            .is_none_or(|cards| cards.iter().all(|card| card["status"]["pull"]["number"] == 15))),
        "the pull request stays: {seen:?}"
    );
    let page = app
        .get("/boxes/lena-kitchen-7/status")
        .with_cookies_from(&browser)
        .await;
    page.assert_json(json!({ "pull": null, "github_hidden": true }));

    Ok(())
}

/// A refusal from the stream's own recheck hides the launcher's card at once and is stored, so a
/// page hides it too. A later allow from the stream lifts it on that stream alone: a page keeps the
/// stored refusal until its own ask answers.
#[laravel::test(app = quick_app)]
async fn a_streams_refusal_is_stored_and_its_allow_is_not(app: Application) -> laravel::Result<()> {
    let browser = sign_in(
        &app,
        &Person::new("lena")
            .writes("moyn-dev/kitchen")
            .issues("moyn-dev/kitchen#7")
            .with("heads", "moyn-dev/kitchen#15=issues/7"),
    )
    .await;
    launched_box("lena", "kitchen", 7).await?;
    let _processes = keep_listing(&["lena-kitchen-7"]).await;
    support::answered(&app, &browser, "/boxes/lena-kitchen-7/status")
        .await
        .assert_json(json!({ "pull": { "number": 15 } }));
    let kitchen = serve(&app).await;
    let mut stream = kitchen.stream("", &cookies_of(&browser)).await;
    stream.next_named("frame", Duration::from_secs(3)).await;
    app.travel(25.seconds());

    let repository = "moyn-dev/kitchen".parse()?;
    github::set_simulated_answer("lena", &repository, Some(RepositoryAccess::None)).await?;
    let refused = stream.next_card_update(Duration::from_secs(3)).await;
    assert_eq!(refused["cards"][0]["status"]["github_refused"], true, "{refused}");
    assert_eq!(refused["cards"][0]["title"], Value::Null, "{refused}");

    // GitHub allows again: the stream's next recheck shows the pull request on the stream.
    github::set_simulated_answer("lena", &repository, None).await?;
    app.travel(1.seconds());
    let allowed = stream.next_card_update(Duration::from_secs(3)).await;
    assert_eq!(allowed["cards"][0]["status"]["pull"]["number"], 15, "{allowed}");
    // GitHub hangs again, so a page's own ask behind cannot answer: the stored refusal holds there.
    github::set_simulated_hang(&repository, true).await?;
    app.get("/boxes/lena-kitchen-7/status")
        .with_cookies_from(&browser)
        .await
        .assert_json(json!({ "pull": null, "github_refused": true }));

    Ok(())
}

/// The stream serves the person's own views alone and sends nothing of others (#567): no count
/// of others' Boxes or archives and none of their rows, and the Others and Deleted views open
/// no stream. Those views load with the page.
#[laravel::test(app = live_app)]
async fn the_stream_sends_nothing_of_others(app: Application) -> laravel::Result<()> {
    let access = Arc::new(AtomicU16::new(2));
    let _http = github_for_alice(&access);
    let alice = cookies_of(&alice_through_github(&app).await);
    let bob = User::factory().create().await?;
    launched_box("alice", "kitchen", 7).await?;
    launched_box(&bob.login, "kitchen", 9).await?;
    let _processes = keep_listing(&["alice-kitchen-7", &format!("{}-kitchen-9", bob.login)]).await;
    let kitchen = serve(&app).await;

    for view in ["?view=others", "?view=deleted"] {
        let refused = kitchen.stream(view, &alice).await;
        assert!(
            refused.headers.starts_with("http/1.1 404"),
            "{view}: {}",
            refused.headers
        );
    }

    let mut stream = kitchen.stream("?view=mine", &alice).await;
    let frame = stream.next_named("frame", Duration::from_secs(5)).await;
    assert_eq!(machines(&frame["cards"]), ["alice-kitchen-7"], "{frame}");
    let counts = &frame["panels"]["counts"];
    assert_eq!(
        (counts["mine"].clone(), counts["others"].clone()),
        (json!(1), Value::Null),
        "{frame}"
    );
    assert_eq!(counts["deleted"], Value::Null, "{frame}");
    app.travel(31.seconds());
    for (_, data) in stream.quiet_for(Duration::from_secs(1)).await {
        assert!(!data.to_string().contains(&bob.login), "nothing of others: {data}");
        assert!(data["panels"]["counts"]["others"].is_null(), "{data}");
    }

    Ok(())
}

/// A person's streams share each live answer for one recheck interval, so three tabs ask GitHub
/// about a repository once an interval, not three times.
#[laravel::test(app = live_app)]
async fn several_tabs_of_one_person_ask_github_once_an_interval(app: Application) -> laravel::Result<()> {
    let access = Arc::new(AtomicU16::new(2));
    let http = github_for_alice(&access);
    let alice = cookies_of(&alice_through_github(&app).await);
    launched_box("alice", "kitchen", 7).await?;
    let _processes = keep_listing(&["alice-kitchen-7"]).await;
    let kitchen = serve(&app).await;
    dashboard_streams::set_pace(Pace {
        recheck_after: Duration::from_secs(1),
        ..QUICK
    });
    let asked = || {
        http.sent()
            .iter()
            .filter(|request| request.url().ends_with("/repos/moyn-dev/kitchen"))
            .count()
    };
    let before = asked();
    let mut tabs = Vec::new();
    for _ in 0..3 {
        let mut tab = kitchen.stream("", &alice).await;
        tab.next_named("frame", Duration::from_secs(5)).await;
        tabs.push(tab);
    }
    laravel::task::sleep(2500.milliseconds()).await;
    // Rechecks at about 0, 1 and 2 seconds.
    let asks = asked() - before;
    assert!((1..=4).contains(&asks), "{asks} asks of three tabs in 2.5 seconds");

    Ok(())
}

/// A rate limit pauses a person's rechecks until GitHub's reset, and a person's streams together
/// stay within 600 asks an hour.
#[laravel::test(app = live_app)]
async fn a_rate_limit_pauses_the_rechecks(app: Application) -> laravel::Result<()> {
    assert_eq!(Pace::PRODUCTION.interval(3), Duration::from_secs(30));
    assert_eq!(Pace::PRODUCTION.interval(21), Duration::from_secs(126));

    let access = Arc::new(AtomicU16::new(2));
    let http = github_for_alice(&access);
    let alice = cookies_of(&alice_through_github(&app).await);
    launched_box("alice", "kitchen", 7).await?;
    let _processes = keep_listing(&["alice-kitchen-7"]).await;
    let kitchen = serve(&app).await;
    let asked = || {
        http.sent()
            .iter()
            .filter(|request| request.url().ends_with("/repos/moyn-dev/kitchen"))
            .count()
    };
    let mut stream = kitchen.stream("", &alice).await;
    stream.next_named("frame", Duration::from_secs(5)).await;
    access.store(4, Ordering::SeqCst);
    laravel::task::sleep(1.seconds()).await;
    let limited = asked();
    laravel::task::sleep(1.seconds()).await;
    assert_eq!(asked(), limited, "no ask while the rate limit holds");

    Ok(())
}

/// One budget holds every ask of a person's streams (#567): with 100 repositories of their own
/// Boxes to ask about, the stream asks GitHub no more often than the budget lets it in a window,
/// 600 an hour in production.
#[laravel::test(app = live_app)]
async fn a_persons_streams_ask_github_within_one_budget(app: Application) -> laravel::Result<()> {
    assert_eq!(
        (Pace::PRODUCTION.ask_budget, Pace::PRODUCTION.budget_window),
        (600, Duration::from_secs(3600))
    );
    let access = Arc::new(AtomicU16::new(2));
    let http = github_for_alice(&access).with(
        "api.github.com/repos/moyn-dev/*",
        json!({ "permissions": { "pull": true, "push": false } }),
    );
    let alice = cookies_of(&alice_through_github(&app).await);
    let mut machines = Vec::new();
    for repo in 0..100 {
        launched_box("alice", &format!("repo{repo}"), 1).await?;
        machines.push(format!("alice-repo{repo}-1"));
    }
    let names: Vec<&str> = machines.iter().map(String::as_str).collect();
    let _processes = keep_listing(&names).await;
    let kitchen = serve(&app).await;
    dashboard_streams::set_pace(Pace {
        ask_budget: 30,
        budget_window: Duration::from_secs(2),
        ..QUICK
    });
    let asked = || {
        http.sent()
            .iter()
            .filter(|request| request.url().contains("api.github.com/"))
            .count()
    };
    let before = asked();
    let mut stream = kitchen.stream("?view=mine", &alice).await;
    stream.next_named("frame", Duration::from_secs(10)).await;
    laravel::task::sleep(1500.milliseconds()).await;
    let asks = asked() - before;
    assert!((1..=30).contains(&asks), "{asks} asks within a budget of 30");

    Ok(())
}

/// An allow of the stream's own ask shows the launcher's cached GitHub fields for the fastest
/// recheck plus the ask's deadline (40 seconds in production), however far the budget stretched
/// the interval: past that the card comes without them until the next allow.
#[laravel::test(app = quick_app)]
async fn a_stretched_interval_does_not_stretch_an_allow(app: Application) -> laravel::Result<()> {
    let browser = sign_in(
        &app,
        &Person::new("lena")
            .writes("moyn-dev/kitchen")
            .issues("moyn-dev/kitchen#7")
            .with("heads", "moyn-dev/kitchen#15=issues/7"),
    )
    .await;
    launched_box("lena", "kitchen", 7).await?;
    let _processes = keep_listing(&["lena-kitchen-7"]).await;
    support::answered(&app, &browser, "/boxes/lena-kitchen-7/status")
        .await
        .assert_json(json!({ "pull": { "number": 15 } }));
    let kitchen = serve(&app).await;
    // The repository and the membership in a budget of two asks every 20 seconds: a recheck
    // every 20 seconds, while an allow shows the fields for 1.3 seconds.
    let pace = Pace {
        ask_limit: Duration::from_secs(1),
        ask_budget: 2,
        budget_window: Duration::from_secs(20),
        ..QUICK
    };
    assert_eq!(pace.interval(2), Duration::from_secs(20));
    dashboard_streams::set_pace(pace);
    let mut stream = kitchen.stream("", &cookies_of(&browser)).await;
    let frame = stream.next_named("frame", Duration::from_secs(3)).await;
    assert_eq!(frame["cards"][0]["status"]["pull"]["number"], 15, "{frame}");

    // The status is six minutes old: only the allow shows its fields, until it lapses.
    app.travel(6.minutes());
    let lapsed = stream.next_card_update(Duration::from_secs(4)).await;
    assert_eq!(lapsed["cards"][0]["status"]["pull"], Value::Null, "{lapsed}");

    Ok(())
}

/// A refusal of the stream's own ask applies on the stream at once, also when it cannot be
/// stored: the launcher's card loses GitHub's fields, its title and its issue state.
#[laravel::test(app = quick_app)]
async fn a_refusal_that_cannot_be_stored_applies_on_the_stream(app: Application) -> laravel::Result<()> {
    let browser = sign_in(
        &app,
        &Person::new("lena")
            .writes("moyn-dev/kitchen")
            .issues("moyn-dev/kitchen#7")
            .with("heads", "moyn-dev/kitchen#15=issues/7"),
    )
    .await;
    launched_box("lena", "kitchen", 7).await?;
    let _processes = keep_listing(&["lena-kitchen-7"]).await;
    support::answered(&app, &browser, "/boxes/lena-kitchen-7/status")
        .await
        .assert_json(json!({ "pull": { "number": 15 } }));
    let kitchen = serve(&app).await;
    let mut stream = kitchen.stream("", &cookies_of(&browser)).await;
    stream.next_named("frame", Duration::from_secs(3)).await;
    app.travel(25.seconds());

    // From now on no answer of GitHub can be stored.
    laravel::db::query!(
        "CREATE TRIGGER no_stored_answers BEFORE INSERT ON cache WHEN NEW.key LIKE 'repository-access:%' \
         BEGIN SELECT RAISE(ABORT, 'refused for the test'); END"
    )
    .statement()
    .await?;
    laravel::db::query!(
        "CREATE TRIGGER no_stored_answer_updates BEFORE UPDATE ON cache WHEN NEW.key LIKE 'repository-access:%' \
         BEGIN SELECT RAISE(ABORT, 'refused for the test'); END"
    )
    .statement()
    .await?;
    let repository = "moyn-dev/kitchen".parse()?;
    github::set_simulated_answer("lena", &repository, Some(RepositoryAccess::None)).await?;
    let refused = stream.next_card_update(Duration::from_secs(3)).await;
    let card = &refused["cards"][0];
    assert_eq!(card["status"]["pull"], Value::Null, "{refused}");
    assert_eq!(card["title"], Value::Null, "{refused}");
    assert_eq!(card["issue_state"], Value::Null, "{refused}");
    assert!(!refused.to_string().contains("Recorded title 7"), "{refused}");

    Ok(())
}

/// Each repository is asked on its own: GitHub refuses Alice one repository while it hangs on
/// another, and her own Box of the refused one loses its title on her open stream at the next
/// recheck, long before the hanging ask gives up. The other's card stays on its last answer.
#[laravel::test(app = quick_app)]
async fn a_refusal_applies_while_another_repositorys_ask_hangs(app: Application) -> laravel::Result<()> {
    let alice = cookies_of(&sign_in(&app, &Person::new("alice").writes("moyn-dev/kitchen,moyn-dev/studio")).await);
    launched_box("alice", "kitchen", 9).await?;
    launched_box("alice", "studio", 4).await?;
    let _processes = keep_listing(&["alice-kitchen-9", "alice-studio-4"]).await;
    let kitchen = serve(&app).await;
    let mut stream = kitchen.stream("?view=mine", &alice).await;
    let frame = stream.next_named("frame", Duration::from_secs(3)).await;
    let mut shown = machines(&frame["cards"]);
    shown.sort();
    assert_eq!(shown, ["alice-kitchen-9", "alice-studio-4"]);

    github::set_simulated_hang(&"moyn-dev/studio".parse()?, true).await?;
    github::set_simulated_answer("alice", &"moyn-dev/kitchen".parse()?, Some(RepositoryAccess::None)).await?;
    let refused = Instant::now();
    let update = stream.next_card_update(Duration::from_secs(3)).await;
    assert_eq!(machines(&update["cards"]), ["alice-kitchen-9"], "{update}");
    assert_eq!(update["cards"][0]["title"], Value::Null, "{update}");
    assert!(
        refused.elapsed() < QUICK.ask_limit,
        "the refusal waited for the hanging ask: {:?}",
        refused.elapsed()
    );

    Ok(())
}

/// GitHub saying the person left the organization ends the stream at once, and so does a
/// connection that lasted its lifetime, with `reauth`, which the page answers with a new one.
#[laravel::test(app = quick_app)]
async fn a_departure_or_the_lifetime_ends_the_stream(app: Application) -> laravel::Result<()> {
    let lena = cookies_of(&sign_in(&app, &Person::new("lena").writes("moyn-dev/kitchen")).await);
    launched_box("lena", "kitchen", 7).await?;
    let _processes = keep_listing(&["lena-kitchen-7"]).await;
    let kitchen = serve(&app).await;

    dashboard_streams::set_pace(Pace {
        lifetime: Duration::from_secs(1),
        ..QUICK
    });
    let mut short = kitchen.stream("", &lena).await;
    short.next_named("frame", Duration::from_secs(3)).await;
    let end = short.next_named("end", Duration::from_secs(3)).await;
    assert_eq!(end, json!({ "reason": "reauth" }));
    assert!(short.next(Duration::from_secs(2)).await.is_none(), "the stream ended");
    dashboard_streams::set_pace(QUICK);

    let mut stream = kitchen.stream("", &lena).await;
    stream.next_named("frame", Duration::from_secs(3)).await;
    // A membership GitHub confirmed counts for five minutes; past them it is asked again.
    github::set_simulated_member("lena", false).await?;
    app.travel(6.minutes());
    let end = stream.end_within(Duration::from_secs(3)).await;
    assert_eq!(end, json!({ "reason": "membership" }));

    Ok(())
}

/// A job that stops, starts or deletes a Machine notes the new state in the kept listing, so the
/// card shows it within two seconds, with no `sc ls` and no tick to list the Machines again.
#[laravel::test(app = quick_app)]
async fn a_stopped_box_shows_stopped_before_sandcastle_is_asked_again(app: Application) -> laravel::Result<()> {
    let lena = cookies_of(&sign_in(&app, &Person::new("lena").writes("moyn-dev/kitchen")).await);
    launched_box("lena", "kitchen", 7).await?;
    launched_box("lena", "kitchen", 8).await?;
    let processes = keep_listing(&["lena-kitchen-7", "lena-kitchen-8"]).await;
    let kitchen = serve(&app).await;
    let mut stream = kitchen.stream("?view=mine", &lena).await;
    let frame = stream.next_named("frame", Duration::from_secs(3)).await;
    assert!(frame.to_string().contains("\"running\""), "{frame}");

    let stopped = Instant::now();
    sc::note("lena-kitchen-7", Some(MachineState::Stopped)).await;
    let update = stream.next_card_update(Duration::from_secs(2)).await;
    assert!(stopped.elapsed() < Duration::from_secs(2));
    assert_eq!(machines(&update["cards"]), ["lena-kitchen-7"], "{update}");
    assert_eq!(update["cards"][0]["state"], "stopped", "{update}");

    sc::note("lena-kitchen-8", None).await;
    let update = stream.next_card_update(Duration::from_secs(2)).await;
    assert_eq!(update["cards"][0]["machine"], "lena-kitchen-8", "{update}");
    assert_ne!(update["cards"][0]["state"], "running", "{update}");
    processes.assert_nothing_ran();

    Ok(())
}

/// The navigation's count of running jobs is a panel of the frame: it follows a job that ends.
#[laravel::test(app = quick_app)]
async fn the_running_jobs_count_follows_the_stream(app: Application) -> laravel::Result<()> {
    let lena = cookies_of(&sign_in(&app, &Person::new("lena").writes("moyn-dev/kitchen")).await);
    let (seven, _) = launched_box("lena", "kitchen", 7).await?;
    let _processes = keep_listing(&["lena-kitchen-7"]).await;
    let mut stop = create!(Job {
        kind: JobKind::Stop,
        machine: &seven.machine,
        user_id: seven.user_id,
        owner: ORG,
        repo: "kitchen",
        state: JobState::Running,
    })
    .await?;
    let kitchen = serve(&app).await;
    let mut stream = kitchen.stream("", &lena).await;
    let frame = stream.next_named("frame", Duration::from_secs(3)).await;
    assert_eq!(frame["panels"]["running_jobs"], 1, "{frame}");

    update!(stop { state: JobState::Done }).await?;
    let update = stream.next_named("update", Duration::from_secs(3)).await;
    assert_eq!(update["panels"]["running_jobs"], 0, "{update}");

    Ok(())
}

/// Signing out ends the stream of that session at its next recheck, with `end`.
#[laravel::test(app = database_sessions_app)]
async fn signing_out_ends_the_stream(app: Application) -> laravel::Result<()> {
    let browser = sign_in(&app, &Person::new("lena").writes("moyn-dev/kitchen")).await;
    launched_box("lena", "kitchen", 7).await?;
    let _processes = keep_listing(&["lena-kitchen-7"]).await;
    let kitchen = serve(&app).await;
    let mut stream = kitchen.stream("", &cookies_of(&browser)).await;
    stream.next_named("frame", Duration::from_secs(2)).await;

    app.post("/sign-out")
        .with_cookies_from(&browser)
        .await
        .assert_redirect();

    let end = stream.next_named("end", Duration::from_secs(3)).await;
    assert_eq!(end, json!({ "reason": "signed_out" }));
    assert!(stream.next(Duration::from_secs(2)).await.is_none(), "the stream ended");

    Ok(())
}

/// A Kitchen that stops ends the open streams without `end`, so the pages reconnect.
#[laravel::test(app = quick_app)]
async fn a_stopping_kitchen_ends_its_streams(app: Application) -> laravel::Result<()> {
    let lena = cookies_of(&sign_in(&app, &Person::new("lena").writes("moyn-dev/kitchen")).await);
    launched_box("lena", "kitchen", 7).await?;
    let _processes = keep_listing(&["lena-kitchen-7"]).await;
    let kitchen = serve(&app).await;
    let mut stream = kitchen.stream("", &lena).await;
    stream.next_named("frame", Duration::from_secs(2)).await;

    // What systemd sends the web unit on a deploy.
    kill_process(getpid(), Signal::TERM).unwrap();

    assert!(
        stream.next(Duration::from_secs(10)).await.is_none(),
        "the stream ended without `end`"
    );
    let stopped = tokio::time::timeout(Duration::from_secs(10), kitchen.server).await;
    assert!(matches!(stopped, Ok(Ok(Ok(())))), "the server stopped: {stopped:?}");

    Ok(())
}

/// A stop from the Dashboard names its job in the flash, which the card follows; a refusal names
/// none and says why, and a failed job says why it failed.
#[laravel::test(app = quick_app)]
async fn a_cards_action_names_its_job_or_says_why_not(app: Application) -> laravel::Result<()> {
    let _queue = queue::fake();
    let lena = sign_in(&app, &Person::new("lena").writes("moyn-dev/kitchen")).await;
    launched_box("lena", "kitchen", 7).await?;
    let _processes = keep_listing(&["lena-kitchen-7"]).await;

    app.post("/boxes/lena-kitchen-7/stop")
        .form([("return", "/")])
        .with_cookies_from(&lena)
        .await
        .assert_redirect_to("/");
    let mut stop = Job::query().order_by(Job::id.desc()).first().await?.expect("a stop");
    assert_eq!(stop.kind, JobKind::Stop);
    app.get("/")
        .with_cookies_from(&lena)
        .await
        .assert_inertia()
        .equals("started_job", stop.id)
        .etc();

    app.post("/boxes/lena-kitchen-7/stop")
        .form([("return", "/")])
        .with_cookies_from(&lena)
        .await
        .assert_redirect_to("/");
    let refused = app.get("/").with_cookies_from(&lena).await;
    refused
        .assert_inertia()
        .equals("started_job", Value::Null)
        .equals("status", "lena-kitchen-7 has an unfinished job already.")
        .etc();

    update!(stop {
        state: JobState::Failed,
        failure: Some("Sandcastle did not stop the Box.".to_owned()),
    })
    .await?;
    app.get(format!("/jobs/{}/state", stop.id))
        .with_cookies_from(&lena)
        .await
        .assert_json(json!({ "state": "failed", "failure": "Sandcastle did not stop the Box." }));

    Ok(())
}

async fn twenty_boxes_with_an_hour_of_samples(_app: &Application) -> laravel::Result<Vec<String>> {
    sign_in(_app, &Person::new("lena").writes("moyn-dev/kitchen")).await;
    let now = Timestamp::from(laravel::now());
    let mut running = Vec::new();
    for number in 1..=20 {
        let (record, _) = launched_box("lena", "kitchen", number).await?;
        let minutes = 0..60_i64;
        let at = |minute: i64| now - SignedDuration::from_mins(60 - minute);
        BoxUsageSample::insert(
            minutes
                .clone()
                .map(|minute| {
                    row!(BoxUsageSample {
                        machine: &record.machine,
                        box_id: Some(record.id),
                        sampled_at: at(minute),
                        cpu_ns: minute * 1_000_000_000,
                        cpu_allowance_ns: 1_000_000_000_i64,
                        memory_bytes: 1_i64 << 30,
                        memory_limit_bytes: 4_i64 << 30,
                        memory_min_bytes: None::<i64>,
                        memory_max_bytes: None::<i64>,
                        memory_peak_bytes: None::<i64>,
                        processes: Some(10),
                        disk_read_bytes: None::<i64>,
                        disk_write_bytes: None::<i64>,
                        net_rx_bytes: None::<i64>,
                        net_tx_bytes: None::<i64>,
                    })
                })
                .collect::<Vec<_>>(),
        )
        .await?;
        BoxActivitySample::insert(
            minutes
                .map(|minute| {
                    row!(BoxActivitySample {
                        machine: &record.machine,
                        box_id: Some(record.id),
                        sampled_at: at(minute),
                        input_tokens: minute * 1000,
                        output_tokens: minute * 100,
                        tool_calls: minute,
                        tool_errors: 0_i64,
                        prompts: minute / 10,
                        agents: "{}",
                        last_prompt_at: None::<Timestamp>,
                        last_prompt: None::<String>,
                        last_tool_at: None::<Timestamp>,
                        last_tool_kind: None::<String>,
                        last_tool: None::<String>,
                        last_tool_failed: false,
                    })
                })
                .collect::<Vec<_>>(),
        )
        .await?;
        running.push(record.machine);
    }
    Ok(running)
}

/// One projection pass of a stream with 20 Boxes, each with an hour of usage and activity
/// samples, and five passes at once as five open tabs would. `cargo test --test dashboard_stream
/// projection_cost -- --ignored --nocapture` prints the numbers in `implementation-notes.md`.
#[laravel::test(app = quick_app)]
#[ignore = "a measurement, not a check"]
async fn projection_cost(_app: Application) -> laravel::Result<()> {
    let running = twenty_boxes_with_an_hour_of_samples(&_app).await?;
    let running: Vec<&str> = running.iter().map(String::as_str).collect();
    let _processes = keep_listing(&running).await;
    let lena = user("lena").await?;
    let decision = cards::decide(
        &mut Viewer::held(None, &lena),
        View::Active,
        T3Allowed::Yes,
        Others::NoToken,
    )
    .await?;

    // Each tab keeps the samples it read; an idle pass reads them again only after a new one.
    let mut tab = Samples::default();
    assert_eq!(
        cards::frame(&lena, &decision, false, kept(), &mut tab)
            .await?
            .cards
            .len(),
        20
    );
    let mut one = Vec::new();
    for _ in 0..20 {
        let started = Instant::now();
        cards::frame(&lena, &decision, false, kept(), &mut tab).await?;
        one.push(started.elapsed());
    }
    let mut tabs: Vec<Samples> = (0..5).map(|_| Samples::default()).collect();
    let mut five = Vec::new();
    for _ in 0..10 {
        let started = Instant::now();
        futures_util::future::try_join_all(
            tabs.iter_mut()
                .map(|tab| cards::frame(&lena, &decision, false, kept(), tab)),
        )
        .await?;
        five.push(started.elapsed());
    }
    one.sort();
    five.sort();
    println!(
        "projection_cost: one pass median {:?}, max {:?}; five at once median {:?}, max {:?}",
        one[one.len() / 2],
        one[one.len() - 1],
        five[five.len() / 2],
        five[five.len() - 1]
    );

    Ok(())
}

/// What `GET /` spends with 20 Boxes, each with an hour of samples: the whole response, and its
/// parts. `cargo test --release --test dashboard_stream first_response_cost -- --ignored
/// --nocapture` prints the numbers in `implementation-notes.md`.
#[laravel::test(app = quick_app)]
#[ignore = "a measurement, not a check"]
async fn first_response_cost(app: Application) -> laravel::Result<()> {
    let running = twenty_boxes_with_an_hour_of_samples(&app).await?;
    let running: Vec<&str> = running.iter().map(String::as_str).collect();
    let _processes = keep_listing(&running).await;
    let browser = sign_in(&app, &Person::new("lena").writes("moyn-dev/kitchen")).await;
    let lena = user("lena").await?;
    let median = |mut runs: Vec<Duration>| {
        runs.sort();
        (runs[runs.len() / 2], runs[runs.len() - 1])
    };
    let mut whole = Vec::new();
    for _ in 0..20 {
        let started = Instant::now();
        app.get("/").with_cookies_from(&browser).await.assert_ok();
        whole.push(started.elapsed());
    }
    let (mut decide, mut fresh, mut warm, mut serialize) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut kept_samples = Samples::default();
    for _ in 0..20 {
        let mut viewer = Viewer::held(None, &lena);
        let started = Instant::now();
        let decision = cards::decide(&mut viewer, View::Active, T3Allowed::Yes, Others::NoToken).await?;
        decide.push(started.elapsed());
        let started = Instant::now();
        let frame = cards::frame(
            &lena,
            &decision,
            false,
            Statuses::AskBehind(&mut viewer),
            &mut Samples::default(),
        )
        .await?;
        fresh.push(started.elapsed());
        let started = Instant::now();
        cards::frame(
            &lena,
            &decision,
            false,
            Statuses::AskBehind(&mut viewer),
            &mut kept_samples,
        )
        .await?;
        warm.push(started.elapsed());
        let started = Instant::now();
        let bytes = serde_json::to_vec(&frame)?.len();
        serialize.push(started.elapsed());
        assert!(bytes > 0);
    }
    println!(
        "first_response_cost: GET / {:?}; decide {:?}; frame with samples read {:?}, with samples kept {:?}; serialize {:?}",
        median(whole),
        median(decide),
        median(fresh),
        median(warm),
        median(serialize)
    );

    Ok(())
}
