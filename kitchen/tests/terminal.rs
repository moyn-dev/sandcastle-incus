//! The web terminal, through a real listener and a real WebSocket. `sc` is a stand-in script:
//! it lists the Box for `sc ls` and is a small echoing shell for `sc connect`. Every call it
//! gets is written to a file, so a test can tell that a refusal started no shell.

#[allow(dead_code)]
#[path = "github_app/support.rs"]
mod github_app;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use app::actions::{github, membership};
use app::http::handlers::terminal_socket::{self, Pace};
use app::models::{BoxRecord, CliToken, GitHubInstallation, Job, JobState, Permissions, RepositorySelection, User};
use futures_util::{SinkExt, StreamExt};
use laravel::auth::social::Token;
use laravel::http::client::{self, HttpFake, Request as Asked};
use laravel::model::create;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use rustix::process::{Signal, getpid, kill_process};
use serde_json::Value;
use tokio::net::TcpStream;
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{Error, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

const SIMULATE_TOKEN: &str = "e2e-shared-secret";
const KITCHEN_URL: &str = "https://kitchen.example.dev";
const PROJECT: &str = "/sc/acme/boxes";
const BOX: &str = "bob-kitchen-7";

const STAND_IN_SC: &str = r#"#!/bin/bash
here=$(dirname "$0")
echo "$*" >> "$here/calls"
if [ "$1" = ls ]; then
  cat "$here/listing.json"
  [ -e "$here/vanish" ] && rm -- "$0"
  exit 0
fi
[ "$*" = "connect /sc/acme/boxes/bob-kitchen-7" ] || { echo "wrong arguments: $*"; exit 2; }
[ -e "$here/ignore-hup" ] && trap '' HUP
trap 'echo "winch $(stty size)"' WINCH
echo "leader $(( $(ps -o sid= -p $$) == $$ )) term $TERM size $(stty size) pid $$ key ${APP_KEY:-none} cache ${SANDCASTLE_CONNECT_CACHE:-unset}"
echo ready
# A short read timeout, so the WINCH trap runs while nothing is typed: bash defers a trap until a read ends.
# A read that times out mid-line keeps what it read in `part` (bash reads a tty byte by byte), so carry it on.
line=
while true; do
  IFS= read -r -t 0.2 part; rc=$?
  line+=$part
  [ $rc -gt 128 ] && continue
  # The pty is gone. A shell that ignores the hang-up stays, as a stuck program would.
  if [ $rc -ne 0 ]; then [ -e "$here/ignore-hup" ] || exit 0; sleep 0.1; continue; fi
  case "$line" in
    bye) exit 0 ;;
    # Leaves a program behind that ignores the hang-up and keeps writing to the pty.
    litter) ( trap '' HUP; echo "litter $BASHPID"; while :; do echo spam; sleep 0.05; done ) & ;;
    "exit "*) exit "${line#exit }" ;;
  esac
  echo "got ${line:0:40}"
  line=
done
"#;

/// Where the stand-in `sc` and its files live. Tests run one at a time, so one place serves.
fn stand_in() -> PathBuf {
    std::env::temp_dir().join(format!("kitchen-terminal-{}", std::process::id()))
}

fn list_box_as(state: &str) {
    let listing = json!({ "listings": [{ "path": PROJECT, "level": "project", "entries": [
        { "name": BOX, "kind": "machine", "state": state, "privateIP": "10.0.0.5" },
    ] }] });
    std::fs::write(stand_in().join("listing.json"), listing.to_string()).unwrap();
}

/// The calls the stand-in `sc` got that would have opened a shell.
fn shells_started() -> usize {
    std::fs::read_to_string(stand_in().join("calls"))
        .unwrap_or_default()
        .lines()
        .filter(|call| call.starts_with("connect"))
        .count()
}

fn kitchen() -> Application {
    kitchen_with(&[("KITCHEN_SIMULATE_GITHUB_TOKEN", SIMULATE_TOKEN)])
}

/// A Kitchen that asks GitHub itself, with `client::fake()` as GitHub, so a test can change
/// what GitHub answers while a terminal is open. It has no GitHub App that reads members.
fn live_kitchen() -> Application {
    kitchen_with(&[
        ("GITHUB_CLIENT_ID", "Iv23-kitchen"),
        ("GITHUB_CLIENT_SECRET", "kitchen-secret"),
    ])
}

fn kitchen_with(github: &[(&str, &str)]) -> Application {
    terminal_socket::set_pace(Pace::PRODUCTION);
    let dir = stand_in();
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let sc = dir.join("sc");
    std::fs::write(&sc, STAND_IN_SC).unwrap();
    std::fs::set_permissions(&sc, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    list_box_as("running");

    app::testing::configure()
        .with_envs([
            ("APP_URL", KITCHEN_URL),
            ("KITCHEN_GITHUB_ORG", "moyn-dev"),
            ("KITCHEN_SC_BIN", sc.to_str().unwrap()),
            ("KITCHEN_LAUNCH_PROJECT", PROJECT),
        ])
        .with_envs(github.iter().copied())
        .create()
}

/// A recheck every 100 ms, and one second of tolerance for GitHub's errors. The production values
/// are a minute and five minutes.
const QUICK: Pace = Pace {
    recheck_after: Duration::from_millis(100),
    github_tolerance: Duration::from_secs(1),
};

/// What GitHub answers about carol, to change while a test runs: each is `{"status", "body"}`.
#[derive(Clone)]
struct GitHubSays {
    repository: Arc<Mutex<Value>>,
    membership: Arc<Mutex<Value>>,
}

const CAROL: u64 = 5151;

fn can_push() -> Value {
    json!({ "status": 200, "body": { "permissions": { "pull": true, "push": true } } })
}

fn can_only_read() -> Value {
    json!({ "status": 200, "body": { "permissions": { "pull": true, "push": false } } })
}

/// The answer to carol's own token and to the Kitchen's App, which reads the account's id too.
fn active_member() -> Value {
    json!({ "status": 200, "body": { "state": "active", "role": "member", "user": { "login": "carol", "id": CAROL } } })
}

/// What GitHub answers a member's own token in an organization that enforces SAML single
/// sign-on, or that restricts OAuth apps: a `403` that is no departure.
fn behind_single_sign_on() -> Value {
    json!({ "status": 403, "body": { "message": "Resource protected by organization SAML enforcement." } })
}

fn unavailable() -> Value {
    json!({ "status": 503, "body": {} })
}

impl GitHubSays {
    /// carol is a member who can push to `moyn-dev/kitchen`.
    fn carol_writes() -> Self {
        Self {
            repository: Arc::new(Mutex::new(can_push())),
            membership: Arc::new(Mutex::new(active_member())),
        }
    }

    fn of_the_repository(&self, said: Value) {
        *self.repository.lock().unwrap() = said;
    }

    fn of_the_membership(&self, said: Value) {
        *self.membership.lock().unwrap() = said;
    }

    fn fake(&self) -> HttpFake {
        let answer = |said: &Arc<Mutex<Value>>| {
            let said = said.clone();
            move |_: &Asked| {
                let said = said.lock().unwrap().clone();
                client::response()
                    .status(said["status"].as_u64().unwrap() as u16)
                    .json(said["body"].clone())
            }
        };

        client::fake()
            .with(
                "github.com/login/oauth/access_token",
                json!({
                    "access_token": "ghu_carol",
                    "refresh_token": "ghr_carol",
                    "expires_in": 28800,
                    "token_type": "bearer",
                }),
            )
            .with(
                "api.github.com/user/memberships/orgs/moyn-dev",
                answer(&self.membership),
            )
            .with(
                "api.github.com/app/installations/77/access_tokens",
                client::response()
                    .status(201)
                    .json(json!({ "token": "ghs_reads_members", "expires_at": "2099-01-01T00:00:00Z" })),
            )
            .with(
                "api.github.com/orgs/moyn-dev/memberships/carol",
                answer(&self.membership),
            )
            .with("api.github.com/user/emails", 404)
            .with("api.github.com/user", json!({ "id": CAROL, "login": "carol" }))
            .with("api.github.com/repos/moyn-dev/kitchen", answer(&self.repository))
            .prevent_stray_requests()
    }
}

/// How often GitHub was asked about the repository.
fn asked_about_the_repository(http: &HttpFake) -> usize {
    http.sent()
        .iter()
        .filter(|request| request.url().ends_with("/repos/moyn-dev/kitchen"))
        .count()
}

/// Signs carol in through GitHub's OAuth, as a browser does.
async fn carol_signs_in(app: &Application) -> TestResponse {
    let start = app.get("/auth/github/redirect").await;
    let location = start.header("location").expect("a redirect to GitHub").to_owned();
    let state = location
        .split(['?', '&'])
        .find_map(|pair| pair.strip_prefix("state="))
        .expect("a state in the redirect");
    let callback = app
        .get(format!("/auth/github/callback?code=the-code&state={state}"))
        .with_cookies_from(&start)
        .await;
    callback.assert_redirect();

    callback
}

/// A Box for `moyn-dev/kitchen#7` that `launcher` launched.
async fn box_of(launcher: &User) -> laravel::Result<BoxRecord> {
    create!(BoxRecord {
        machine: BOX,
        user_id: launcher.id,
        owner: "moyn-dev",
        repo: "kitchen",
        kind: "issues",
        number: 7_u64,
        branch: "issues/7",
        launched_at: laravel::now(),
    })
    .await
}

/// bob's Box in a Kitchen that asks GitHub itself, where bob never signed in.
async fn bobs_box_on_the_live_kitchen() -> laravel::Result<BoxRecord> {
    let bob = create!(User::factory() { login: "bob" }).await?;

    box_of(&bob).await
}

/// The terminal still carries a line to the shell and its answer back.
async fn still_open(socket: &mut Socket, seen: &mut String, line: &str) {
    socket
        .send(Message::binary(format!("{line}\n").into_bytes()))
        .await
        .unwrap();
    until(socket, seen, &format!("got {line}")).await;
}

/// Signs `login` in with `access` (`read`, `write` or `admin`) to `repository`.
async fn sign_in_with(app: &Application, login: &str, access: &str, repository: &str) -> TestResponse {
    let signed_in = app
        .post("/auth/simulate")
        .form([("token", SIMULATE_TOKEN), ("login", login), (access, repository)])
        .await;
    signed_in.assert_redirect();

    signed_in
}

/// Someone who can read `read` and write to nothing.
async fn sign_in(app: &Application, login: &str, read: &str) -> TestResponse {
    sign_in_with(app, login, "read", read).await
}

async fn sign_in_as_bob(app: &Application) -> TestResponse {
    sign_in(app, "bob", "moyn-dev/kitchen").await
}

/// Bob's Box for `moyn-dev/kitchen#7`.
async fn bobs_box() -> laravel::Result<BoxRecord> {
    let bob = User::first_where(User::login.eq("bob")).await?.expect("bob signed in");

    box_of(&bob).await
}

/// The `Cookie` header a client sends back after the given response, as a headless client
/// builds it from the `Set-Cookie` lines.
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

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

impl Served {
    /// Asks for the terminal's socket of `machine` the way a browser on `origin` would.
    async fn ask(&self, machine: &str, origin: Option<&str>, cookies: &str) -> Result<Socket, Error> {
        self.ask_with(machine, origin, cookies, &[]).await
    }

    async fn ask_with(
        &self,
        machine: &str,
        origin: Option<&str>,
        cookies: &str,
        headers: &[(&'static str, &str)],
    ) -> Result<Socket, Error> {
        let mut request = format!("ws://127.0.0.1:{}/boxes/{machine}/terminal/socket", self.port)
            .into_client_request()
            .unwrap();
        for (name, value) in headers {
            request.headers_mut().insert(*name, value.parse().unwrap());
        }
        if let Some(origin) = origin {
            request.headers_mut().insert("origin", origin.parse().unwrap());
        }
        if !cookies.is_empty() {
            request.headers_mut().insert("cookie", cookies.parse().unwrap());
        }

        tokio_tungstenite::connect_async(request)
            .await
            .map(|(socket, _)| socket)
    }

    /// The socket, asked as a browser asks: the Kitchen compresses what it answers (#567), and the
    /// upgrade must stay one.
    async fn open(&self, cookies: &str) -> Socket {
        self.ask_with(
            BOX,
            Some(KITCHEN_URL),
            cookies,
            &[("accept-encoding", "gzip, deflate, br, zstd")],
        )
        .await
        .expect("the socket opens")
    }
}

/// The status and the text of a refusal.
fn refusal(asked: Result<Socket, Error>) -> (u16, String) {
    match asked {
        Err(Error::Http(response)) => (
            response.status().as_u16(),
            String::from_utf8_lossy(response.body().as_deref().unwrap_or_default()).into_owned(),
        ),
        Ok(_) => panic!("the socket opened"),
        Err(other) => panic!("{other:?}"),
    }
}

/// Reads what the shell prints until `needle` shows up.
async fn until(socket: &mut Socket, seen: &mut String, needle: &str) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while !seen.contains(needle) {
        match tokio::time::timeout_at(deadline, socket.next()).await {
            Ok(Some(Ok(Message::Binary(bytes)))) => seen.push_str(&String::from_utf8_lossy(&bytes)),
            Ok(Some(Ok(_))) => {}
            other => panic!(
                "waiting for {needle:?}, got {other:?}; the last output: {:?}",
                &seen[seen.len().saturating_sub(400)..]
            ),
        }
    }
}

/// How the socket ended, after any output still on the way: the close frame's code and reason.
async fn ending(socket: &mut Socket) -> Option<(u16, String)> {
    loop {
        let next = tokio::time::timeout(Duration::from_secs(10), socket.next())
            .await
            .expect("the socket ends");
        match next {
            Some(Ok(Message::Close(frame))) => {
                return frame.map(|frame| (frame.code.into(), frame.reason.to_string()));
            }
            Some(Ok(_)) => {}
            Some(Err(_)) | None => return None,
        }
    }
}

fn pid_of(seen: &str) -> u32 {
    let after = seen.split("pid ").nth(1).expect("the shell prints its pid");

    after.split_whitespace().next().unwrap().parse().unwrap()
}

/// The pid of the program the stand-in shell left behind on `litter`.
fn litter_of(seen: &str) -> u32 {
    let after = seen.split("litter ").last().expect("the program prints its pid");

    after.split_whitespace().next().unwrap().parse().unwrap()
}

fn alive(pid: u32) -> bool {
    Path::new(&format!("/proc/{pid}")).exists()
}

async fn gone_within(pid: u32, limit: Duration) {
    let began = Instant::now();
    while alive(pid) {
        assert!(began.elapsed() < limit, "the shell {pid} still runs after {limit:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[laravel::test(app = kitchen)]
async fn a_person_who_can_write_to_the_repository_gets_the_terminal_page_of_a_running_box(
    app: Application,
) -> laravel::Result<()> {
    let bob = sign_in_as_bob(&app).await;
    bobs_box().await?;
    let carol = sign_in_with(&app, "carol", "write", "moyn-dev/kitchen").await;

    app.get(format!("/boxes/{BOX}/terminal"))
        .with_cookies_from(&carol)
        .await
        .assert_ok()
        .assert_inertia()
        .component("Boxes/Terminal")
        .equals("machine", BOX)
        .equals("state", "running")
        .equals("socket", format!("/boxes/{BOX}/terminal/socket"))
        .equals("target.label", "moyn-dev/kitchen#7");

    list_box_as("stopped");
    app.get(format!("/boxes/{BOX}/terminal"))
        .with_cookies_from(&bob)
        .await
        .assert_ok()
        .assert_inertia()
        .component("Boxes/Terminal")
        .equals("state", "stopped");

    Ok(())
}

#[laravel::test(app = kitchen)]
async fn the_terminal_page_is_not_for_a_guest_or_for_someone_who_cannot_read_the_repository(
    app: Application,
) -> laravel::Result<()> {
    sign_in_as_bob(&app).await;
    bobs_box().await?;
    let dave = sign_in(&app, "dave", "moyn-dev/other").await;

    app.get(format!("/boxes/{BOX}/terminal")).await.assert_redirect_to("/");
    app.get(format!("/boxes/{BOX}/terminal"))
        .with_cookies_from(&dave)
        .await
        .assert_not_found();
    app.get("/boxes/no-such-box/terminal")
        .with_cookies_from(&dave)
        .await
        .assert_not_found();

    Ok(())
}

#[laravel::test(app = kitchen)]
async fn the_launcher_reaches_the_terminal_of_their_box_without_read_access_and_nobody_else_does(
    app: Application,
) -> laravel::Result<()> {
    let bob = sign_in(&app, "bob", "moyn-dev/other").await;
    bobs_box().await?;
    let dave = sign_in(&app, "dave", "moyn-dev/other").await;
    let kitchen = serve(&app).await;

    app.get(format!("/boxes/{BOX}/terminal"))
        .with_cookies_from(&bob)
        .await
        .assert_ok()
        .assert_inertia()
        .component("Boxes/Terminal")
        .equals("machine", BOX)
        .etc();
    let mut socket = kitchen.open(&cookies_of(&bob)).await;
    until(&mut socket, &mut String::new(), "pid ").await;

    app.get(format!("/boxes/{BOX}/terminal"))
        .with_cookies_from(&dave)
        .await
        .assert_not_found();
    let refused = refusal(kitchen.ask(BOX, Some(KITCHEN_URL), &cookies_of(&dave)).await);
    assert_eq!(refused, (404, "No such Box.\n".to_owned()));

    Ok(())
}

#[laravel::test(app = kitchen)]
async fn a_person_who_only_reads_the_repository_gets_no_terminal_and_those_who_write_do(
    app: Application,
) -> laravel::Result<()> {
    sign_in_as_bob(&app).await;
    bobs_box().await?;
    let erin = sign_in(&app, "erin", "moyn-dev/kitchen").await;
    let kitchen = serve(&app).await;

    app.get(format!("/boxes/{BOX}/terminal"))
        .with_cookies_from(&erin)
        .await
        .assert_not_found();
    let refused = refusal(kitchen.ask(BOX, Some(KITCHEN_URL), &cookies_of(&erin)).await);
    assert_eq!(refused, (404, "No such Box.\n".to_owned()));
    assert_eq!(shells_started(), 0);

    for (login, access) in [("carol", "write"), ("frank", "admin")] {
        let person = sign_in_with(&app, login, access, "moyn-dev/kitchen").await;
        app.get(format!("/boxes/{BOX}/terminal"))
            .with_cookies_from(&person)
            .await
            .assert_ok();
        let mut socket = kitchen.open(&cookies_of(&person)).await;
        until(&mut socket, &mut String::new(), "pid ").await;
    }
    assert_eq!(shells_started(), 2);

    Ok(())
}

#[laravel::test(app = kitchen)]
async fn a_socket_that_is_refused_starts_no_shell(app: Application) -> laravel::Result<()> {
    let bob = cookies_of(&sign_in_as_bob(&app).await);
    bobs_box().await?;
    let dave = cookies_of(&sign_in(&app, "dave", "moyn-dev/other").await);
    let kitchen = serve(&app).await;

    let guest = refusal(kitchen.ask(BOX, Some(KITCHEN_URL), "").await);
    assert_eq!(guest, (403, "Sign in first.\n".to_owned()));

    for origin in [
        Some("https://evil.example"),
        Some("https://kitchen.example.dev.evil.example"),
        None,
    ] {
        let foreign = refusal(kitchen.ask(BOX, origin, &bob).await);
        assert_eq!(
            foreign,
            (403, "Only from the Kitchen's own pages.\n".to_owned()),
            "{origin:?}"
        );
    }

    let cannot_read = refusal(kitchen.ask(BOX, Some(KITCHEN_URL), &dave).await);
    assert_eq!(cannot_read, (404, "No such Box.\n".to_owned()));
    let no_such_box = refusal(kitchen.ask("no-such-box", Some(KITCHEN_URL), &bob).await);
    assert_eq!(no_such_box, (404, "No such Box.\n".to_owned()));

    list_box_as("stopped");
    let stopped = refusal(kitchen.ask(BOX, Some(KITCHEN_URL), &bob).await);
    assert_eq!(stopped, (409, "The Box is not running.\n".to_owned()));

    assert_eq!(shells_started(), 0);

    Ok(())
}

#[laravel::test(app = kitchen)]
async fn a_socket_is_refused_without_a_github_token_or_without_an_upgrade(app: Application) -> laravel::Result<()> {
    let bob = sign_in_as_bob(&app).await;
    let record = bobs_box().await?;
    let user = User::find(record.user_id).await?.expect("bob");

    // Signed in, but the session holds no GitHub token, as after a launch took it.
    app.get(format!("/boxes/{BOX}/terminal/socket"))
        .acting_as(&user)
        .header("origin", KITCHEN_URL)
        .await
        .assert_status(401)
        .assert_see("reload the terminal page");

    app.get(format!("/boxes/{BOX}/terminal/socket"))
        .with_cookies_from(&bob)
        .header("origin", KITCHEN_URL)
        .await
        .assert_status(400)
        .assert_see("A WebSocket, version 13.");

    assert_eq!(shells_started(), 0);

    Ok(())
}

#[laravel::test(app = kitchen)]
async fn bytes_go_both_ways_and_a_resize_reaches_the_shell(app: Application) -> laravel::Result<()> {
    let bob = cookies_of(&sign_in_as_bob(&app).await);
    bobs_box().await?;
    let kitchen = serve(&app).await;

    let mut socket = kitchen.open(&bob).await;
    let mut seen = String::new();
    until(&mut socket, &mut seen, "ready").await;
    // The shell leads its session on a pty of 24 by 80, and the Kitchen's key stays behind.
    assert!(seen.contains("leader 1 term xterm-256color size 24 80"), "{seen}");
    assert!(seen.contains("key none"), "{seen}");
    // The Kitchen has no Auth App login, so its `sc` does not try the connect cache.
    assert!(seen.contains("cache 0"), "{seen}");

    for ignored in [
        r#"{"cols": 0, "rows": 5}"#,
        r#"{"cols": 1001, "rows": 5}"#,
        r#"{"cols": true, "rows": 5}"#,
        "not json",
    ] {
        socket.send(Message::text(ignored)).await.unwrap();
    }
    socket
        .send(Message::text(r#"{"cols": 100, "rows": 40}"#))
        .await
        .unwrap();
    until(&mut socket, &mut seen, "winch 40 100").await;
    assert!(!seen.contains("winch 5"), "{seen}");

    socket.send(Message::binary(&b"hello\n"[..])).await.unwrap();
    until(&mut socket, &mut seen, "got hello").await;

    Ok(())
}

#[laravel::test(app = kitchen)]
async fn a_long_paste_reaches_the_shell_while_its_echo_comes_back(app: Application) -> laravel::Result<()> {
    let bob = cookies_of(&sign_in_as_bob(&app).await);
    bobs_box().await?;
    let kitchen = serve(&app).await;
    let mut socket = kitchen.open(&bob).await;
    let mut seen = String::new();
    until(&mut socket, &mut seen, "ready").await;

    // Far more than a pty holds in either direction.
    let mut paste = format!("{}\n", "x".repeat(500)).repeat(400);
    paste.push_str("the-last-line\n");
    socket.send(Message::binary(paste.into_bytes())).await.unwrap();

    until(&mut socket, &mut seen, "got the-last-line").await;

    Ok(())
}

#[laravel::test(app = kitchen)]
async fn the_shell_is_hung_up_when_the_browser_leaves(app: Application) -> laravel::Result<()> {
    let bob = cookies_of(&sign_in_as_bob(&app).await);
    bobs_box().await?;
    let kitchen = serve(&app).await;

    let mut closing = kitchen.open(&bob).await;
    let mut seen = String::new();
    until(&mut closing, &mut seen, "ready").await;
    closing.close(None).await.unwrap();
    gone_within(pid_of(&seen), Duration::from_secs(2)).await;

    // A tab that is gone without a goodbye: the connection just ends.
    let mut dropped = kitchen.open(&bob).await;
    let mut seen = String::new();
    until(&mut dropped, &mut seen, "ready").await;
    drop(dropped);
    gone_within(pid_of(&seen), Duration::from_secs(2)).await;

    Ok(())
}

#[laravel::test(app = kitchen)]
async fn a_shell_that_ignores_the_hang_up_is_killed(app: Application) -> laravel::Result<()> {
    let bob = cookies_of(&sign_in_as_bob(&app).await);
    bobs_box().await?;
    std::fs::write(stand_in().join("ignore-hup"), "").unwrap();
    let kitchen = serve(&app).await;

    let mut socket = kitchen.open(&bob).await;
    let mut seen = String::new();
    until(&mut socket, &mut seen, "ready").await;
    let pid = pid_of(&seen);
    socket.close(None).await.unwrap();

    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(alive(pid), "the shell went before SIGKILL, so it did not ignore SIGHUP");
    gone_within(pid, Duration::from_secs(3)).await;

    Ok(())
}

#[laravel::test(app = kitchen)]
async fn the_socket_closes_with_the_status_of_a_shell_that_exits(app: Application) -> laravel::Result<()> {
    let bob = cookies_of(&sign_in_as_bob(&app).await);
    bobs_box().await?;
    let kitchen = serve(&app).await;

    let mut socket = kitchen.open(&bob).await;
    let mut seen = String::new();
    until(&mut socket, &mut seen, "ready").await;
    socket.send(Message::binary(&b"bye\n"[..])).await.unwrap();
    assert_eq!(ending(&mut socket).await, Some((1000, "exit 0".to_owned())));

    let mut socket = kitchen.open(&bob).await;
    let mut seen = String::new();
    until(&mut socket, &mut seen, "ready").await;
    socket.send(Message::binary(&b"exit 3\n"[..])).await.unwrap();
    assert_eq!(ending(&mut socket).await, Some((1000, "exit 3".to_owned())));

    Ok(())
}

#[laravel::test(app = kitchen)]
async fn a_program_the_shell_left_behind_does_not_keep_the_terminal_or_outlive_it(
    app: Application,
) -> laravel::Result<()> {
    let bob = cookies_of(&sign_in_as_bob(&app).await);
    bobs_box().await?;
    let kitchen = serve(&app).await;

    // The shell exits while the program still writes: the socket closes all the same.
    let mut socket = kitchen.open(&bob).await;
    let mut seen = String::new();
    until(&mut socket, &mut seen, "ready").await;
    socket.send(Message::binary(&b"litter\n"[..])).await.unwrap();
    until(&mut socket, &mut seen, "spam").await;
    let left_behind = litter_of(&seen);
    socket.send(Message::binary(&b"bye\n"[..])).await.unwrap();
    assert_eq!(ending(&mut socket).await, Some((1000, "exit 0".to_owned())));
    gone_within(left_behind, Duration::from_secs(4)).await;

    // The browser leaves: the shell goes on the hang-up, the program on the kill after it.
    let mut socket = kitchen.open(&bob).await;
    let mut seen = String::new();
    until(&mut socket, &mut seen, "ready").await;
    socket.send(Message::binary(&b"litter\n"[..])).await.unwrap();
    until(&mut socket, &mut seen, "spam").await;
    let left_behind = litter_of(&seen);
    drop(socket);
    gone_within(left_behind, Duration::from_secs(4)).await;

    Ok(())
}

#[laravel::test(app = kitchen)]
async fn a_shell_that_is_stopped_with_the_kitchen_ends_as_a_restart(app: Application) -> laravel::Result<()> {
    let bob = cookies_of(&sign_in_as_bob(&app).await);
    bobs_box().await?;
    let kitchen = serve(&app).await;
    let mut socket = kitchen.open(&bob).await;
    let mut seen = String::new();
    until(&mut socket, &mut seen, "ready").await;

    // systemd signals every process of the unit at once, the shell included.
    let shell = rustix::process::Pid::from_raw(pid_of(&seen).cast_signed()).unwrap();
    kill_process(shell, Signal::KILL).unwrap();
    kill_process(getpid(), Signal::TERM).unwrap();

    assert_eq!(
        ending(&mut socket).await,
        Some((1001, "The Kitchen is restarting".to_owned()))
    );

    Ok(())
}

#[laravel::test(app = kitchen)]
async fn a_shell_that_does_not_start_closes_the_socket_with_1011(app: Application) -> laravel::Result<()> {
    let bob = cookies_of(&sign_in_as_bob(&app).await);
    bobs_box().await?;
    // `sc` lists the Box as running, then is gone when the shell is to start.
    std::fs::write(stand_in().join("vanish"), "").unwrap();
    let kitchen = serve(&app).await;

    let mut socket = kitchen.open(&bob).await;

    assert_eq!(
        ending(&mut socket).await,
        Some((1011, "The shell did not start".to_owned()))
    );

    Ok(())
}

#[laravel::test(app = kitchen)]
async fn a_message_over_the_limit_ends_the_socket_and_the_shell(app: Application) -> laravel::Result<()> {
    let bob = cookies_of(&sign_in_as_bob(&app).await);
    bobs_box().await?;
    let kitchen = serve(&app).await;
    let mut socket = kitchen.open(&bob).await;
    let mut seen = String::new();
    until(&mut socket, &mut seen, "ready").await;

    let _ = socket.send(Message::binary(vec![b'x'; (1 << 20) + 1])).await;

    assert_eq!(ending(&mut socket).await.map(|(code, _)| code), Some(1002));
    gone_within(pid_of(&seen), Duration::from_secs(3)).await;

    Ok(())
}

#[laravel::test(app = kitchen)]
async fn open_terminals_end_cleanly_when_the_kitchen_is_told_to_stop(app: Application) -> laravel::Result<()> {
    let bob = cookies_of(&sign_in_as_bob(&app).await);
    bobs_box().await?;
    let kitchen = serve(&app).await;
    let mut socket = kitchen.open(&bob).await;
    let mut seen = String::new();
    until(&mut socket, &mut seen, "ready").await;

    // What systemd sends the web unit on a deploy. The server and the terminal both listen for
    // it, so the signal does not end this test process.
    kill_process(getpid(), Signal::TERM).unwrap();

    assert_eq!(
        ending(&mut socket).await,
        Some((1001, "The Kitchen is restarting".to_owned()))
    );
    gone_within(pid_of(&seen), Duration::from_secs(3)).await;
    let stopped = tokio::time::timeout(Duration::from_secs(10), kitchen.server).await;
    assert!(
        matches!(stopped, Ok(Ok(Ok(())))),
        "the server stops once the terminal is gone: {stopped:?}"
    );

    Ok(())
}

/// The bug of #324: the socket asked `BoxPolicy::reach` once, at the upgrade, and never again.
#[laravel::test(app = live_kitchen)]
async fn a_terminal_closes_when_its_person_loses_write_access(app: Application) -> laravel::Result<()> {
    let says = GitHubSays::carol_writes();
    let _http = says.fake();
    bobs_box_on_the_live_kitchen().await?;
    let carol = cookies_of(&carol_signs_in(&app).await);
    let kitchen = serve(&app).await;
    terminal_socket::set_pace(QUICK);
    let mut socket = kitchen.open(&carol).await;
    let mut seen = String::new();
    until(&mut socket, &mut seen, "ready").await;

    says.of_the_repository(can_only_read());

    assert_eq!(
        ending(&mut socket).await,
        Some((
            4403,
            "You can no longer write to this Box's repository on GitHub.".to_owned()
        ))
    );
    gone_within(pid_of(&seen), Duration::from_secs(3)).await;
    let refused = refusal(kitchen.ask(BOX, Some(KITCHEN_URL), &carol).await);
    assert_eq!(refused, (404, "No such Box.\n".to_owned()));

    Ok(())
}

#[laravel::test(app = live_kitchen)]
async fn a_person_who_keeps_access_is_not_interrupted_across_rechecks(app: Application) -> laravel::Result<()> {
    let says = GitHubSays::carol_writes();
    let http = says.fake();
    bobs_box_on_the_live_kitchen().await?;
    let carol = cookies_of(&carol_signs_in(&app).await);
    let kitchen = serve(&app).await;
    terminal_socket::set_pace(QUICK);
    let mut socket = kitchen.open(&carol).await;
    let mut seen = String::new();
    until(&mut socket, &mut seen, "ready").await;
    let pid = pid_of(&seen);

    let at_the_upgrade = asked_about_the_repository(&http);
    for line in ["one", "two", "three", "four"] {
        tokio::time::sleep(QUICK.recheck_after * 3).await;
        still_open(&mut socket, &mut seen, line).await;
    }

    let rechecks = asked_about_the_repository(&http) - at_the_upgrade;
    assert!(rechecks >= 5, "GitHub was asked again {rechecks} times");
    assert!(alive(pid), "the same shell still runs");
    assert_eq!(shells_started(), 1);

    Ok(())
}

#[laravel::test(app = live_kitchen)]
async fn a_github_error_keeps_the_terminal_open_until_the_tolerance_is_over(app: Application) -> laravel::Result<()> {
    let says = GitHubSays::carol_writes();
    let http = says.fake();
    bobs_box_on_the_live_kitchen().await?;
    let carol = cookies_of(&carol_signs_in(&app).await);
    let kitchen = serve(&app).await;
    terminal_socket::set_pace(QUICK);
    let mut socket = kitchen.open(&carol).await;
    let mut seen = String::new();
    until(&mut socket, &mut seen, "ready").await;

    // Errors for less than the tolerance, then an answer: the terminal never notices.
    says.of_the_repository(unavailable());
    let before = asked_about_the_repository(&http);
    tokio::time::sleep(QUICK.recheck_after * 3).await;
    assert!(
        asked_about_the_repository(&http) > before,
        "GitHub was asked and failed"
    );
    still_open(&mut socket, &mut seen, "through the errors").await;
    says.of_the_repository(can_push());
    tokio::time::sleep(QUICK.github_tolerance * 2).await;
    still_open(&mut socket, &mut seen, "after the errors").await;

    // Errors that last: the terminal closes once the tolerance is over, counted from the last yes.
    says.of_the_repository(unavailable());
    let failing_since = Instant::now();
    assert_eq!(
        ending(&mut socket).await,
        Some((
            4503,
            "GitHub could not confirm that you still reach this Box.".to_owned()
        ))
    );
    let closed_after = failing_since.elapsed();
    assert!(
        closed_after >= QUICK.github_tolerance - QUICK.recheck_after,
        "closed {closed_after:?} after the first error"
    );
    assert!(
        closed_after < QUICK.github_tolerance + Duration::from_secs(2),
        "closed {closed_after:?} after the first error"
    );
    gone_within(pid_of(&seen), Duration::from_secs(3)).await;

    Ok(())
}

#[laravel::test(app = live_kitchen)]
async fn a_token_that_github_rejects_counts_as_an_error_and_then_closes_the_terminal(
    app: Application,
) -> laravel::Result<()> {
    let says = GitHubSays::carol_writes();
    let _http = says.fake();
    bobs_box_on_the_live_kitchen().await?;
    let carol = cookies_of(&carol_signs_in(&app).await);
    let kitchen = serve(&app).await;
    terminal_socket::set_pace(QUICK);
    let mut socket = kitchen.open(&carol).await;
    let mut seen = String::new();
    until(&mut socket, &mut seen, "ready").await;

    says.of_the_repository(json!({ "status": 401, "body": { "message": "Bad credentials" } }));
    tokio::time::sleep(QUICK.recheck_after * 2).await;
    still_open(&mut socket, &mut seen, "not at once").await;

    assert_eq!(
        ending(&mut socket).await,
        Some((
            4503,
            "GitHub could not confirm that you still reach this Box.".to_owned()
        ))
    );

    Ok(())
}

/// The token expires after eight hours. Nothing renews it for the socket, so it then counts as
/// an error. A sign-in of the same person in any browser brings a new one, and the terminal
/// takes it.
#[laravel::test(app = kitchen)]
async fn a_token_that_expired_closes_the_terminal_unless_the_person_signed_in_again(
    app: Application,
) -> laravel::Result<()> {
    sign_in_as_bob(&app).await;
    bobs_box().await?;
    let carol = cookies_of(&sign_in_with(&app, "carol", "write", "moyn-dev/kitchen").await);
    let kitchen = serve(&app).await;
    terminal_socket::set_pace(QUICK);
    let mut renewed = kitchen.open(&carol).await;
    let mut seen = String::new();
    until(&mut renewed, &mut seen, "ready").await;

    app.travel(7.hours());
    sign_in_with(&app, "carol", "write", "moyn-dev/kitchen").await;
    app.travel(2.hours());
    tokio::time::sleep(QUICK.github_tolerance * 2).await;
    still_open(&mut renewed, &mut seen, "nine hours on").await;

    app.travel(7.hours());
    assert_eq!(
        ending(&mut renewed).await,
        Some((
            4503,
            "GitHub could not confirm that you still reach this Box.".to_owned()
        ))
    );

    Ok(())
}

/// Simulated GitHub answers from the token. So a person who signs in again with less access is
/// how an e2e takes write access away, and the open terminal hears of it through the new token.
#[laravel::test(app = kitchen)]
async fn a_terminal_asks_with_the_token_of_the_persons_newest_sign_in(app: Application) -> laravel::Result<()> {
    sign_in_as_bob(&app).await;
    bobs_box().await?;
    let carol = cookies_of(&sign_in_with(&app, "carol", "write", "moyn-dev/kitchen").await);
    let kitchen = serve(&app).await;
    terminal_socket::set_pace(QUICK);
    let mut socket = kitchen.open(&carol).await;
    until(&mut socket, &mut String::new(), "ready").await;

    sign_in(&app, "carol", "moyn-dev/kitchen").await;

    assert_eq!(
        ending(&mut socket).await,
        Some((
            4403,
            "You can no longer write to this Box's repository on GitHub.".to_owned()
        ))
    );

    Ok(())
}

#[laravel::test(app = kitchen)]
async fn the_launcher_who_left_the_organization_loses_the_terminal(app: Application) -> laravel::Result<()> {
    let bob = cookies_of(&sign_in_as_bob(&app).await);
    bobs_box().await?;
    let kitchen = serve(&app).await;
    terminal_socket::set_pace(QUICK);
    let mut socket = kitchen.open(&bob).await;
    let mut seen = String::new();
    until(&mut socket, &mut seen, "ready").await;

    github::set_simulated_member("bob", false).await?;
    // The membership answer of the sign-in is trusted for five minutes (`actions::membership`).
    tokio::time::sleep(QUICK.recheck_after * 3).await;
    still_open(&mut socket, &mut seen, "within the bound").await;
    app.travel(6.minutes());

    assert_eq!(
        ending(&mut socket).await,
        Some((
            4403,
            "You are no longer a member of the organization on GitHub.".to_owned()
        ))
    );
    gone_within(pid_of(&seen), Duration::from_secs(3)).await;

    Ok(())
}

/// A Kitchen without a GitHub App that reads members asks with the person's own token.
#[laravel::test(app = live_kitchen)]
async fn a_person_who_left_the_organization_loses_the_terminal_where_only_their_token_can_ask(
    app: Application,
) -> laravel::Result<()> {
    let says = GitHubSays::carol_writes();
    let _http = says.fake();
    bobs_box_on_the_live_kitchen().await?;
    let carol = cookies_of(&carol_signs_in(&app).await);
    let kitchen = serve(&app).await;
    terminal_socket::set_pace(QUICK);
    let mut socket = kitchen.open(&carol).await;
    until(&mut socket, &mut String::new(), "ready").await;

    says.of_the_membership(json!({ "status": 404, "body": { "message": "Not Found" } }));
    app.travel(6.minutes());

    assert_eq!(
        ending(&mut socket).await,
        Some((
            4403,
            "You are no longer a member of the organization on GitHub.".to_owned()
        ))
    );

    Ok(())
}

/// The door asks what the recheck asks, and a person found to have left is cut off. Without
/// both, a reload after the close gives the launcher a new shell until the next recheck.
#[laravel::test(app = kitchen)]
async fn a_launcher_who_left_the_organization_gets_no_new_terminal_after_the_close(
    app: Application,
) -> laravel::Result<()> {
    let signed_in = sign_in_as_bob(&app).await;
    let bob = cookies_of(&signed_in);
    let record = bobs_box().await?;
    create!(CliToken {
        user_id: record.user_id,
        name: "sc on bob's laptop",
        token_hash: "a-hash",
        created_at: laravel::now(),
    })
    .await?;
    let kitchen = serve(&app).await;
    terminal_socket::set_pace(QUICK);
    let mut socket = kitchen.open(&bob).await;
    until(&mut socket, &mut String::new(), "ready").await;

    github::set_simulated_member("bob", false).await?;
    app.travel(6.minutes());
    assert_eq!(ending(&mut socket).await.map(|(code, _)| code), Some(4403));

    let refused = refusal(kitchen.ask(BOX, Some(KITCHEN_URL), &bob).await);
    assert_eq!(refused, (404, "No such Box.\n".to_owned()));
    assert_eq!(shells_started(), 1, "the reload started no second shell");
    app.get(format!("/boxes/{BOX}/terminal"))
        .with_cookies_from(&signed_in)
        .await
        .assert_not_found();
    app.assert_database_count("cli_tokens", 0).await;

    Ok(())
}

/// Someone who left the organization and can still push, as an outside collaborator.
#[laravel::test(app = live_kitchen)]
async fn a_writer_who_left_the_organization_gets_no_new_terminal_after_the_close(
    app: Application,
) -> laravel::Result<()> {
    let says = GitHubSays::carol_writes();
    let _http = says.fake();
    bobs_box_on_the_live_kitchen().await?;
    let carol = cookies_of(&carol_signs_in(&app).await);
    let kitchen = serve(&app).await;
    terminal_socket::set_pace(QUICK);
    let mut socket = kitchen.open(&carol).await;
    until(&mut socket, &mut String::new(), "ready").await;

    says.of_the_membership(json!({ "status": 404, "body": { "message": "Not Found" } }));
    app.travel(6.minutes());
    assert_eq!(ending(&mut socket).await.map(|(code, _)| code), Some(4403));

    let refused = refusal(kitchen.ask(BOX, Some(KITCHEN_URL), &carol).await);
    assert_eq!(refused, (404, "No such Box.\n".to_owned()));
    assert_eq!(shells_started(), 1, "the reload started no second shell");

    Ok(())
}

/// Every way onto a Box asks about the membership, also where no terminal was open to notice.
#[laravel::test(app = kitchen)]
async fn a_launcher_who_left_the_organization_is_refused_at_the_terminal_and_the_pairing(
    app: Application,
) -> laravel::Result<()> {
    let bob = sign_in_as_bob(&app).await;
    bobs_box().await?;
    let kitchen = serve(&app).await;

    github::set_simulated_member("bob", false).await?;
    // The membership answer of the sign-in is trusted for five minutes (`actions::membership`).
    app.get(format!("/boxes/{BOX}/terminal"))
        .with_cookies_from(&bob)
        .await
        .assert_ok();
    app.travel(6.minutes());

    let refused = refusal(kitchen.ask(BOX, Some(KITCHEN_URL), &cookies_of(&bob)).await);
    assert_eq!(refused, (404, "No such Box.\n".to_owned()));
    assert_eq!(shells_started(), 0);
    for path in ["terminal", "pairing"] {
        app.get(format!("/boxes/{BOX}/{path}"))
            .with_cookies_from(&bob)
            .await
            .assert_not_found();
    }
    app.post(format!("/boxes/{BOX}/pairing"))
        .with_cookies_from(&bob)
        .await
        .assert_not_found();

    Ok(())
}

fn kitchen_with_sessions_in_the_database() -> Application {
    kitchen_with(&[
        ("KITCHEN_SIMULATE_GITHUB_TOKEN", SIMULATE_TOKEN),
        ("SESSION_DRIVER", "database"),
    ])
}

/// A deployed Kitchen keeps its sessions in the database, where the cut-off ends them.
#[laravel::test(app = kitchen_with_sessions_in_the_database)]
async fn a_person_who_left_the_organization_is_signed_out_when_the_terminal_closes(
    app: Application,
) -> laravel::Result<()> {
    let signed_in = sign_in_as_bob(&app).await;
    bobs_box().await?;
    let kitchen = serve(&app).await;
    terminal_socket::set_pace(QUICK);
    let mut socket = kitchen.open(&cookies_of(&signed_in)).await;
    until(&mut socket, &mut String::new(), "ready").await;

    github::set_simulated_member("bob", false).await?;
    app.travel(6.minutes());
    assert_eq!(ending(&mut socket).await.map(|(code, _)| code), Some(4403));

    app.get("/jobs")
        .with_cookies_from(&signed_in)
        .await
        .assert_redirect_to("/");

    Ok(())
}

/// The door itself cuts a person off who left, where no terminal was open to notice.
#[laravel::test(app = kitchen_with_sessions_in_the_database)]
async fn a_person_who_left_the_organization_is_signed_out_at_the_door(app: Application) -> laravel::Result<()> {
    let bob = sign_in_as_bob(&app).await;
    bobs_box().await?;

    github::set_simulated_member("bob", false).await?;
    app.travel(6.minutes());
    app.get(format!("/boxes/{BOX}/pairing"))
        .with_cookies_from(&bob)
        .await
        .assert_not_found();

    app.get("/jobs").with_cookies_from(&bob).await.assert_redirect_to("/");

    Ok(())
}

/// The Kitchen's App, installed on the organization with leave to read its members.
async fn app_on_the_organization() -> laravel::Result<()> {
    github_app::stored_app().await?;
    create!(GitHubInstallation {
        installation_id: 77_u64,
        account: "moyn-dev",
        repository_selection: RepositorySelection::All,
        permissions: (Permissions(serde_json::from_value(github_app::granted()).unwrap())),
        suspended: false,
    })
    .await?;

    Ok(())
}

/// carol's own Box, in a Kitchen whose App asks GitHub about her membership.
async fn carols_box_where_the_app_asks(app: &Application) -> laravel::Result<String> {
    app_on_the_organization().await?;
    let carol = cookies_of(&carol_signs_in(app).await);
    let user = User::first_where(User::login.eq("carol"))
        .await?
        .expect("carol signed in");
    box_of(&user).await?;

    Ok(carol)
}

/// The membership has a stored last yes, so an outage is measured against the ceiling of
/// `actions::membership` (24 hours), as for `sc`, and not against the terminal's five minutes.
#[laravel::test(app = live_kitchen)]
async fn a_github_outage_keeps_a_members_terminal_open_and_lets_them_in_inside_the_ceiling(
    app: Application,
) -> laravel::Result<()> {
    let says = GitHubSays::carol_writes();
    let _http = says.fake();
    let carol = carols_box_where_the_app_asks(&app).await?;
    let kitchen = serve(&app).await;
    terminal_socket::set_pace(QUICK);
    let mut socket = kitchen.open(&carol).await;
    let mut seen = String::new();
    until(&mut socket, &mut seen, "ready").await;

    says.of_the_membership(unavailable());
    app.travel(6.minutes());
    tokio::time::sleep(QUICK.github_tolerance * 2).await;
    still_open(&mut socket, &mut seen, "past the terminal's tolerance").await;

    // The door answers as the open terminal does, also in the minute after a failed ask, in
    // which GitHub is not asked again.
    for _ in 0..2 {
        let mut second = kitchen.open(&carol).await;
        until(&mut second, &mut String::new(), "ready").await;
    }

    Ok(())
}

#[laravel::test(app = live_kitchen)]
async fn a_github_outage_past_the_ceiling_closes_the_terminal_at_the_next_recheck(
    app: Application,
) -> laravel::Result<()> {
    let says = GitHubSays::carol_writes();
    let _http = says.fake();
    let carol = carols_box_where_the_app_asks(&app).await?;
    let kitchen = serve(&app).await;
    // A tolerance the test would not sit through: the close below does not wait for it.
    terminal_socket::set_pace(Pace {
        recheck_after: Duration::from_millis(100),
        github_tolerance: Duration::from_secs(60),
    });
    let mut socket = kitchen.open(&carol).await;
    until(&mut socket, &mut String::new(), "ready").await;

    says.of_the_membership(unavailable());
    app.travel(25.hours());

    assert_eq!(
        ending(&mut socket).await,
        Some((
            4503,
            "GitHub could not confirm that you still reach this Box.".to_owned()
        ))
    );

    Ok(())
}

/// A no to the person's own token is no proof that they left, so it ends the way onto the Box
/// and nothing else: `membership::standing` revokes nothing on that path either.
#[laravel::test(app = live_kitchen)]
async fn a_no_to_the_persons_own_token_closes_the_terminal_and_revokes_nothing(
    app: Application,
) -> laravel::Result<()> {
    let says = GitHubSays::carol_writes();
    let _http = says.fake();
    bobs_box_on_the_live_kitchen().await?;
    let signed_in = carol_signs_in(&app).await;
    let carol = cookies_of(&signed_in);
    let user = User::first_where(User::login.eq("carol"))
        .await?
        .expect("carol signed in");
    create!(CliToken {
        user_id: user.id,
        name: "sc on carol's laptop",
        token_hash: "a-hash",
        created_at: laravel::now(),
    })
    .await?;
    let kitchen = serve(&app).await;
    terminal_socket::set_pace(QUICK);
    let mut socket = kitchen.open(&carol).await;
    until(&mut socket, &mut String::new(), "ready").await;

    says.of_the_membership(behind_single_sign_on());
    app.travel(6.minutes());
    assert_eq!(
        ending(&mut socket).await,
        Some((
            4403,
            "You are no longer a member of the organization on GitHub.".to_owned()
        ))
    );
    let refused = refusal(kitchen.ask(BOX, Some(KITCHEN_URL), &carol).await);
    assert_eq!(refused, (404, "No such Box.\n".to_owned()));

    app.assert_database_count("cli_tokens", 1).await;
    assert!(
        github::newest_token(&user, &an_expired_token()).is_ok(),
        "the token copy in memory is kept"
    );

    // The same sign-in gets in again when GitHub says yes again.
    says.of_the_membership(active_member());
    let mut again = kitchen.open(&carol).await;
    until(&mut again, &mut String::new(), "ready").await;

    Ok(())
}

/// carol's own Box, in a Kitchen without an App that reads members: only her own token can ask
/// about her membership, and the repository is not asked about for the launcher.
async fn carols_box_where_only_her_token_asks(app: &Application) -> laravel::Result<TestResponse> {
    let signed_in = carol_signs_in(app).await;
    let user = User::first_where(User::login.eq("carol"))
        .await?
        .expect("carol signed in");
    box_of(&user).await?;

    Ok(signed_in)
}

/// What GitHub answers a token whose grant the person revoked.
fn bad_credentials() -> Value {
    json!({ "status": 401, "body": { "message": "Bad credentials" } })
}

/// A person can make their own token fail: they revoke the Kitchen's grant on GitHub. That is
/// not "GitHub could not be asked", so the last yes does not count for the ceiling.
#[laravel::test(app = live_kitchen)]
async fn a_launcher_whose_own_token_github_rejects_gets_no_new_terminal_inside_the_ceiling(
    app: Application,
) -> laravel::Result<()> {
    let says = GitHubSays::carol_writes();
    let _http = says.fake();
    let signed_in = carols_box_where_only_her_token_asks(&app).await?;
    let kitchen = serve(&app).await;

    says.of_the_membership(bad_credentials());
    app.travel(6.minutes());

    let page = app
        .get(format!("/boxes/{BOX}/terminal"))
        .with_cookies_from(&signed_in)
        .await;
    assert!(
        page.error()
            .is_some_and(|error| error.is::<github::GitHubTokenNeeded>()),
        "the page sends her through GitHub, and answered {}",
        page.status()
    );
    let (status, _) = refusal(kitchen.ask(BOX, Some(KITCHEN_URL), &cookies_of(&signed_in)).await);
    assert_eq!(status, 401);
    assert_eq!(shells_started(), 0);

    Ok(())
}

#[laravel::test(app = live_kitchen)]
async fn a_launcher_whose_own_token_github_rejects_loses_the_open_terminal_after_the_tolerance(
    app: Application,
) -> laravel::Result<()> {
    let says = GitHubSays::carol_writes();
    let _http = says.fake();
    let carol = cookies_of(&carols_box_where_only_her_token_asks(&app).await?);
    let kitchen = serve(&app).await;
    terminal_socket::set_pace(QUICK);
    let mut socket = kitchen.open(&carol).await;
    let mut seen = String::new();
    until(&mut socket, &mut seen, "ready").await;

    says.of_the_membership(bad_credentials());
    app.travel(6.minutes());
    tokio::time::sleep(QUICK.recheck_after * 2).await;
    still_open(&mut socket, &mut seen, "not at once").await;

    assert_eq!(
        ending(&mut socket).await,
        Some((
            4503,
            "GitHub could not confirm that you still reach this Box.".to_owned()
        ))
    );

    Ok(())
}

/// A token past its expiry, which `newest_token` hands back only when nothing newer is kept.
fn an_expired_token() -> Token {
    Token {
        access: "ghu_old".to_owned(),
        refresh: None,
        expires_at: Some(laravel::time::Timestamp::from(laravel::now()) - 1.minute()),
        scopes: Vec::new(),
    }
}

#[laravel::test(app = kitchen)]
async fn the_copy_of_a_persons_token_in_memory_goes_when_they_sign_out_or_are_cut_off(
    app: Application,
) -> laravel::Result<()> {
    // A login of this test alone: the copies are the process's, and other tests sign bob in.
    let signed_in = sign_in(&app, "nora", "moyn-dev/kitchen").await;
    let nora = User::first_where(User::login.eq("nora"))
        .await?
        .expect("nora signed in");
    assert!(github::newest_token(&nora, &an_expired_token()).is_ok());

    app.post("/sign-out")
        .with_cookies_from(&signed_in)
        .await
        .assert_redirect_to("/");
    assert!(github::newest_token(&nora, &an_expired_token()).is_err());

    sign_in(&app, "nora", "moyn-dev/kitchen").await;
    assert!(github::newest_token(&nora, &an_expired_token()).is_ok());
    membership::cut_off(&nora).await?;
    assert!(github::newest_token(&nora, &an_expired_token()).is_err());

    Ok(())
}

/// The framework's 30 second request timeout and the 30 second ping: a quiet socket lives
/// past both. Run it with `cargo test --test terminal -- --ignored`.
#[laravel::test(app = kitchen)]
#[ignore = "takes 35 s"]
async fn a_quiet_socket_gets_a_ping_and_outlives_the_request_timeout(app: Application) -> laravel::Result<()> {
    let bob = cookies_of(&sign_in_as_bob(&app).await);
    bobs_box().await?;
    let kitchen = serve(&app).await;
    let mut socket = kitchen.open(&bob).await;
    let mut seen = String::new();
    until(&mut socket, &mut seen, "ready").await;

    let began = Instant::now();
    let pinged = loop {
        let next = tokio::time::timeout(Duration::from_secs(40), socket.next())
            .await
            .expect("a frame within 40 s");
        match next {
            Some(Ok(Message::Ping(_))) => break began.elapsed(),
            Some(Ok(_)) => {}
            other => panic!("{other:?}"),
        }
    };
    assert!(pinged >= Duration::from_secs(29), "{pinged:?}");

    socket.send(Message::binary(&b"still here\n"[..])).await.unwrap();
    until(&mut socket, &mut seen, "got still here").await;

    Ok(())
}

/// A shell on the Box reads its token, which reaches what its launcher may use in the sibling
/// repositories. Someone who administers the Box's own repository may read none of them.
#[laravel::test(app = kitchen)]
async fn a_box_that_asked_for_siblings_gives_its_terminal_to_its_launcher_alone(
    app: Application,
) -> laravel::Result<()> {
    let bob = sign_in_as_bob(&app).await;
    let record = bobs_box().await?;
    let carol = sign_in_with(&app, "carol", "admin", "moyn-dev/kitchen").await;
    let kitchen = serve(&app).await;
    app.get(format!("/boxes/{BOX}/terminal"))
        .with_cookies_from(&carol)
        .await
        .assert_ok();

    let siblings = app::actions::launch::Siblings::of(&["studio"]).unwrap();
    app::actions::box_github::note_asked(&record, &siblings).await?;

    app.get(format!("/boxes/{BOX}/terminal"))
        .with_cookies_from(&carol)
        .await
        .assert_not_found();
    let refused = refusal(kitchen.ask(BOX, Some(KITCHEN_URL), &cookies_of(&carol)).await);
    assert_eq!(refused, (404, "No such Box.\n".to_owned()));
    assert_eq!(shells_started(), 0);

    app.get(format!("/boxes/{BOX}/terminal"))
        .with_cookies_from(&bob)
        .await
        .assert_ok();
    let mut socket = kitchen.open(&cookies_of(&bob)).await;
    until(&mut socket, &mut String::new(), "pid ").await;

    Ok(())
}

/// A Box's audience is fixed when the Box is made. A shared Box whose repository begins to ask
/// for sibling repositories is not made its launcher's alone under a writer's open terminal:
/// the Launch is refused, so nothing about the Box changes and the terminal goes on.
#[laravel::test(app = kitchen)]
async fn a_launch_that_asks_a_shared_box_for_siblings_is_refused_and_a_writers_terminal_stays(
    app: Application,
) -> laravel::Result<()> {
    let bob = app
        .post("/auth/simulate")
        .form([
            ("token", SIMULATE_TOKEN),
            ("login", "bob"),
            ("write", "moyn-dev/kitchen,moyn-dev/studio"),
            ("issues", "moyn-dev/kitchen#7"),
            ("kitchen_setup", "[github]\nrepositories = [\"studio\"]\n"),
        ])
        .await;
    bob.assert_redirect();
    bobs_box().await?;
    let carol = cookies_of(&sign_in_with(&app, "carol", "write", "moyn-dev/kitchen").await);
    let kitchen = serve(&app).await;
    terminal_socket::set_pace(QUICK);
    let mut socket = kitchen.open(&carol).await;
    let mut seen = String::new();
    until(&mut socket, &mut seen, "ready").await;
    let pid = pid_of(&seen);

    app.post("/moyn-dev/kitchen/issues/7").with_cookies_from(&bob).await;

    let job = Job::query().first().await?.expect("the Launch's job");
    assert_eq!(job.state, JobState::Failed);
    let failure = job.failure.clone().unwrap_or_default();
    assert!(
        failure.contains("this Box was made without one") && failure.contains("Delete the Box and launch again"),
        "{failure}"
    );
    assert!(job.audience().admits_others());
    let record = BoxRecord::first_where(BoxRecord::machine.eq(BOX))
        .await?
        .expect("the Box");
    assert_eq!(record.github_siblings, None);
    assert!(record.audience().admits_others());
    assert_eq!(
        app::actions::github::simulated_reach(&"moyn-dev/kitchen".parse()?).await?,
        Some(Vec::new())
    );

    for line in ["one", "two", "three"] {
        tokio::time::sleep(QUICK.recheck_after * 3).await;
        still_open(&mut socket, &mut seen, line).await;
    }
    assert!(alive(pid), "the same shell still runs");
    assert_eq!(shells_started(), 1, "the Launch reached no Box");
    // The door still lets a writer in, as before the Launch.
    let mut second = kitchen.open(&carol).await;
    until(&mut second, &mut String::new(), "ready").await;

    Ok(())
}
