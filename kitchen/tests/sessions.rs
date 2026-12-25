//! Reading a Box's Claude Code sessions. `sc` is a stand-in script: it lists the Box for `sc ls`
//! and runs the command of `sc connect -q <box> -- <command>` with bash in a home directory of
//! its own, so the Kitchen's commands for the Box really run against real files. Every call is
//! written to a file, so a test can tell that a refusal reached no Box. Like the real `sc`, it
//! exits 1 whatever the command's own failure code was.

use std::io::Write;
use std::path::PathBuf;

use app::models::{BoxRecord, User};
use laravel::model::create;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::Value;

const SIMULATE_TOKEN: &str = "e2e-shared-secret";
const PROJECT: &str = "/sc/acme/boxes";
const BOX: &str = "bob-kitchen-7";
const SESSION: &str = "5f0c1d2e-aaaa-bbbb-cccc-0123456789ab";
const GITHUB_TOKEN: &str = "ghu_0123456789abcdefghijABCDEFGHIJ0123";
/// Values no shape rule knows: words, a value with JSON's special characters, a short one.
const PROXY_KEY: &str = "proxy/Kitchen/model/key";
const WORDS: &str = "correct horse battery staple";
const QUOTED: &str = r#"pa"ss\word/of/the/mirror"#;

const STAND_IN_SC: &str = r#"#!/bin/bash
here=$(dirname "$0")
echo "$*" >> "$here/calls"
if [ "$1" = ls ]; then cat "$here/listing.json"; exit 0; fi
[ "$1 $2 $3 $4" = "connect -q /sc/acme/boxes/bob-kitchen-7 --" ] || { echo "wrong arguments: $*" >&2; exit 2; }
[ -e "$here/silent" ] && exit 255
HOME="$here/home" bash -c "$5" || { echo "exit status $?" >&2; exit 1; }
"#;

fn stand_in() -> PathBuf {
    std::env::temp_dir().join(format!("kitchen-sessions-{}", std::process::id()))
}

fn projects() -> PathBuf {
    stand_in().join("home/.claude/projects/-home-dev-kitchen")
}

fn list_box_as(state: &str) {
    let listing = json!({ "listings": [{ "path": PROJECT, "level": "project", "entries": [
        { "name": BOX, "kind": "machine", "state": state, "privateIP": "10.0.0.5" },
    ] }] });
    std::fs::write(stand_in().join("listing.json"), listing.to_string()).unwrap();
}

/// The calls the stand-in `sc` got that reached the Box.
fn box_calls() -> usize {
    std::fs::read_to_string(stand_in().join("calls"))
        .unwrap_or_default()
        .lines()
        .filter(|call| call.starts_with("connect"))
        .count()
}

/// Writes to the end of a transcript on the Box, as Claude Code does.
fn append(path: &str, text: &str) {
    let path = stand_in().join("home/.claude/projects").join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .unwrap();
    file.write_all(text.as_bytes()).unwrap();
}

fn said(kind: &str, text: &str) -> String {
    format!(
        "{}\n",
        json!({ "type": kind, "timestamp": "2026-12-04T10:00:00.000Z", "message": { "content": text } })
    )
}

fn kitchen() -> Application {
    let dir = stand_in();
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(projects()).unwrap();
    let sc = dir.join("sc");
    std::fs::write(&sc, STAND_IN_SC).unwrap();
    std::fs::set_permissions(&sc, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    list_box_as("running");

    app::testing::configure()
        .with_envs([
            ("KITCHEN_GITHUB_ORG", "moyn-dev"),
            ("KITCHEN_SC_BIN", sc.to_str().unwrap()),
            ("KITCHEN_LAUNCH_PROJECT", PROJECT),
            ("KITCHEN_SIMULATE_GITHUB_TOKEN", SIMULATE_TOKEN),
            ("KITCHEN_PROXY_URL", "https://proxy.example.dev"),
            ("KITCHEN_PROXY_API_KEY", PROXY_KEY),
        ])
        .create()
}

/// Gives the Box's repository a secret, as its admin does on the secrets page.
async fn repository_secret(name: &str, value: &str) {
    let admin = User::factory().create().await.unwrap();
    app::actions::repository_secrets::set(
        &app::testing::repository("moyn-dev/kitchen"),
        &app::actions::launch::SecretName::parse(name).unwrap(),
        value,
        &admin,
    )
    .await
    .unwrap();
}

async fn sign_in(app: &Application, login: &str, read: &str) -> TestResponse {
    let signed_in = app
        .post("/auth/simulate")
        .form([("token", SIMULATE_TOKEN), ("login", login), ("read", read)])
        .await;
    signed_in.assert_redirect();

    signed_in
}

async fn bobs_box() -> BoxRecord {
    let bob = User::first_where(User::login.eq("bob"))
        .await
        .unwrap()
        .expect("bob signed in");

    create!(BoxRecord {
        machine: BOX,
        user_id: bob.id,
        owner: "moyn-dev",
        repo: "kitchen",
        kind: "issues",
        number: 7_u64,
        branch: "issues/7",
        launched_at: laravel::now(),
    })
    .await
    .unwrap()
}

fn session_path(from: Option<u64>) -> String {
    match from {
        Some(from) => format!("/boxes/{BOX}/sessions/{SESSION}?from={from}"),
        None => format!("/boxes/{BOX}/sessions/{SESSION}"),
    }
}

#[laravel::test(app = kitchen)]
async fn a_reader_sees_the_sessions_of_a_running_box_newest_first(app: Application) {
    let bob = sign_in(&app, "bob", "moyn-dev/kitchen").await;
    bobs_box().await;
    append("-home-dev-kitchen/old.jsonl", &said("user", "old"));
    append(&format!("-home-dev-kitchen/{SESSION}.jsonl"), &said("user", "new"));
    append(
        &format!("-home-dev-kitchen/{SESSION}/subagents/agent-a1.jsonl"),
        &said("user", "sub"),
    );
    append("-home-dev-kitchen/notes.txt", "not a session");
    let old = stand_in().join("home/.claude/projects/-home-dev-kitchen/old.jsonl");
    std::fs::File::options()
        .write(true)
        .open(old)
        .unwrap()
        .set_modified(std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000))
        .unwrap();

    app.get(format!("/boxes/{BOX}/sessions"))
        .with_cookies_from(&bob)
        .await
        .assert_ok()
        .assert_inertia()
        .component("Boxes/Sessions")
        .equals("state", "running")
        .has_count("sessions", 3)
        .equals("sessions.0.id", SESSION)
        .equals("sessions.0.subagent", false)
        .equals("sessions.1.id", "agent-a1")
        .equals("sessions.1.subagent", true)
        .equals("sessions.1.parent", SESSION)
        .equals("sessions.2.id", "old")
        .equals("sessions.2.modified", 1_700_000_000)
        .equals("error", Value::Null);
}

#[laravel::test(app = kitchen)]
async fn a_box_without_sessions_lists_none(app: Application) {
    let bob = sign_in(&app, "bob", "moyn-dev/kitchen").await;
    bobs_box().await;
    std::fs::remove_dir_all(stand_in().join("home/.claude")).unwrap();

    app.get(format!("/boxes/{BOX}/sessions"))
        .with_cookies_from(&bob)
        .await
        .assert_ok()
        .assert_inertia()
        .has_count("sessions", 0)
        .equals("error", Value::Null);
}

#[laravel::test(app = kitchen)]
async fn the_launcher_reads_the_sessions_of_their_box_without_read_access_and_nobody_else_does(app: Application) {
    let bob = sign_in(&app, "bob", "moyn-dev/other").await;
    bobs_box().await;
    append(&format!("-home-dev-kitchen/{SESSION}.jsonl"), &said("user", "mine"));
    let dave = sign_in(&app, "dave", "moyn-dev/other").await;

    app.get(format!("/boxes/{BOX}/sessions"))
        .with_cookies_from(&bob)
        .await
        .assert_ok()
        .assert_inertia()
        .component("Boxes/Sessions")
        .equals("machine", BOX)
        .etc();
    app.get(session_path(None))
        .with_cookies_from(&bob)
        .await
        .assert_ok()
        .assert_inertia()
        .component("Boxes/Session")
        .etc();

    for path in [format!("/boxes/{BOX}/sessions"), session_path(None)] {
        app.get(&path).with_cookies_from(&dave).await.assert_status(404);
    }
}

#[laravel::test(app = kitchen)]
async fn a_person_who_cannot_read_the_repository_gets_a_404_and_no_box_is_asked(app: Application) {
    sign_in(&app, "bob", "moyn-dev/kitchen").await;
    bobs_box().await;
    append(&format!("-home-dev-kitchen/{SESSION}.jsonl"), &said("user", "private"));
    let dave = sign_in(&app, "dave", "moyn-dev/other").await;

    for path in [
        format!("/boxes/{BOX}/sessions"),
        session_path(None),
        session_path(Some(0)),
    ] {
        app.get(&path)
            .with_cookies_from(&dave)
            .await
            .assert_status(404)
            .assert_dont_see("private");
    }
    app.get("/boxes/no-such-box/sessions")
        .with_cookies_from(&dave)
        .await
        .assert_status(404);
    assert_eq!(box_calls(), 0);
}

#[laravel::test(app = kitchen)]
async fn a_guest_is_sent_to_sign_in(app: Application) {
    sign_in(&app, "bob", "moyn-dev/kitchen").await;
    bobs_box().await;

    app.get(session_path(None)).await.assert_redirect();
    assert_eq!(box_calls(), 0);
}

#[laravel::test(app = kitchen)]
async fn a_stopped_box_says_why_and_is_not_read_nor_started_by_a_poll(app: Application) {
    let bob = sign_in(&app, "bob", "moyn-dev/kitchen").await;
    bobs_box().await;
    list_box_as("stopped");

    app.get(session_path(None))
        .with_cookies_from(&bob)
        .await
        .assert_ok()
        .assert_inertia()
        .component("Boxes/Session")
        .equals("state", "stopped")
        .equals("chunk", Value::Null);
    app.get(session_path(Some(0)))
        .with_cookies_from(&bob)
        .await
        .assert_ok()
        .assert_inertia()
        .equals("state", "stopped")
        .equals("chunk", Value::Null);
    app.get(format!("/boxes/{BOX}/sessions"))
        .with_cookies_from(&bob)
        .await
        .assert_inertia()
        .equals("state", "stopped");
    assert_eq!(box_calls(), 0);
}

#[laravel::test(app = kitchen)]
async fn the_transcript_grows_with_each_read_and_never_shows_a_token(app: Application) {
    let bob = sign_in(&app, "bob", "moyn-dev/kitchen").await;
    bobs_box().await;
    let file = format!("-home-dev-kitchen/{SESSION}.jsonl");
    let first = said("user", "fix issue 7");
    append(&file, &first);

    let page = app.get(session_path(None)).with_cookies_from(&bob).await;
    page.assert_ok()
        .assert_inertia()
        .component("Boxes/Session")
        .equals("session", SESSION)
        .equals("chunk.from", 0)
        .equals("chunk.to", first.len())
        .has_count("chunk.entries", 1)
        .equals("chunk.entries.0.kind", "prompt")
        .equals("chunk.entries.0.text", "fix issue 7");
    let mut at = first.len();

    // The agent is halfway through writing a record that holds a token: nothing of it shows.
    let reply = said("assistant", &format!("pushing with {GITHUB_TOKEN} from 10.0.0.5"));
    let cut = reply.find("abcdefghij").unwrap();
    append(&file, &reply[..cut]);
    let poll = app.get(session_path(Some(at as u64))).with_cookies_from(&bob).await;
    poll.assert_ok()
        .assert_dont_see("ghu_")
        .assert_inertia()
        .equals("chunk.from", at)
        .equals("chunk.to", at)
        .has_count("chunk.entries", 0);

    append(&file, &reply[cut..]);
    let poll = app.get(session_path(Some(at as u64))).with_cookies_from(&bob).await;
    poll.assert_ok()
        .assert_dont_see("ghu_")
        .assert_dont_see("abcdefghij")
        .assert_dont_see("10.0.0.5")
        .assert_inertia()
        .equals("chunk.from", at)
        .equals("chunk.to", at + reply.len())
        .has_count("chunk.entries", 1)
        .equals("chunk.entries.0.text", "pushing with [secret] from [private address]");
    at += reply.len();

    app.get(session_path(Some(at as u64)))
        .with_cookies_from(&bob)
        .await
        .assert_inertia()
        .equals("chunk.to", at)
        .has_count("chunk.entries", 0);

    // The browser's poll is a partial reload: it gets the read and nothing else.
    page.assert_inertia()
        .reload_only(&["state", "chunk", "error"])
        .await
        .has("chunk")
        .equals("state", "running")
        .missing("target")
        .missing("session");
}

#[laravel::test(app = kitchen)]
async fn a_long_transcript_opens_at_its_end_on_a_whole_record(app: Application) {
    let bob = sign_in(&app, "bob", "moyn-dev/kitchen").await;
    bobs_box().await;
    let file = format!("-home-dev-kitchen/{SESSION}.jsonl");
    let filler = said("user", &"f".repeat(1000));
    let mut size = 0;
    while size < app::actions::sessions::READ_BYTES as usize + 5000 {
        append(&file, &filler);
        size += filler.len();
    }
    let last = said("assistant", "the end");
    append(&file, &last);
    size += last.len();

    let page = app.get(session_path(None)).with_cookies_from(&bob).await;
    let page = page.assert_ok().assert_inertia();
    page.equals("chunk.from", size - app::actions::sessions::READ_BYTES as usize)
        .equals("chunk.to", size)
        .equals("chunk.passed_over", 0);
    let shown = page.prop("chunk.entries").and_then(Value::as_array).expect("entries");
    assert_eq!(shown.last().unwrap()["text"], "the end");
    assert!(
        shown
            .iter()
            .all(|entry| entry["text"] == "the end" || entry["text"].as_str().unwrap().len() == 1000),
        "the read starts on a whole record"
    );
}

#[laravel::test(app = kitchen)]
async fn a_record_too_long_for_one_read_is_passed_over(app: Application) {
    let bob = sign_in(&app, "bob", "moyn-dev/kitchen").await;
    bobs_box().await;
    let file = format!("-home-dev-kitchen/{SESSION}.jsonl");
    let huge = said("user", &"h".repeat(app::actions::sessions::READ_BYTES as usize + 10));
    append(&file, &huge);
    append(&file, &said("assistant", "after"));

    let first = app.get(session_path(Some(0))).with_cookies_from(&bob).await;
    let first = first.assert_ok().assert_inertia();
    first
        .equals("chunk.passed_over", 1)
        .equals("chunk.to", app::actions::sessions::READ_BYTES)
        .has_count("chunk.entries", 0);

    app.get(session_path(Some(app::actions::sessions::READ_BYTES)))
        .with_cookies_from(&bob)
        .await
        .assert_inertia()
        .has_count("chunk.entries", 1)
        .equals("chunk.entries.0.text", "after");
}

#[laravel::test(app = kitchen)]
async fn an_unknown_or_malformed_session_is_a_404(app: Application) {
    let bob = sign_in(&app, "bob", "moyn-dev/kitchen").await;
    bobs_box().await;

    app.get(format!("/boxes/{BOX}/sessions/no-such-session"))
        .with_cookies_from(&bob)
        .await
        .assert_status(404);
    let calls = box_calls();
    for id in ["a%27b", "..", "a*", "ghp_0123456789abcdefghijABCDEFGHIJ0123"] {
        app.get(format!("/boxes/{BOX}/sessions/{id}"))
            .with_cookies_from(&bob)
            .await
            .assert_status(404);
    }
    assert_eq!(box_calls(), calls, "a malformed id reaches no Box");
}

#[laravel::test(app = kitchen)]
async fn a_box_that_does_not_answer_is_said_and_the_page_keeps_trying(app: Application) {
    let bob = sign_in(&app, "bob", "moyn-dev/kitchen").await;
    bobs_box().await;
    std::fs::write(stand_in().join("silent"), "").unwrap();

    app.get(session_path(Some(0)))
        .with_cookies_from(&bob)
        .await
        .assert_ok()
        .assert_inertia()
        .equals("chunk", Value::Null)
        .equals("error", "The Box did not answer.");
    app.get(format!("/boxes/{BOX}/sessions"))
        .with_cookies_from(&bob)
        .await
        .assert_ok()
        .assert_inertia()
        .equals("error", "The Box did not list its sessions.");
}

#[laravel::test(app = kitchen)]
async fn a_poll_without_a_github_token_reloads_the_page_in_full(app: Application) {
    let bob = sign_in(&app, "bob", "moyn-dev/kitchen").await;
    bobs_box().await;
    append(&format!("-home-dev-kitchen/{SESSION}.jsonl"), &said("user", "hello"));
    let page = app.get(session_path(None)).with_cookies_from(&bob).await;
    let version = page.assert_ok().assert_inertia().page().version.clone();
    let calls = box_calls();
    app.travel(61.minutes());

    app.get(session_path(Some(10)))
        .with_cookies_from(&bob)
        .header("x-inertia", "true")
        .header("x-inertia-version", version)
        .await
        .assert_status(409)
        .assert_header("x-inertia-location", &session_path(None));
    app.get(session_path(Some(10)))
        .with_cookies_from(&bob)
        .await
        .assert_redirect();
    assert_eq!(box_calls(), calls, "no Box is read without a token");
}

/// #296: a repository's secret has any shape its admin typed, so the pages also remove the values
/// the Kitchen holds, whatever they look like.
#[laravel::test(app = kitchen)]
async fn a_value_the_kitchen_holds_is_not_shown_whatever_its_shape(app: Application) {
    let bob = sign_in(&app, "bob", "moyn-dev/kitchen").await;
    let record = bobs_box().await;
    repository_secret("DEPLOY_PHRASE", WORDS).await;
    repository_secret("MIRROR", QUOTED).await;
    repository_secret("LONGER", &format!("{WORDS} and more")).await;
    repository_secret("SHORT", "1").await;
    // What a Launch gave the Box is known after an admin replaced or removed it.
    app::actions::given_secrets::remember(
        BOX,
        record.created_at,
        app::models::GivenFrom::Stored,
        &["replaced since the launch".to_owned()],
    )
    .await
    .unwrap();
    let file = format!("-home-dev-kitchen/{SESSION}.jsonl");
    append(
        &file,
        &said(
            "assistant",
            &format!(
                "issue 1: I used {WORDS} and more, then {WORDS}, then {QUOTED} through {PROXY_KEY}. \
                 Before: replaced since the launch"
            ),
        ),
    );

    app.get(session_path(None))
        .with_cookies_from(&bob)
        .await
        .assert_ok()
        .assert_dont_see("horse battery")
        .assert_dont_see("of/the/mirror")
        .assert_dont_see("Kitchen/model")
        .assert_dont_see("since the launch")
        .assert_inertia()
        .has_count("chunk.entries", 1)
        .equals(
            "chunk.entries.0.text",
            "issue 1: I used [secret], then [secret], then [secret] through [secret]. Before: [secret]",
        );
}

#[laravel::test(app = kitchen)]
async fn a_session_named_for_a_value_the_kitchen_holds_is_listed_without_it(app: Application) {
    let bob = sign_in(&app, "bob", "moyn-dev/kitchen").await;
    bobs_box().await;
    repository_secret("PROJECT_DIR", "-home-dev-hushhush").await;
    append(
        &format!("-home-dev-hushhush/{SESSION}.jsonl"),
        &said("user", "fix issue 7"),
    );

    app.get(format!("/boxes/{BOX}/sessions"))
        .with_cookies_from(&bob)
        .await
        .assert_ok()
        .assert_dont_see("hushhush")
        .assert_inertia()
        .has_count("sessions", 1)
        .equals("sessions.0.path", format!("[secret]/{SESSION}.jsonl"));
}

/// Not a test: what each three-second poll of a session page pays to learn the known values
/// again, read from the database and decrypted, for `implementation-notes.md`. Run with
/// `cargo test --release --test sessions -- --ignored --nocapture what_a_poll_pays`.
#[laravel::test(app = kitchen)]
#[ignore = "a measurement, not a test"]
async fn what_a_poll_pays_to_know_the_values_again(app: Application) {
    sign_in(&app, "bob", "moyn-dev/kitchen").await;
    let record = bobs_box().await;
    let values: Vec<String> = (0..97)
        .map(|n| format!("known-value-{n:03}-with \"quotes\" and\ta tab"))
        .collect();
    for (n, value) in values.iter().enumerate().take(49) {
        repository_secret(&format!("SECRET_{n}"), value).await;
    }
    app::actions::given_secrets::remember(BOX, record.created_at, app::models::GivenFrom::Stored, &values[49..])
        .await
        .unwrap();

    for round in 0..7 {
        let started = std::time::Instant::now();
        for _ in 0..100 {
            let known = app::actions::redact::Redactor::of_box(&record).await.unwrap();
            assert_eq!(known.text(&values[96]), "[secret]");
        }
        println!(
            "round {round}: Redactor::of_box, 49 stored and 48 given values: {:?} each",
            started.elapsed() / 100
        );
    }
}

/// A reader who was let in a moment ago is not let in on that yes once the Box asked for a
/// sibling repository: its sessions are its launcher's alone from then on.
#[laravel::test(app = kitchen)]
async fn a_box_that_asked_for_siblings_shows_its_sessions_to_its_launcher_alone(app: Application) {
    let bob = sign_in(&app, "bob", "moyn-dev/kitchen").await;
    let record = bobs_box().await;
    append(&format!("-home-dev-kitchen/{SESSION}.jsonl"), &said("user", "fetched"));
    let carol = sign_in(&app, "carol", "moyn-dev/kitchen").await;
    app.get(session_path(None)).with_cookies_from(&carol).await.assert_ok();
    let asked_before = box_calls();

    let siblings = app::actions::launch::Siblings::of(&["studio"]).unwrap();
    app::actions::box_github::note_asked(&record, &siblings).await.unwrap();

    for path in [
        format!("/boxes/{BOX}/sessions"),
        session_path(None),
        session_path(Some(0)),
    ] {
        app.get(&path)
            .with_cookies_from(&carol)
            .await
            .assert_status(404)
            .assert_dont_see("fetched");
    }
    assert_eq!(box_calls(), asked_before, "the Box was not asked for anyone else");
    app.get(session_path(None)).with_cookies_from(&bob).await.assert_ok();
}

/// An X key saved on `/admin/x-key` in the transcript of the Box's agent (#613, ADR-0010). A
/// value the Kitchen knows is removed whatever its shape.
const SAVED_X_KEY: &str = "saved/x/key/of/any/shape";
/// X's own shape: a run of `A`, then escapes such as `%2B` and `%3D`.
const X_SHAPED_KEY: &str = "AAAAAAAAAAAAAAAAAAAAAInventedSessionKey%2Bfake%3D0123456789";

async fn save_x_key(key: &str) {
    let admin = User::factory().create().await.unwrap();
    let _x = laravel::http::client::fake().with("api.x.com/2/usage/tweets", 200);
    let checked = app::actions::links::key::save(&admin, &app::actions::links::XKey::parse(key).unwrap())
        .await
        .unwrap();
    assert!(checked.stores());
}

#[laravel::test(app = kitchen)]
async fn an_x_key_saved_on_its_page_is_not_shown(app: Application) {
    let bob = sign_in(&app, "bob", "moyn-dev/kitchen").await;
    bobs_box().await;
    save_x_key(SAVED_X_KEY).await;
    append(
        &format!("-home-dev-kitchen/{SESSION}.jsonl"),
        &said("assistant", &format!("curl with {SAVED_X_KEY} done")),
    );

    app.get(session_path(None))
        .with_cookies_from(&bob)
        .await
        .assert_ok()
        .assert_dont_see("of/any/shape")
        .assert_inertia()
        .equals("chunk.entries.0.text", "curl with [secret] done");
}

/// ADR-0010 decision 7: a saved X key that cannot be decrypted (`APP_KEY` changed without
/// `APP_PREVIOUS_KEYS`) does not make the session page an error, and the key in a transcript is
/// still removed by its shape.
#[laravel::test(app = kitchen)]
async fn an_unreadable_x_key_leaves_the_session_page_readable_and_the_key_redacted(app: Application) {
    let bob = sign_in(&app, "bob", "moyn-dev/kitchen").await;
    bobs_box().await;
    save_x_key(X_SHAPED_KEY).await;
    let other = laravel::crypt::Encrypter::new(
        laravel::crypt::Encrypter::generate_key(laravel::crypt::Cipher::Aes256Cbc),
        laravel::crypt::Cipher::Aes256Cbc,
    )
    .unwrap();
    let ciphertext = other.encrypt_string(X_SHAPED_KEY).unwrap();
    laravel::db::table("x_api_keys")
        .update(laravel::db::values! { bearer_token: ciphertext.as_str() })
        .await
        .unwrap();
    append(
        &format!("-home-dev-kitchen/{SESSION}.jsonl"),
        &said(
            "assistant",
            &format!("export X={X_SHAPED_KEY}; curl -H \"x: {X_SHAPED_KEY}\""),
        ),
    );

    app.get(session_path(None))
        .with_cookies_from(&bob)
        .await
        .assert_ok()
        .assert_dont_see("InventedSessionKey")
        .assert_inertia()
        .has_count("chunk.entries", 1);
}
