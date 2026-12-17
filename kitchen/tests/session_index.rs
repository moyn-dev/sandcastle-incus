//! The session index (#436): every agent's sessions of an archive, read once per tar, with their
//! prompts redacted before they are stored, and a person's rating kept when it is read again.

mod support;

use app::actions::agent_sessions::index;
use app::actions::given_secrets;
use app::models::{Agent, AgentSession, AgentSessionPrompt, Archive, GivenFrom};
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
    let kept = sessions_of(&archive).await?;
    assert_eq!(kept.len(), 2, "a session no longer in the tar keeps its row");
    let gone = kept
        .iter()
        .find(|kept| kept.id == session.id)
        .expect("the rated session");
    assert_eq!((gone.rating, gone.prompts), (Some(4), 3));
    assert_eq!(prompts_of(gone).await?.len(), 3);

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

/// An archive the index cannot read stays due, with the error on its row, and is tried again
/// later, a bounded number of times; meanwhile it holds up no other archive.
#[laravel::test(app = simulated_app)]
async fn an_archive_that_cannot_be_read_is_tried_again_later_a_few_times(app: Application) -> laravel::Result<()> {
    sign_in(&app, &lena()).await;
    let disk = storage::fake("local")?;
    let missing = deleted_archive("lena", "kitchen", 7).await?;
    let mut fine = deleted_archive("lena", "kitchen", 9).await?;
    keep(&disk, &mut fine, &every_agent().await).await?;

    assert_eq!(index::run(1).await?, 1);
    let failed = Archive::find(missing.id).await?.expect("the archive");
    assert!(failed.index_error.is_some(), "the error is on the row");
    assert_eq!(failed.index_attempts, 1);
    assert_eq!(index::behind_count().await?, 2, "it is still behind");
    assert_eq!(
        index::due(10)
            .await?
            .iter()
            .map(|archive| archive.id)
            .collect::<Vec<_>>(),
        [fine.id],
        "it waits before it is tried again"
    );
    index::run(10).await?;
    assert_eq!(sessions_of(&fine).await?.len(), 5);

    app.travel(10.minutes());
    assert_eq!(index::due(10).await?.len(), 1, "it is due again");
    let mut back = Archive::find(missing.id).await?.expect("the archive");
    keep(&disk, &mut back, &every_agent().await).await?;
    index::run(10).await?;
    let read = Archive::find(missing.id).await?.expect("the archive");
    assert_eq!((read.index_error.as_deref(), read.index_attempts), (None, 0));
    assert_eq!(sessions_of(&read).await?.len(), 5);

    let mut broken = deleted_archive("lena", "kitchen", 11).await?;
    update!(broken {
        file: "nowhere.tar.zst"
    })
    .await?;
    for _ in 0..10 {
        index::run(10).await?;
        app.travel(24.hours());
    }
    let given_up = Archive::find(broken.id).await?.expect("the archive");
    assert!(given_up.index_error.is_some());
    assert_eq!(index::behind_count().await?, 0, "after a few tries it is no longer due");

    Ok(())
}

/// T3's database that cannot be read costs the archive T3's sessions alone, and what was indexed
/// of T3 before stays.
#[laravel::test(app = simulated_app)]
async fn a_part_that_cannot_be_read_does_not_cost_the_other_agents_sessions(app: Application) -> laravel::Result<()> {
    sign_in(&app, &lena()).await;
    let disk = storage::fake("local")?;
    let mut archive = deleted_archive("lena", "kitchen", 7).await?;
    keep(&disk, &mut archive, &every_agent().await).await?;
    index::run(10).await?;
    assert_eq!(sessions_of(&archive).await?.len(), 5);

    keep(
        &disk,
        &mut archive,
        &tar_of(&[
            (CLAUDE_PATH, CLAUDE.as_bytes().to_vec()),
            (CODEX_PATH, CODEX.as_bytes().to_vec()),
            (T3_PATH, b"this is no database".to_vec()),
        ]),
    )
    .await?;
    index::run(10).await?;

    let agents: Vec<Agent> = sessions_of(&archive)
        .await?
        .iter()
        .map(|session| session.agent)
        .collect();
    assert_eq!(
        agents,
        [Agent::Codex, Agent::Claude, Agent::Claude, Agent::T3, Agent::T3]
    );
    let read = Archive::find(archive.id).await?.expect("the archive");
    assert!(read.index_error.as_deref().is_some_and(|error| error.contains("T3")));

    Ok(())
}

/// Two Claude Code sessions with the same file name in two project directories are both indexed.
#[laravel::test(app = simulated_app)]
async fn two_sessions_with_one_name_in_two_projects_are_both_indexed(app: Application) -> laravel::Result<()> {
    sign_in(&app, &lena()).await;
    let disk = storage::fake("local")?;
    let mut archive = deleted_archive("lena", "kitchen", 7).await?;
    keep(
        &disk,
        &mut archive,
        &tar_of(&[
            (CLAUDE_PATH, CLAUDE.as_bytes().to_vec()),
            (SUBAGENT_PATH, SUBAGENT.as_bytes().to_vec()),
            (
                ".claude/projects/-home-lena-other/s-1.jsonl",
                CLAUDE.as_bytes().to_vec(),
            ),
            (
                ".claude/projects/-home-lena-other/s-1/subagents/agent-a1.jsonl",
                SUBAGENT.as_bytes().to_vec(),
            ),
        ]),
    )
    .await?;

    index::run(10).await?;

    let read = Archive::find(archive.id).await?.expect("the archive");
    assert_eq!(read.index_error, None);
    let sessions = sessions_of(&archive).await?;
    assert_eq!(sessions.len(), 4);
    for child in sessions.iter().filter(|session| session.parent_key.is_some()) {
        let parent = sessions
            .iter()
            .find(|session| Some(&session.session_key) == child.parent_key.as_ref())
            .expect("the subagent's parent");
        assert!(
            child.member.starts_with(parent.member.trim_end_matches(".jsonl")),
            "{} is a subagent of {}",
            child.member,
            parent.member
        );
    }

    Ok(())
}

fn claude_prompts(prompts: &[&str]) -> Vec<u8> {
    let lines: String = prompts
        .iter()
        .map(|prompt| {
            let line = serde_json::json!({"type": "user", "timestamp": "2026-12-16T09:00:00Z", "message": {"content": prompt}});
            format!("{line}\n")
        })
        .collect();
    tar_of(&[(CLAUDE_PATH, lines.into_bytes())])
}

async fn stale(archive: &Archive) -> laravel::Result<i64> {
    Ok(Archive::find(archive.id).await?.expect("the archive").redaction_stale)
}

/// A secret stored after the index read an archive whose file can no longer be read: the
/// archive is marked, and the index redacts the prompts where they are stored and clears the mark.
#[laravel::test(app = simulated_app)]
async fn a_marked_archive_whose_file_cannot_be_read_is_redacted_where_it_is_stored(
    app: Application,
) -> laravel::Result<()> {
    sign_in(&app, &lena()).await;
    let disk = storage::fake("local")?;
    let mut archive = deleted_archive("lena", "kitchen", 7).await?;
    keep(&disk, &mut archive, &claude_prompts(&[&format!("Use {SECRET} now")])).await?;
    index::run(10).await?;
    disk.put(&archive.path(), b"not a tar".to_vec()).await?;

    repository_secret("API_KEY", SECRET).await;
    assert!(
        stale(&archive).await? > 0,
        "a stored secret marks the repository's archives"
    );
    index::run(10).await?;

    let session = &sessions_of(&archive).await?[0];
    assert_eq!(prompts_of(session).await?, ["Use [secret] now"]);
    assert_eq!(stale(&archive).await?, 0);

    Ok(())
}

/// A session the new file no longer has keeps its row, and is redacted again with the rest.
#[laravel::test(app = simulated_app)]
async fn a_session_no_longer_in_the_file_is_redacted_again_too(app: Application) -> laravel::Result<()> {
    sign_in(&app, &lena()).await;
    let disk = storage::fake("local")?;
    let mut archive = deleted_archive("lena", "kitchen", 7).await?;
    keep(&disk, &mut archive, &claude_prompts(&[&format!("Use {SECRET} now")])).await?;
    index::run(10).await?;
    let gone = sessions_of(&archive).await?.remove(0);
    let codex = tar_of(&[(CODEX_PATH, CODEX.as_bytes().to_vec())]);
    keep(&disk, &mut archive, &codex).await?;

    repository_secret("API_KEY", SECRET).await;
    index::run(10).await?;

    assert_eq!(sessions_of(&archive).await?.len(), 2);
    assert_eq!(prompts_of(&gone).await?, ["Use [secret] now"]);
    assert_eq!(stale(&archive).await?, 0);

    Ok(())
}

/// What a Launch gives a Box marks its capture, and what the Box was given becoming its
/// archive's marks the archive. A Launch that gives nothing new marks nothing.
#[laravel::test(app = simulated_app)]
async fn values_given_to_a_box_mark_its_capture_and_its_archive(app: Application) -> laravel::Result<()> {
    sign_in(&app, &lena()).await;
    let mut capture = deleted_archive("lena", "kitchen", 7).await?;
    update!(capture {
        deleted_at: None::<laravel::time::Timestamp>
    })
    .await?;
    let other = deleted_archive("lena", "kitchen", 8).await?;
    let since = laravel::time::Timestamp::from(laravel::now()) - 1.hours();
    let given = vec!["given-value-0123456789".to_owned()];

    given_secrets::remember(&capture.machine, since, GivenFrom::OnePassword, &given).await?;
    assert_eq!(stale(&capture).await?, 1);
    given_secrets::remember(&capture.machine, since, GivenFrom::OnePassword, &given).await?;
    assert_eq!(stale(&capture).await?, 1, "nothing new, no mark");
    assert_eq!(stale(&other).await?, 0);

    given_secrets::keep_for(&capture.machine, since, other.id).await?;
    assert_eq!(stale(&other).await?, 1);

    Ok(())
}

/// A marked archive whose redactor cannot be built (a value its Box was given cannot be
/// decrypted) waits like any archive that cannot be read, takes at most half a batch, and the
/// operator's command still ends with every other archive indexed.
#[laravel::test(app = simulated_app)]
async fn a_marked_archive_that_cannot_be_redacted_holds_up_no_other(app: Application) -> laravel::Result<()> {
    sign_in(&app, &lena()).await;
    let disk = storage::fake("local")?;
    let mut marked = deleted_archive("lena", "kitchen", 1).await?;
    keep(&disk, &mut marked, &claude_prompts(&["Hello"])).await?;
    index::run(10).await?;
    let since = laravel::time::Timestamp::from(laravel::now()) - 1.hours();
    given_secrets::remember(
        &marked.machine,
        since,
        GivenFrom::OnePassword,
        &["given-value-0123456789".to_owned()],
    )
    .await?;
    given_secrets::keep_for(&marked.machine, since, marked.id).await?;
    laravel::db::query!("UPDATE given_secrets SET value = 'written with another key'")
        .update()
        .await?;
    assert!(stale(&marked).await? > 0);
    for number in 2..=13 {
        let mut archive = deleted_archive("lena", "kitchen", number).await?;
        keep(&disk, &mut archive, &tar_of(&[(CODEX_PATH, CODEX.as_bytes().to_vec())])).await?;
    }

    let ended = tokio::time::timeout(std::time::Duration::from_secs(60), app.command("sessions:index")).await;
    ended.expect("the command ends").assert_successful();

    assert_eq!(AgentSession::query().count().await?, 13);
    assert!(stale(&marked).await? > 0, "its prompts stay out of the search");
    assert_eq!(index::behind_count().await?, 1);
    assert!(index::due(10).await?.is_empty(), "it waits to be tried again");

    Ok(())
}

/// Marked archives fill at most half a batch while others are due, and what the others leave.
#[laravel::test(app = simulated_app)]
async fn marked_archives_take_at_most_half_a_batch(app: Application) -> laravel::Result<()> {
    sign_in(&app, &lena()).await;
    let mut ids = Vec::new();
    for number in 1..=8 {
        let archive = deleted_archive("lena", "kitchen", number).await?;
        ids.push(archive.id);
    }
    let marked_in_batch = |marked: &[u64], due: &[Archive]| due.iter().filter(|a| marked.contains(&a.id)).count();

    for id in &ids[..4] {
        index::mark_stale(index::Stale::Archive(*id)).await?;
    }
    let due = index::due(4).await?;
    assert_eq!((due.len(), marked_in_batch(&ids[..4], &due)), (4, 2));

    for id in &ids[4..7] {
        index::mark_stale(index::Stale::Archive(*id)).await?;
    }
    let due = index::due(4).await?;
    assert_eq!(
        (due.len(), marked_in_batch(&ids[..7], &due)),
        (4, 3),
        "marked ones fill what others leave"
    );

    Ok(())
}

/// A secret's write and the mark it sets are one: when the mark cannot be set, nothing is
/// written, so no stored value is ever left unmarked.
#[laravel::test(app = simulated_app)]
async fn a_secret_is_written_only_with_its_mark(app: Application) -> laravel::Result<()> {
    sign_in(&app, &lena()).await;
    let mut archive = deleted_archive("lena", "kitchen", 7).await?;
    update!(archive {
        deleted_at: None::<laravel::time::Timestamp>
    })
    .await?;
    let admin = app::models::User::factory().create().await?;
    laravel::db::query!(
        "CREATE TRIGGER no_marks BEFORE UPDATE OF redaction_stale ON archives \
         BEGIN SELECT RAISE(ABORT, 'no marks'); END"
    )
    .statement()
    .await?;

    let set = app::actions::repository_secrets::set(
        &app::testing::repository("moyn-dev/kitchen"),
        &app::actions::launch::SecretName::parse("API_KEY").unwrap(),
        SECRET,
        &admin,
    )
    .await;
    assert!(set.is_err());
    assert_eq!(app::models::RepositorySecret::query().count().await?, 0);

    let since = laravel::time::Timestamp::from(laravel::now()) - 1.hours();
    let given = ["given-value-0123456789".to_owned()];
    assert!(
        given_secrets::remember(&archive.machine, since, GivenFrom::OnePassword, &given)
            .await
            .is_err()
    );
    assert_eq!(app::models::GivenSecret::query().count().await?, 0);

    laravel::db::query!("DROP TRIGGER no_marks").statement().await?;
    given_secrets::remember(&archive.machine, since, GivenFrom::OnePassword, &given).await?;
    laravel::db::query!(
        "CREATE TRIGGER no_marks BEFORE UPDATE OF redaction_stale ON archives \
         BEGIN SELECT RAISE(ABORT, 'no marks'); END"
    )
    .statement()
    .await?;
    assert!(
        given_secrets::keep_for(&archive.machine, since, archive.id)
            .await
            .is_err()
    );
    assert_eq!(
        app::models::GivenSecret::query()
            .filter(app::models::GivenSecret::archive_id.is_null())
            .count()
            .await?,
        1,
        "the values stay the Box's"
    );

    Ok(())
}
