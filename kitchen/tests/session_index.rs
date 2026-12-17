//! The session index (#436): every agent's sessions of an archive, read once per tar, with their
//! prompts redacted before they are stored, and a person's rating kept when it is read again.

mod support;

use app::actions::agent_sessions::index;
use app::models::{Agent, AgentSession, AgentSessionPrompt, Archive};
use laravel::model::update;
use laravel::storage;
use laravel::testing::prelude::*;
use support::cli::*;
use support::sessions::*;

const SECRET: &str = "T3SECRETVALUE42";

fn lena() -> Person {
    Person::new("lena").writes("moyn-dev/kitchen")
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

async fn sessions_of(archive: &Archive) -> laravel::Result<Vec<AgentSession>> {
    AgentSession::query()
        .filter(AgentSession::archive_id.eq(archive.id))
        .order_by(AgentSession::session_key.asc())
        .get()
        .await
}

async fn prompts_of(session: &AgentSession) -> laravel::Result<Vec<String>> {
    Ok(AgentSessionPrompt::query()
        .filter(AgentSessionPrompt::agent_session_id.eq(session.id))
        .order_by(AgentSessionPrompt::ordinal.asc())
        .get()
        .await?
        .into_iter()
        .map(|prompt| prompt.text)
        .collect())
}

#[laravel::test(app = simulated_app)]
async fn every_agents_sessions_are_indexed_once_with_their_prompts_redacted(app: Application) -> laravel::Result<()> {
    sign_in(&app, &lena()).await;
    repository_secret("API_KEY", SECRET).await;
    let disk = storage::fake("local")?;
    let mut archive = deleted_archive("lena", "kitchen", 7).await?;
    keep(&disk, &mut archive, &every_agent().await).await?;

    assert_eq!(index::run(10).await?, 1);

    let sessions = sessions_of(&archive).await?;
    let keys: Vec<(Agent, &str, Option<&str>)> = sessions
        .iter()
        .map(|session| {
            (
                session.agent,
                session.session_key.as_str(),
                session.parent_key.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        keys,
        [
            (Agent::Codex, "01a2805a-60b2-7480-a974-0625b714b290", None),
            (Agent::Claude, "agent-a1", Some("s-1")),
            (Agent::Claude, "s-1", None),
            (Agent::T3, "thr-a", None),
            (Agent::T3, "thr-sub", Some("thr-a")),
        ]
    );
    let claude = &sessions[2];
    assert_eq!(claude.title.as_deref(), Some("Fix the archive page"));
    assert_eq!((claude.prompts, claude.tool_calls, claude.tool_errors), (2, 4, 1));
    assert_eq!(claude.cost_usd, Some(0.42));
    assert!(claude.pull_opened);
    assert_eq!(claude.member, CLAUDE_PATH);
    assert_eq!(claude.box_id, archive.box_id);
    assert_eq!((claude.owner.as_str(), claude.target_number), ("moyn-dev", Some(7)));
    let codex = &sessions[0];
    assert_eq!(codex.model_names(), ["gpt-5.5"]);
    assert!(codex.pushed_branch);
    let t3 = &sessions[3];
    assert_eq!(t3.tool_errors, 1);
    let prompts = prompts_of(t3).await?;
    assert_eq!(prompts, ["Review the diff with [secret] in mind"]);
    assert!(
        AgentSessionPrompt::query()
            .get()
            .await?
            .iter()
            .all(|prompt| !prompt.text.contains(SECRET))
    );

    assert_eq!(index::run(10).await?, 0, "an archive is read once per tar");

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_new_tar_is_read_again_and_keeps_what_a_person_wrote(app: Application) -> laravel::Result<()> {
    sign_in(&app, &lena()).await;
    let disk = storage::fake("local")?;
    let mut archive = deleted_archive("lena", "kitchen", 7).await?;
    keep(
        &disk,
        &mut archive,
        &tar_of(&[(CLAUDE_PATH, CLAUDE.as_bytes().to_vec())]),
    )
    .await?;
    index::run(10).await?;
    let mut session = sessions_of(&archive).await?.remove(0);
    update!(session {
        rating: Some(4_i64),
        notes: Some("Good work".to_owned()),
    })
    .await?;

    let longer = format!(
        "{CLAUDE}{}\n",
        r#"{"type":"user","timestamp":"2026-12-16T10:03:00.000Z","message":{"content":"One more thing."}}"#
    );
    keep(
        &disk,
        &mut archive,
        &tar_of(&[
            (CLAUDE_PATH, longer.into_bytes()),
            (CODEX_PATH, CODEX.as_bytes().to_vec()),
        ]),
    )
    .await?;
    assert_eq!(index::run(10).await?, 1);

    let sessions = sessions_of(&archive).await?;
    assert_eq!(sessions.len(), 2);
    let again = sessions
        .iter()
        .find(|row| row.agent == Agent::Claude)
        .expect("the session");
    assert_eq!(again.id, session.id);
    assert_eq!(again.prompts, 3);
    assert_eq!(again.duration_seconds, 180);
    assert_eq!((again.rating, again.notes.as_deref()), (Some(4), Some("Good work")));
    assert_eq!(prompts_of(again).await?.len(), 3);

    keep(&disk, &mut archive, &tar_of(&[(CODEX_PATH, CODEX.as_bytes().to_vec())])).await?;
    index::run(10).await?;
    assert_eq!(
        sessions_of(&archive).await?.len(),
        1,
        "a session no longer in the tar goes"
    );
    assert_eq!(AgentSessionPrompt::query().count().await?, 2);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn an_archive_that_cannot_be_read_holds_up_no_other(app: Application) -> laravel::Result<()> {
    sign_in(&app, &lena()).await;
    let disk = storage::fake("local")?;
    let broken = deleted_archive("lena", "kitchen", 7).await?;
    disk.put(&broken.path(), b"not zstd".to_vec()).await?;
    let mut good = deleted_archive("lena", "kitchen", 9).await?;
    keep(&disk, &mut good, &tar_of(&[(CODEX_PATH, CODEX.as_bytes().to_vec())])).await?;

    assert_eq!(index::run(10).await?, 2);

    assert_eq!(sessions_of(&broken).await?.len(), 0);
    assert_eq!(sessions_of(&good).await?.len(), 1);
    assert_eq!(index::run(10).await?, 0);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn the_operators_command_indexes_every_archive_that_is_behind(app: Application) -> laravel::Result<()> {
    sign_in(&app, &lena()).await;
    let disk = storage::fake("local")?;
    for number in 1..=12 {
        let mut archive = deleted_archive("lena", "kitchen", number).await?;
        keep(&disk, &mut archive, &tar_of(&[(CODEX_PATH, CODEX.as_bytes().to_vec())])).await?;
    }

    app.command("sessions:index").await.assert_successful();

    assert_eq!(AgentSession::query().count().await?, 12);
    assert_eq!(index::behind_count().await?, 0);
    app.command("sessions:index --again").await.assert_successful();
    assert_eq!(
        AgentSession::query().count().await?,
        12,
        "reading again keeps one row per session"
    );

    Ok(())
}

/// T3's database is the Box's, and its values may be of any type: a NULL title or a number
/// where text is expected is read as well as it can be, a row that names no thread is passed
/// over, and the archive's other sessions are indexed as ever.
#[laravel::test(app = simulated_app)]
async fn a_t3_database_with_odd_values_is_read_as_well_as_it_can_be(app: Application) -> laravel::Result<()> {
    sign_in(&app, &lena()).await;
    let disk = storage::fake("local")?;
    let t3 = t3_database_from(
        "CREATE TABLE orchestration_v2_projection_threads (thread_id TEXT, title TEXT, payload_json TEXT);
         INSERT INTO orchestration_v2_projection_threads VALUES ('thr-null', NULL, NULL), (NULL, 'no id', '{}');
         CREATE TABLE orchestration_v2_projection_turn_items (turn_item_id TEXT, thread_id TEXT, ordinal INTEGER, type TEXT, status TEXT, updated_at TEXT, payload_json TEXT);
         INSERT INTO orchestration_v2_projection_turn_items VALUES
          ('i1', 'thr-null', 1, 'user_message', 3, '2026-12-16T19:00:00.000Z', '{\"createdBy\":\"user\",\"text\":\"Odd but readable\"}'),
          ('i2', NULL, 2, 'user_message', 'completed', '2026-12-16T19:00:01.000Z', '{}'),
          ('i3', 'thr-null', 3, NULL, NULL, NULL, x'00ff');",
    )
    .await;
    let mut archive = deleted_archive("lena", "kitchen", 7).await?;
    keep(
        &disk,
        &mut archive,
        &tar_of(&[(CLAUDE_PATH, CLAUDE.as_bytes().to_vec()), (T3_PATH, t3)]),
    )
    .await?;

    assert_eq!(index::run(10).await?, 1);

    let sessions = sessions_of(&archive).await?;
    let keys: Vec<(Agent, &str)> = sessions
        .iter()
        .map(|session| (session.agent, session.session_key.as_str()))
        .collect();
    assert_eq!(keys, [(Agent::Claude, "s-1"), (Agent::T3, "thr-null")]);
    assert_eq!(prompts_of(&sessions[1]).await?, ["Odd but readable"]);
    assert_eq!(index::due(10).await?.len(), 0);

    Ok(())
}
