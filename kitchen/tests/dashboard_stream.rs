//! The Dashboard's cards and its stream (#567), through a real listener: the first response
//! holds every card, and the stream sends what changes, asks again who may see what, and ends
//! when the session or the server does.

mod support;

use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicU16, Ordering};
use std::time::{Duration, Instant};

use app::actions::box_list::View;
use app::actions::cards::{self, Origin, Samples, T3Allowed};
use app::actions::github;
use app::actions::others_counts::Others;
use app::actions::sc::{self, MachineState};
use app::actions::visibility::Viewer;
use app::http::handlers::dashboard_streams::{self, Pace};
use app::models::{BoxActivitySample, BoxUsageSample, Job, JobKind, JobState, User};
use flate2::write::GzDecoder;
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

/// A frame every 100 ms and a recheck every 300 ms, so a test sees a recheck at once.
const QUICK: Pace = Pace {
    frame_every: Duration::from_millis(100),
    recheck_after: Duration::from_millis(300),
    ask_limit: Duration::from_secs(5),
    github_tolerance: Duration::from_secs(300),
    ping_every: Duration::from_secs(15),
    lifetime: Duration::from_secs(600),
};

/// [`quick_app`] with the `t3-attention` tick on, whose reads the cards' T3 parts are.
fn ticking_app() -> Application {
    dashboard_streams::set_pace(QUICK);
    kitchen().with_env("KITCHEN_T3_ATTENTION", "true").create()
}

/// [`live_app`] with the `t3-attention` tick on.
fn live_ticking_app() -> Application {
    dashboard_streams::set_pace(QUICK);
    app::testing::configure()
        .with_envs([
            ("APP_URL", KITCHEN),
            ("GITHUB_CLIENT_ID", "Iv23-kitchen"),
            ("GITHUB_CLIENT_SECRET", "kitchen-secret"),
            ("KITCHEN_GITHUB_ORG", ORG),
            ("KITCHEN_SC_BIN", "sc"),
            ("KITCHEN_LAUNCH_PROJECT", PROJECT),
            ("KITCHEN_T3_ATTENTION", "true"),
        ])
        .create()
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

/// The stream as a browser reads it, over HTTP/1.1 with a chunked body, gzipped when it says so.
struct EventReader {
    reader: BufReader<TcpStream>,
    headers: String,
    text: String,
    /// The bytes of every event read so far, decoded (chunk sizes aside).
    bytes: usize,
    /// The bytes of the body read so far, as they came over the wire (chunk sizes aside).
    wire: usize,
    /// Decodes each chunk as it arrives, when the stream is gzipped.
    gzip: Option<GzDecoder<Vec<u8>>>,
    /// Every event read so far, as it was sent, comments too.
    blocks: Vec<String>,
}

impl Served {
    /// The stream as a browser asks for it, which takes gzip and brotli.
    async fn stream(&self, query: &str, cookies: &str) -> EventReader {
        self.stream_taking(query, cookies, &["gzip, br"]).await
    }

    /// The stream asked for with one `Accept-Encoding` field for each of `accept_encoding`.
    async fn stream_taking(&self, query: &str, cookies: &str, accept_encoding: &[&str]) -> EventReader {
        let mut socket = TcpStream::connect(("127.0.0.1", self.port)).await.unwrap();
        let accept_encoding: String = accept_encoding
            .iter()
            .map(|value| format!("Accept-Encoding: {value}\r\n"))
            .collect();
        let request = format!(
            "GET /dashboard/stream{query} HTTP/1.1\r\nHost: 127.0.0.1\r\nAccept: text/event-stream\r\n\
             {accept_encoding}Cookie: {cookies}\r\n\r\n"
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

        let gzip = headers
            .contains("content-encoding: gzip")
            .then(|| GzDecoder::new(Vec::new()));
        EventReader {
            reader,
            headers,
            text: String::new(),
            bytes: 0,
            wire: 0,
            gzip,
            blocks: Vec::new(),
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
                self.bytes += block.len();
                self.blocks.push(block.clone());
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

    /// The updates up to the one by which every card of `machines` came read at `at`, in full
    /// or in `reads`, within `limit`. A tick's `sc ls` can publish before its T3 reads finish,
    /// and staggered reads can bring several updates, so the first update is not the read.
    async fn read_at(&mut self, machines: &[&str], at: &str, limit: Duration) -> Vec<Value> {
        let deadline = Instant::now() + limit;
        let mut left: Vec<&str> = machines.to_vec();
        let mut seen = Vec::new();
        while !left.is_empty() {
            let wait = deadline.saturating_duration_since(Instant::now());
            let update = self.next_named("update", wait).await;
            left.retain(|machine| {
                let read = |time: &Value| time == at;
                let in_reads = read(&update["reads"][machine]["t3"]);
                let in_cards = update["cards"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|card| card["machine"] == *machine && read(&card["t3"]["observed_at"]));
                !(in_reads || in_cards)
            });
            seen.push(update);
        }
        seen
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

    /// The next chunk's text, decoded; `None` once the body ended, which for a gzipped stream
    /// must end with a gzip trailer that matches what came before it.
    async fn chunk(&mut self) -> Option<String> {
        let mut size = String::new();
        let size = match self.reader.read_line(&mut size).await {
            Ok(0) | Err(_) => 0,
            Ok(_) => usize::from_str_radix(size.trim(), 16).unwrap_or(0),
        };
        if size == 0 {
            if let Some(mut gzip) = self.gzip.take() {
                gzip.try_finish()
                    .expect("a gzipped stream ends with its trailer, whose checksum and length match");
                assert!(
                    gzip.get_ref().is_empty(),
                    "nothing after the last event: {:?}",
                    gzip.get_ref()
                );
            }
            return None;
        }
        let mut bytes = vec![0; size + 2];
        self.reader.read_exact(&mut bytes).await.ok()?;
        bytes.truncate(size);
        self.wire += size;
        if let Some(gzip) = &mut self.gzip {
            // Each chunk decodes alone into whole events, so the browser shows each as it arrives.
            gzip.write_all(&bytes).unwrap();
            gzip.flush().unwrap();
            bytes = std::mem::take(gzip.get_mut());
            let text = String::from_utf8(bytes.clone()).expect("UTF-8 once decoded");
            assert!(
                text.is_empty() || text.ends_with("\n\n"),
                "a chunk that is not whole events: {text:?}"
            );
        }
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

/// The first response holds every card complete but for what GitHub says: its row, its samples
/// and its T3 part, and no pull request status, which each card asks `/boxes/{machine}/status`
/// for (#567).
#[laravel::test(app = ticking_app)]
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
        for field in [
            "pull",
            "pulls",
            "checked_at",
            "github_hidden",
            "github_refused",
            "changes",
        ] {
            assert!(card["status"].get(field).is_none(), "no {field} in the props: {card}");
        }
        assert!(
            card["status"].get("usage").is_some(),
            "the samples are in the card: {card}"
        );
        assert_eq!(card["t3"]["state"], "unavailable", "the T3 part is in the card: {card}");
    }
    processes.assert_nothing_ran();

    Ok(())
}

/// The stream's first event is the complete frame, at once; a changed store reaches it within two
/// seconds, and only the card that changed is sent again. A browser that takes gzip gets the
/// stream gzipped, and each event decodes as it arrives, without the bytes of the next (the
/// reader decodes chunk by chunk and checks that each is whole events).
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
        stream.headers.contains("content-encoding: gzip")
            && stream.headers.contains("vary: accept-encoding")
            && stream.headers.contains("cache-control: no-cache, no-transform"),
        "the stream is gzipped for a browser that takes it: {}",
        stream.headers
    );
    let frame = stream.next_named("frame", Duration::from_secs(2)).await;
    assert!(stream.text.is_empty(), "the frame came whole, alone: {:?}", stream.text);
    assert!(
        stream.wire < stream.bytes,
        "{} bytes sent for {}",
        stream.wire,
        stream.bytes
    );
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

/// A client that takes no gzip gets the stream as plain text, as before (#567). Every
/// `Accept-Encoding` field counts, so a later field's refusal holds against an earlier `*`.
#[laravel::test(app = quick_app)]
async fn a_client_without_gzip_gets_the_stream_plain(app: Application) -> laravel::Result<()> {
    let lena = cookies_of(&sign_in(&app, &Person::new("lena").writes("moyn-dev/kitchen")).await);
    launched_box("lena", "kitchen", 7).await?;
    let _processes = keep_listing(&["lena-kitchen-7"]).await;
    let kitchen = serve(&app).await;

    let refusals: [&[&str]; 4] = [&[], &["br"], &["gzip;q=0, br"], &["*", "gzip;q=0"]];
    for accept_encoding in refusals {
        let mut stream = kitchen.stream_taking("", &lena, accept_encoding).await;
        assert!(
            stream.headers.contains("content-type: text/event-stream")
                && !stream.headers.contains("content-encoding")
                && stream.headers.contains("cache-control: no-cache, no-transform"),
            "{accept_encoding:?}: {}",
            stream.headers
        );
        let frame = stream.next_named("frame", Duration::from_secs(2)).await;
        assert_eq!(machines(&frame["cards"]), ["lena-kitchen-7"]);
        assert_eq!(stream.wire, stream.bytes, "{accept_encoding:?}");
    }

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

/// The stream asks GitHub about the membership alone and carries nothing GitHub says about a Box
/// (#567): the first response holds the card's pull request status, by step 1's gate, while the
/// stream's cards hold no pull request status and no `changes`, which the page reads from
/// `/boxes/{machine}/status`. An idle stream runs no `sc`.
#[laravel::test(app = live_app)]
async fn the_stream_asks_github_about_the_membership_alone(app: Application) -> laravel::Result<()> {
    let access = Arc::new(AtomicU16::new(2));
    let http = github_for_alice(&access);
    let alice = cookies_of(&alice_through_github(&app).await);
    launched_box("alice", "kitchen", 7).await?;
    let processes = keep_listing(&["alice-kitchen-7"]).await;
    let kitchen = serve(&app).await;
    // Past the five minutes a stored yes serves, so the stream asks GitHub.
    app.travel(6.minutes());
    let before = http.sent().len();

    let mut stream = kitchen.stream("", &alice).await;
    let frame = stream.next_named("frame", Duration::from_secs(5)).await;
    let card = &frame["cards"][0];
    assert_eq!(card["title"], "Recorded title 7", "{frame}");
    for field in ["pull", "pulls", "checked_at", "github_hidden", "changes"] {
        assert!(card["status"].get(field).is_none(), "no {field} on the stream: {frame}");
    }
    assert!(card["status"].get("usage").is_some(), "{frame}");
    // A few rechecks.
    laravel::task::sleep(1.seconds()).await;

    let asked: Vec<String> = http.sent()[before..]
        .iter()
        .map(|request| request.url().to_owned())
        .collect();
    assert!(!asked.is_empty(), "the stream asks about the membership");
    assert!(
        asked.iter().all(|url| url.ends_with("/user/memberships/orgs/moyn-dev")),
        "an open stream asks GitHub about the membership only: {asked:?}"
    );
    processes.assert_nothing_ran();

    Ok(())
}

/// The Others view has no stream, so its first response settles the T3 part itself (#567): with
/// a membership too old to serve from what is stored, the page asks GitHub, as each card's `/t3`
/// did before, and no card says "checking". A view with a stream leaves it to the stream, but
/// for the fallback's reload of a page whose stream failed, which settles it too.
#[laravel::test(app = live_ticking_app)]
async fn the_others_view_settles_the_t3_part_in_its_first_response(app: Application) -> laravel::Result<()> {
    let access = Arc::new(AtomicU16::new(2));
    let _http = github_for_alice(&access);
    let alice = alice_through_github(&app).await;
    let bob = User::factory().create().await?;
    launched_box("alice", "kitchen", 7).await?;
    launched_box(&bob.login, "kitchen", 9).await?;
    let _processes = keep_listing(&["alice-kitchen-7", &format!("{}-kitchen-9", bob.login)]).await;
    app.travel(6.minutes());

    let mine = app.get("/").with_cookies_from(&alice).await;
    let mine = mine.assert_inertia();
    assert_eq!(
        mine.prop("boxes").and_then(|boxes| boxes[0]["t3"]["state"].as_str()),
        Some("checking")
    );

    let reloaded = app
        .get("/")
        .header("x-dashboard-fallback", "1")
        .with_cookies_from(&alice)
        .await;
    let reloaded = reloaded.assert_inertia();
    let t3 = reloaded.prop("boxes").map(|boxes| boxes[0]["t3"]["state"].clone());
    assert!(
        t3.as_ref()
            .is_some_and(|state| state.is_string() && state != "checking"),
        "{t3:?}"
    );

    app.travel(6.minutes());
    let others = app.get("/?view=others").with_cookies_from(&alice).await;
    let others = others.assert_inertia();
    let cards = others.prop("boxes").and_then(Value::as_array).expect("cards").clone();
    assert_eq!(
        machines(&Value::Array(cards.clone())),
        [format!("{}-kitchen-9", bob.login)]
    );
    assert_eq!(cards[0]["t3"]["state"], "unavailable", "{cards:?}");

    Ok(())
}

/// A Kitchen without the `t3-attention` tick has read no Box, so a card's T3 part tells the card
/// to ask `/boxes/{machine}/t3` itself (`ask`), as before step 2, on the Others view too; that
/// request reads the Box.
#[laravel::test(app = quick_app)]
async fn without_the_tick_a_card_asks_t3_itself(app: Application) -> laravel::Result<()> {
    let alice = sign_in(&app, &Person::new("alice").writes("moyn-dev/kitchen")).await;
    sign_in(&app, &Person::new("bob").writes("moyn-dev/kitchen")).await;
    launched_box("bob", "kitchen", 9).await?;
    let _processes = keep_listing(&["bob-kitchen-9"]).await;

    let others = app.get("/?view=others").with_cookies_from(&alice).await;
    let others = others.assert_inertia();
    let cards = others.prop("boxes").and_then(Value::as_array).expect("cards").clone();
    assert_eq!(machines(&Value::Array(cards.clone())), ["bob-kitchen-9"]);
    assert_eq!(cards[0]["t3"]["state"], "ask", "{cards:?}");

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

/// A stop from the Dashboard names its job and its Box in the flash, which that Box's card alone
/// follows; a refusal names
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
        .equals("started_job", json!({ "job": stop.id, "machine": "lena-kitchen-7" }))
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
        cards::frame(&lena, &decision, false, Origin::Stream, &mut tab)
            .await?
            .cards
            .len(),
        20
    );
    let mut one = Vec::new();
    for _ in 0..20 {
        let started = Instant::now();
        cards::frame(&lena, &decision, false, Origin::Stream, &mut tab).await?;
        one.push(started.elapsed());
    }
    let mut tabs: Vec<Samples> = (0..5).map(|_| Samples::default()).collect();
    let mut five = Vec::new();
    for _ in 0..10 {
        let started = Instant::now();
        futures_util::future::try_join_all(
            tabs.iter_mut()
                .map(|tab| cards::frame(&lena, &decision, false, Origin::Stream, tab)),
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
        let frame = cards::frame(&lena, &decision, false, Origin::Page, &mut Samples::default()).await?;
        fresh.push(started.elapsed());
        let started = Instant::now();
        cards::frame(&lena, &decision, false, Origin::Page, &mut kept_samples).await?;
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

/// What T3 answers on a Box whose threads do not change: one waits for an answer, one works, one
/// is settled.
fn steady_t3() -> String {
    let threads = json!({ "threads": [
        { "id": "ask", "title": "Deploy the docs of the Dashboard's stream", "status": "running",
          "since": "2026-12-24T09:00:00Z", "pendingRuntimeRequest": { "kind": "user_input" },
          "request": "Deploy the docs to production now, or wait for the review of #567?" },
        { "id": "plan", "title": "Plan the follow-up for the Others view", "status": "completed",
          "pendingBackgroundTasks": [{ "kind": "subagent" }] },
        { "id": "done", "title": "Review the pull request of #567", "status": "idle" },
    ]});
    format!("Pairings: []\nDevices: []\nThreads: {threads}")
}

/// `sc` as the `t3-attention` tick asks it: `running` listed, and each Box's T3 answering
/// [`steady_t3`].
fn steady_sandcastle(running: &[&str]) -> process::ProcessFake {
    process::fake()
        .with("sc ls --json *", listing(running))
        .with("sc connect -q * -- *bash -s*", steady_t3())
        .prevent_stray_processes()
}

/// A card that does not change is not sent again while the tick reads its Box every 15 seconds
/// (#567): each read's time comes alone, in `reads`, so the page renews the T3 part's age and
/// keeps it. A read that grows old still changes the card: its `stale` is part of `v`.
#[laravel::test(app = ticking_app)]
async fn an_unchanged_card_is_not_sent_again_while_the_tick_reads_it(app: Application) -> laravel::Result<()> {
    let browser = sign_in(&app, &Person::new("lena").writes("moyn-dev/kitchen")).await;
    let lena = cookies_of(&browser);
    launched_box("lena", "kitchen", 7).await?;
    app.freeze_second();
    let _sandcastle = steady_sandcastle(&["lena-kitchen-7"]);
    app.tick("t3-attention").await?;
    let kitchen = serve(&app).await;

    let mut stream = kitchen.stream("", &lena).await;
    let frame = stream.next_named("frame", Duration::from_secs(2)).await;
    let t3 = &frame["cards"][0]["t3"];
    assert_eq!(t3["state"], "read", "{frame}");
    assert_eq!(t3["stale"], false, "{frame}");
    assert_eq!(t3["threads"].as_array().map(Vec::len), Some(3), "{frame}");
    let v = frame["cards"][0]["v"].clone();

    // Three minutes of ticks, each a new read of the same threads.
    for _ in 0..12 {
        app.travel(15.seconds());
        app.tick("t3-attention").await?;
        let read_at = Timestamp::from(laravel::now()).to_string();
        // The tick writes the two reads apart, so a pass between them sends the `t3` read's time
        // first and the threads' in the next update; the read is in once both came.
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut updates = stream
            .read_at(&["lena-kitchen-7"], &read_at, Duration::from_secs(5))
            .await;
        while updates
            .last()
            .is_none_or(|update| update["reads"]["lena-kitchen-7"]["threads"] != read_at)
        {
            let left = deadline.saturating_duration_since(Instant::now());
            updates.push(stream.next_named("update", left).await);
        }
        for update in &updates {
            assert_eq!(update["cards"], json!([]), "no card again: {update}");
        }
        let read = updates.last().map(|update| update["reads"].clone());
        assert_eq!(
            read,
            Some(json!({ "lena-kitchen-7": { "t3": read_at, "threads": read_at } })),
            "each part with its own read: {updates:?}"
        );
    }
    let page = app.get("/").with_cookies_from(&browser).await;
    let page = page.assert_inertia();
    page.equals("boxes.0.v", v.clone())
        .equals("boxes.0.t3.stale", false)
        .equals("boxes.0.t3.observed_at", Timestamp::from(laravel::now()).to_string())
        .equals("boxes.0.status.threads.stale", false)
        .etc();

    // No read for longer than `attention::STALE_AFTER`: the card goes stale, and is sent. Each
    // part reads the clock on its own, so a pass that the clock's jump lands in sends the card
    // with one part stale and the next pass sends it with both.
    app.travel(46.seconds());
    let deadline = Instant::now() + Duration::from_secs(2);
    let update = loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let update = stream.next_card_update(left).await;
        assert_eq!(machines(&update["cards"]), ["lena-kitchen-7"], "{update}");
        if update["cards"][0]["t3"]["stale"] == true && update["cards"][0]["status"]["threads"]["stale"] == true {
            break update;
        }
    };
    assert_ne!(update["cards"][0]["v"], v, "{update}");

    Ok(())
}

/// Words for the titles of threads, so that they compress as a person's text does and not as one
/// string repeated.
const WORDS: &str = "deploy the docs stream review pull request fix flaky test of card dashboard kitchen box launch relaunch archive session capture index warning badge github membership token sidecar route caddy proxy tailnet image build release cask migrate schema sample usage activity thread t3 pairing device follow-up others view compress";

/// A number that looks random but is the same on every run: splitmix64.
fn mixed(seed: u64) -> u64 {
    let mut z = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

fn title(seed: u64) -> String {
    let words: Vec<&str> = WORDS.split(' ').collect();
    (0..5 + mixed(seed) % 6)
        .map(|word| words[(mixed(seed * 31 + word) % words.len() as u64) as usize])
        .collect::<Vec<_>>()
        .join(" ")
}

/// What T3 answers on a Box with `count` threads, whose titles and states change with `round`
/// for the first `changing` of them.
fn t3_with(seed: u64, count: u64, changing: u64, round: u64) -> String {
    let threads: Vec<Value> = (0..count)
        .map(|thread| {
            let turn = if thread < changing { round } else { 0 };
            let key = seed * 1_000 + thread * 7 + turn;
            match mixed(key) % 12 {
                0 => json!({ "id": format!("t-{seed}-{thread}"), "title": title(key), "status": "running",
                    "since": "2026-12-24T09:00:00Z", "pendingRuntimeRequest": { "kind": "user_input" },
                    "request": title(key + 1) }),
                1..4 => json!({ "id": format!("t-{seed}-{thread}"), "title": title(key), "status": "completed",
                    "pendingBackgroundTasks": [{ "kind": "subagent" }] }),
                _ => json!({ "id": format!("t-{seed}-{thread}"), "title": title(key), "status": "idle" }),
            }
        })
        .collect();
    format!("Pairings: []\nDevices: []\nThreads: {}", json!({ "threads": threads }))
}

/// Thirteen running Boxes as a busy Kitchen has them: an hour of usage and activity samples, a
/// last prompt and tool, and three T3 threads each, with their activity. Their machines and ids,
/// and when their agents went idle.
async fn thirteen_running_boxes(app: &Application) -> laravel::Result<(Vec<(String, u64)>, Timestamp)> {
    sign_in(app, &Person::new("lena").writes("moyn-dev/kitchen")).await;
    let now = Timestamp::from(laravel::now());
    let idle_since = now - SignedDuration::from_mins(20);
    let mut running = Vec::new();
    for number in 1..=13 {
        let (record, _) = launched_box("lena", "kitchen", number).await?;
        for minute in 0..60 {
            let at = now - SignedDuration::from_mins(60 - minute);
            usage_sample(&record.machine, record.id, at, minute).await?;
            activity_sample(&record.machine, record.id, at, minute, idle_since).await?;
        }
        running.push((record.machine, record.id));
    }
    Ok((running, idle_since))
}

/// One minute's usage sample of a Box at its `minute`: a CPU and a memory that move as a busy
/// Box's do.
async fn usage_sample(machine: &str, id: u64, at: Timestamp, minute: i64) -> laravel::Result<()> {
    let noise = mixed(id * 10_000 + minute as u64) as i64;
    let busy = 1_000_000_000 + (noise % 997) * 1_000_000;
    BoxUsageSample::insert(vec![row!(BoxUsageSample {
        machine: machine,
        box_id: Some(id),
        sampled_at: at,
        cpu_ns: minute * busy * 60,
        cpu_allowance_ns: 4_000_000_000_i64,
        memory_bytes: (3_i64 << 30) + (noise >> 8) % (512 << 20),
        memory_limit_bytes: 16_i64 << 30,
        memory_min_bytes: None::<i64>,
        memory_max_bytes: None::<i64>,
        memory_peak_bytes: None::<i64>,
        processes: Some(140),
        disk_read_bytes: None::<i64>,
        disk_write_bytes: None::<i64>,
        net_rx_bytes: None::<i64>,
        net_tx_bytes: None::<i64>,
    })])
    .await?;
    Ok(())
}

/// One minute's activity sample of a Box at its `minute`: agents that went idle at the 40th
/// minute, `idle_since`. The first sample holds the threads' activity.
async fn activity_sample(
    machine: &str,
    id: u64,
    at: Timestamp,
    minute: i64,
    idle_since: Timestamp,
) -> laravel::Result<()> {
    let with_threads = minute == 0;
    let counted = minute.min(40) * 1_000 + (mixed(id * 20_000 + minute as u64) % 997) as i64;
    let last = idle_since.to_string();
    let threads = with_threads.then(|| {
        json!({
            "ask": { "title": "Deploy the docs", "agent": "claudeAgent", "tool_calls": 212, "tool_errors": 3,
                "prompts": 9, "last_at": last,
                "last_tool": { "at": last, "name": "Bash", "failed": false,
                    "text": "cargo test --locked --test dashboard_stream an_unchanged_card -- --nocapture" } },
            "plan": { "title": "Plan the follow-up", "agent": "codex", "tool_calls": 48, "tool_errors": 0,
                "prompts": 2, "last_at": last,
                "last_tool": { "at": last, "name": "Read", "failed": false,
                    "text": "kitchen/src/http/handlers/dashboard_streams.rs" } },
            "done": { "title": "Review", "agent": "claudeAgent", "tool_calls": 17, "tool_errors": 1,
                "prompts": 1, "last_at": last, "last_tool": { "at": last, "name": "Grep", "failed": true } },
        })
        .to_string()
    });
    let prompt = format!(
        "{}Then run the stream's tests again and open the pull request.",
        "Keep the read times out of what changes a card's v, and send them in a small event of their own. ".repeat(3)
    );
    BoxActivitySample::insert(vec![row!(BoxActivitySample {
        machine: machine,
        box_id: Some(id),
        sampled_at: at,
        input_tokens: counted * 41,
        output_tokens: counted * 3,
        tool_calls: counted / 140,
        tool_errors: counted / 13_000,
        prompts: counted / 5_000,
        agents: json!({ "claude": { "input": counted * 30, "output": counted * 2 },
            "codex": { "input": counted * 11, "output": counted } })
        .to_string(),
        last_prompt_at: Some(idle_since),
        last_prompt: Some(prompt),
        last_tool_at: Some(idle_since),
        last_tool_kind: Some("Bash".to_owned()),
        last_tool: Some("cargo test --locked --test dashboard_stream".to_owned()),
        last_tool_failed: false,
        models: json!({ "claude": { "claude-opus-5-5":
            { "input": counted * 30, "output": counted * 2, "cached": counted * 90 } } })
        .to_string(),
        threads: threads,
        tools: with_threads.then(|| {
            json!({ "Bash": { "calls": 120, "errors": 2 }, "Read": { "calls": 140, "errors": 0 } }).to_string()
        }),
        errors: with_threads.then(|| "[]".to_owned()),
    })])
    .await?;
    Ok(())
}

/// The bytes the stream sends a tab with 13 running Boxes, as on a busy Kitchen (#567): every
/// card of ~27 KB, and one Box with a long thread list (a card of ~76 KB) that changes once a
/// minute. Each minute the usage samples and, a tick later, the activity samples change every
/// card, and the `t3-attention` tick reads every Box every 15 seconds. Two tabs read it at once,
/// one taking gzip and one not, and each counts the body's bytes as they came over the wire.
/// `cargo test --test dashboard_stream stream_cost -- --ignored --nocapture` prints the numbers
/// in `implementation-notes.md`; with `STREAM_COST_EVENTS=<file>` it also writes the plain
/// stream's events, one a line, for a compressor to be tried on.
#[laravel::test(app = ticking_app)]
#[ignore = "a measurement, not a check"]
async fn stream_cost(app: Application) -> laravel::Result<()> {
    let browser = sign_in(&app, &Person::new("lena").writes("moyn-dev/kitchen")).await;
    let lena = cookies_of(&browser);
    app.freeze_second();
    let (running, idle_since) = thirteen_running_boxes(&app).await?;
    let names: Vec<&str> = running.iter().map(|(machine, _)| machine.as_str()).collect();
    let (long, threads, long_threads) = ("lena-kitchen-1", 36, 140);
    let round = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let rounds = round.clone();
    let _sandcastle = process::fake()
        .with("sc ls --json *", listing(&names))
        .with("sc connect -q * -- *bash -s*", move |process: &process::Invocation| {
            let path = process.command().split_whitespace().nth(3).unwrap_or_default();
            let machine = path.rsplit('/').next().unwrap_or_default();
            let seed = machine.rsplit('-').next().and_then(|n| n.parse().ok()).unwrap_or(0);
            if machine == long {
                t3_with(seed, long_threads, 3, rounds.load(Ordering::SeqCst))
            } else {
                t3_with(seed, threads, 0, 0)
            }
        })
        .prevent_stray_processes();
    app.tick("t3-attention").await?;
    let kitchen = serve(&app).await;

    // One after the other, so that each first frame is timed alone.
    let opened = Instant::now();
    let mut plain = kitchen.stream_taking("", &lena, &[]).await;
    plain.next_named("frame", Duration::from_secs(5)).await;
    let plain_after = opened.elapsed();
    let opened = Instant::now();
    let mut gzipped = kitchen.stream("", &lena).await;
    assert!(
        gzipped.headers.contains("content-encoding: gzip"),
        "{}",
        gzipped.headers
    );
    let frame = gzipped.next_named("frame", Duration::from_secs(5)).await;
    let gzip_after = opened.elapsed();
    let cards = frame["cards"].as_array().expect("cards");
    assert_eq!(cards.len(), 13);
    let size = |machine: &str| {
        cards
            .iter()
            .find(|card| card["machine"] == machine)
            .map_or(0, |card| card.to_string().len())
    };
    let (first_gzip, first_plain) = (gzipped.wire, plain.wire);
    let minutes = 5;
    for minute in 0..minutes {
        for quarter in 0..4 {
            app.travel(15.seconds());
            let now = Timestamp::from(laravel::now());
            for (machine, id) in &running {
                match quarter {
                    0 => usage_sample(machine, *id, now, 60 + minute).await?,
                    1 => activity_sample(machine, *id, now, 60 + minute, idle_since).await?,
                    _ => {}
                }
            }
            if quarter == 2 {
                round.fetch_add(1, Ordering::SeqCst);
            }
            app.tick("t3-attention").await?;
            // Every Box's read of this tick arrives before the next tick, so each minute counts
            // its own; whatever comes after them counts in the next.
            let at = Timestamp::from(laravel::now()).to_string();
            plain.read_at(&names, &at, Duration::from_secs(10)).await;
            gzipped.read_at(&names, &at, Duration::from_secs(10)).await;
        }
    }
    let per_minute = |bytes: usize| bytes / minutes as usize;
    println!(
        "stream_cost: 13 running Boxes, a card {} bytes, the long one {} bytes; first frame after {plain_after:?} \
         plain, {gzip_after:?} gzipped (a debug build, whose dependencies are not optimized)",
        size("lena-kitchen-2"),
        size(long),
    );
    println!(
        "stream_cost: plain: first frame {first_plain} bytes, then {} bytes a minute",
        per_minute(plain.wire - first_plain)
    );
    println!(
        "stream_cost: gzip:  first frame {first_gzip} bytes, then {} bytes a minute",
        per_minute(gzipped.wire - first_gzip)
    );
    if let Ok(path) = std::env::var("STREAM_COST_EVENTS") {
        let lines: Vec<String> = plain.blocks.iter().map(|block| block.replace('\n', "\\n")).collect();
        std::fs::write(path, lines.join("\n")).expect("the events written");
    }

    Ok(())
}
