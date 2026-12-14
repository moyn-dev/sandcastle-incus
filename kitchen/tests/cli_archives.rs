//! `sc box archive show`, `session` and `download` (#302, slice 5): a deleted Box's archive, for
//! the people its pages are for.

mod support;

use app::models::Archive;
use laravel::storage::{self, FakeDisk};
use laravel::testing::prelude::*;
use serde_json::json;
use support::cli::*;

const SESSION: &str = "0b9c-session";
const LEAKED_TOKEN: &str = "ghp_0123456789abcdefghijABCDEFGHIJ0123";
const NOT_FOUND: &str = "There is no such thing, or you may not see it.";

/// A Box's sessions as it packs them: one session and its subagent, which leaked a token.
fn packed() -> Vec<u8> {
    let prompt =
        json!({"type": "user", "timestamp": "2026-12-04T10:00:00Z", "message": {"content": "Fix the archive"}});
    let subagent = json!({"type": "user", "timestamp": "2026-12-04T10:01:00Z", "message": {
        "content": format!("Deploy with {LEAKED_TOKEN}")
    }});
    let mut tar = tar::Builder::new(Vec::new());
    for (path, data) in [
        (
            format!(".claude/projects/-home-lena-kitchen/{SESSION}.jsonl"),
            format!("{prompt}\n"),
        ),
        (
            format!(".claude/projects/-home-lena-kitchen/{SESSION}/subagents/agent-1.jsonl"),
            format!("{subagent}\n"),
        ),
    ] {
        let mut header = tar::Header::new_gnu();
        header.set_size(data.len() as u64);
        header.set_mode(0o644);
        header.set_mtime(1_800_000_000);
        header.set_cksum();
        tar.append_data(&mut header, path, data.as_bytes()).unwrap();
    }

    zstd::encode_all(&tar.into_inner().unwrap()[..], 0).unwrap()
}

/// Lena's deleted Box of `moyn-dev/kitchen#7`, its archive stored.
async fn archive_of_lena(disk: &FakeDisk) -> laravel::Result<(Archive, usize)> {
    let archive = deleted_archive("lena", "kitchen", 7).await?;
    let data = packed();
    disk.put(&archive.path(), data.clone()).await?;

    Ok((archive, data.len()))
}

fn paths(archive: &Archive) -> [String; 3] {
    [
        format!("/api/cli/archives/{}", archive.id),
        format!("/api/cli/archives/{}/sessions/{SESSION}", archive.id),
        format!("/api/cli/archives/{}/download", archive.id),
    ]
}

#[laravel::test(app = simulated_app)]
async fn the_launcher_reads_the_archive_its_sessions_and_downloads_it(app: Application) -> laravel::Result<()> {
    let disk = storage::fake("local")?;
    let lena = cli_token(&app, &Person::new("lena").writes("moyn-dev/kitchen")).await;
    let (archive, size) = archive_of_lena(&disk).await?;
    let [show, session, download] = paths(&archive);

    get(&app, &lena, &show)
        .await
        .assert_ok()
        .assert_json_path("archive.id", archive.id)
        .assert_json_path("archive.machine", "lena-kitchen-7")
        .assert_json_path("archive.login", "lena")
        .assert_json_path("archive.target.label", "moyn-dev/kitchen#7")
        .assert_json_path("archive.download", true)
        .assert_json_count_at("sessions", 2)
        .assert_json_path("sessions.0.id", SESSION)
        .assert_json_path("sessions.0.subagent", false)
        .assert_json_path("sessions.1.id", "agent-1")
        .assert_json_path("sessions.1.subagent", true)
        .assert_json_missing_path("brain");

    get(&app, &lena, &session)
        .await
        .assert_ok()
        .assert_json_path("archive.id", archive.id)
        .assert_json_path("session.id", SESSION)
        .assert_json_path("clipped", false)
        .assert_json_count_at("entries", 1)
        .assert_json_path("entries.0.kind", "prompt")
        .assert_json_path("entries.0.text", "Fix the archive");

    get(
        &app,
        &lena,
        &format!("/api/cli/archives/{}/sessions/agent-1", archive.id),
    )
    .await
    .assert_ok()
    .assert_dont_see(LEAKED_TOKEN)
    .assert_json_path("entries.0.text", "Deploy with [secret]");

    get(&app, &lena, &download)
        .await
        .assert_ok()
        .assert_header("content-type", "application/zstd")
        .assert_download(&archive.file)
        .assert_header("content-length", size.to_string().as_str());

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_writer_downloads_and_a_reader_only_reads(app: Application) -> laravel::Result<()> {
    let disk = storage::fake("local")?;
    cli_token(&app, &Person::new("lena").writes("moyn-dev/kitchen")).await;
    let wanda = cli_token(&app, &Person::new("wanda").writes("moyn-dev/kitchen")).await;
    let rita = cli_token(&app, &Person::new("rita").reads("moyn-dev/kitchen")).await;
    let (archive, _) = archive_of_lena(&disk).await?;
    let [show, session, download] = paths(&archive);

    get(&app, &wanda, &show)
        .await
        .assert_ok()
        .assert_json_path("archive.download", true);
    get(&app, &wanda, &download)
        .await
        .assert_ok()
        .assert_download(&archive.file);

    get(&app, &rita, &show)
        .await
        .assert_ok()
        .assert_json_path("archive.login", "lena")
        .assert_json_path("archive.download", false);
    get(&app, &rita, &session)
        .await
        .assert_ok()
        .assert_json_path("session.id", SESSION);
    get(&app, &rita, &download)
        .await
        .assert_status(404)
        .assert_exact_json(json!({ "error": NOT_FOUND }));

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_stranger_finds_no_archive_and_nobody_finds_a_session_it_does_not_hold(
    app: Application,
) -> laravel::Result<()> {
    let disk = storage::fake("local")?;
    let lena = cli_token(&app, &Person::new("lena").writes("moyn-dev/kitchen")).await;
    let sam = cli_token(&app, &Person::new("sam").reads("moyn-dev/other")).await;
    let (archive, _) = archive_of_lena(&disk).await?;

    for path in paths(&archive) {
        get(&app, &sam, &path)
            .await
            .assert_status(404)
            .assert_exact_json(json!({ "error": NOT_FOUND }));
    }
    for path in [
        format!("/api/cli/archives/{}/sessions/no-such-session", archive.id),
        "/api/cli/archives/999999".to_owned(),
        "/api/cli/archives/999999/download".to_owned(),
    ] {
        get(&app, &lena, &path)
            .await
            .assert_status(404)
            .assert_exact_json(json!({ "error": NOT_FOUND }));
    }

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn another_persons_archive_needs_github_and_ones_own_does_not(app: Application) -> laravel::Result<()> {
    let disk = storage::fake("local")?;
    let lena = cli_token(&app, &Person::new("lena").writes("moyn-dev/kitchen")).await;
    let wanda = cli_token(&app, &Person::new("wanda").writes("moyn-dev/kitchen")).await;
    let (archive, _) = archive_of_lena(&disk).await?;
    drop_grant(&lena).await?;
    drop_grant(&wanda).await?;

    for path in paths(&archive) {
        get(&app, &wanda, &path)
            .await
            .assert_status(428)
            .assert_exact_json(json!({ "error": "github_token_needed" }));
        get(&app, &lena, &path).await.assert_ok();
    }

    Ok(())
}

/// #296: the archive's session page and `sc box archive session` remove the values the Kitchen
/// holds for the repository, whatever their shape. The download is the Box's files as they were.
#[laravel::test(app = simulated_app)]
async fn a_value_the_kitchen_holds_is_not_shown_whatever_its_shape(app: Application) -> laravel::Result<()> {
    let disk = storage::fake("local")?;
    let browser = sign_in(&app, &Person::new("lena").writes("moyn-dev/kitchen")).await;
    let lena = cli_token_approved_by(&app, &browser).await;
    let (archive, size) = archive_of_lena(&disk).await?;
    let [_, session, download] = paths(&archive);
    app::actions::repository_secrets::set(
        &app::testing::repository("moyn-dev/kitchen"),
        &app::actions::launch::SecretName::parse("PHRASE")?,
        "the archive",
        &user("lena").await?,
    )
    .await?;

    get(&app, &lena, &session)
        .await
        .assert_ok()
        .assert_dont_see("the archive")
        .assert_json_path("entries.0.text", "Fix [secret]");

    // What the Box was given is known as long as the Kitchen keeps it, also after an admin
    // removed the value.
    app::actions::repository_secrets::remove(&app::testing::repository("moyn-dev/kitchen"), "PHRASE").await?;
    get(&app, &lena, &session)
        .await
        .assert_ok()
        .assert_json_path("entries.0.text", "Fix the archive");
    app::actions::given_secrets::remember(
        &archive.machine,
        archive.launched_at,
        app::models::GivenFrom::Stored,
        &["the archive".to_owned()],
    )
    .await?;
    app::actions::given_secrets::keep_for(&archive.machine, archive.launched_at, archive.id).await?;
    app.get(format!("/archives/{}/sessions/{SESSION}", archive.id))
        .with_cookies_from(&browser)
        .await
        .assert_ok()
        .assert_dont_see("the archive")
        .assert_inertia()
        .equals("entries.0.text", "Fix [secret]");
    get(&app, &lena, &download)
        .await
        .assert_ok()
        .assert_header("content-length", size.to_string().as_str());

    Ok(())
}

/// A project directory is named for the directory the agent worked in. When that name is a value
/// the Kitchen holds, the archive's list of sessions and its session page show `[secret]` for it,
/// as a running Box's list does.
#[laravel::test(app = simulated_app)]
async fn a_session_path_named_for_a_value_the_kitchen_holds_is_shown_without_it(
    app: Application,
) -> laravel::Result<()> {
    let disk = storage::fake("local")?;
    let browser = sign_in(&app, &Person::new("lena").writes("moyn-dev/kitchen")).await;
    let lena = cli_token_approved_by(&app, &browser).await;
    let (archive, _) = archive_of_lena(&disk).await?;
    let [shown, session, _] = paths(&archive);
    app::actions::repository_secrets::set(
        &app::testing::repository("moyn-dev/kitchen"),
        &app::actions::launch::SecretName::parse("PROJECT_DIR")?,
        "-home-lena-kitchen",
        &user("lena").await?,
    )
    .await?;

    get(&app, &lena, &shown)
        .await
        .assert_ok()
        .assert_dont_see("-home-lena-kitchen")
        .assert_json_path("sessions.0.path", format!("[secret]/{SESSION}.jsonl"))
        .assert_json_path("sessions.1.path", format!("[secret]/{SESSION}/subagents/agent-1.jsonl"));
    get(&app, &lena, &session)
        .await
        .assert_ok()
        .assert_dont_see("-home-lena-kitchen")
        .assert_json_path("session.path", format!("[secret]/{SESSION}.jsonl"));
    app.get(format!("/archives/{}", archive.id))
        .with_cookies_from(&browser)
        .await
        .assert_ok()
        .assert_dont_see("-home-lena-kitchen");

    Ok(())
}

/// After an `APP_KEY` change without `APP_PREVIOUS_KEYS` the stored values cannot be read. The
/// session is then not shown at all, and `sc` gets a sentence to print.
#[laravel::test(app = simulated_app)]
async fn a_value_that_cannot_be_decrypted_fails_the_session_with_a_sentence(app: Application) -> laravel::Result<()> {
    let disk = storage::fake("local")?;
    let browser = sign_in(&app, &Person::new("lena").writes("moyn-dev/kitchen")).await;
    let lena = cli_token_approved_by(&app, &browser).await;
    let (archive, _) = archive_of_lena(&disk).await?;
    let [_, session, _] = paths(&archive);
    app::actions::repository_secrets::set(
        &app::testing::repository("moyn-dev/kitchen"),
        &app::actions::launch::SecretName::parse("PHRASE")?,
        "the archive",
        &user("lena").await?,
    )
    .await?;
    laravel::db::query!("UPDATE repository_secrets SET value = 'written-with-another-key'")
        .statement()
        .await?;

    let answer = get(&app, &lena, &session).await;
    answer.assert_status(500).assert_dont_see("Fix the archive");
    assert_eq!(answer.json(), json!({ "error": app::http::cli_json::UNDECRYPTABLE }));
    assert!(app::http::cli_json::UNDECRYPTABLE.contains("APP_PREVIOUS_KEYS"));

    Ok(())
}
