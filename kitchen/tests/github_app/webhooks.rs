use app::actions::github_app;
use app::actions::pull_status::PullState;
use app::models::{AccountType, BoxRecord, GitHubInstallation, PullOutcome, TargetState, User};
use laravel::model::create;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use ring::hmac;
use serde_json::Value;

use crate::support::*;

fn signature(secret: &str, body: &str) -> String {
    let tag = hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes()), body.as_bytes());
    let hex: String = tag.as_ref().iter().map(|byte| format!("{byte:02x}")).collect();

    format!("sha256={hex}")
}

async fn deliver(app: &Application, event: &str, payload: &Value) -> TestResponse {
    let body = payload.to_string();

    app.post("/api/github/webhook")
        .header("content-type", "application/json")
        .header("x-github-event", event)
        .header("x-hub-signature-256", signature(WEBHOOK_SECRET, &body))
        .body(body)
        .await
}

async fn box_for(user: &User, machine: &str, kind: &str, number: u64) -> laravel::Result<BoxRecord> {
    create!(BoxRecord {
        machine: machine,
        user_id: user.id,
        owner: "moyn-dev",
        repo: "kitchen",
        kind: kind,
        number: Some(number),
        branch: format!("{kind}/{number}"),
        title: Some("The old title".to_owned()),
        launched_at: laravel::now(),
    })
    .await
}

fn issue_event(action: &str, number: u64, state: &str) -> Value {
    json!({
        "action": action,
        "issue": { "number": number, "title": "The new title", "state": state },
        "repository": { "full_name": "Moyn-Dev/Kitchen" },
    })
}

#[laravel::test(app = fresh_kitchen)]
async fn a_closed_issue_updates_its_box(app: Application) -> laravel::Result<()> {
    stored_app().await?;
    let alice = person("alice").await?;
    let record = box_for(&alice, "alice-kitchen-7", "issues", 7).await?;
    let other = box_for(&alice, "alice-kitchen-8", "issues", 8).await?;

    deliver(&app, "issues", &issue_event("closed", 7, "closed"))
        .await
        .assert_ok();

    let record = record.fresh().await?.unwrap();
    assert_eq!(record.title.as_deref(), Some("The new title"));
    assert_eq!(record.target_state, Some(TargetState::Closed));
    let other = other.fresh().await?.unwrap();
    assert_eq!(other.title.as_deref(), Some("The old title"));
    assert_eq!(other.target_state, None);

    deliver(&app, "issues", &issue_event("reopened", 7, "open"))
        .await
        .assert_ok();
    assert_eq!(record.fresh().await?.unwrap().target_state, Some(TargetState::Open));

    Ok(())
}

#[laravel::test(app = fresh_kitchen)]
async fn a_badly_signed_webhook_is_refused_and_changes_nothing(app: Application) -> laravel::Result<()> {
    stored_app().await?;
    let alice = person("alice").await?;
    let record = box_for(&alice, "alice-kitchen-7", "issues", 7).await?;
    let body = issue_event("closed", 7, "closed").to_string();

    for signature in [
        Some(signature("not-the-secret", &body)),
        Some(signature(WEBHOOK_SECRET, "another body")),
        Some("sha256=".to_owned()),
        Some("sha1=abc".to_owned()),
        None,
    ] {
        let mut request = app
            .post("/api/github/webhook")
            .header("content-type", "application/json")
            .header("x-github-event", "issues");
        if let Some(signature) = &signature {
            request = request.header("x-hub-signature-256", signature);
        }
        request.body(body.clone()).await.assert_unauthorized();
    }

    let record = record.fresh().await?.unwrap();
    assert_eq!(record.title.as_deref(), Some("The old title"));
    assert_eq!(record.target_state, None);

    Ok(())
}

#[laravel::test(app = fresh_kitchen)]
async fn a_kitchen_without_an_app_takes_no_webhook(app: Application) {
    let body = issue_event("closed", 7, "closed").to_string();

    app.post("/api/github/webhook")
        .header("content-type", "application/json")
        .header("x-github-event", "issues")
        .header("x-hub-signature-256", signature("", &body))
        .body(body)
        .await
        .assert_not_found();
}

#[laravel::test(app = fresh_kitchen)]
async fn a_merged_pull_request_updates_its_box_and_not_the_issue_of_the_same_number(
    app: Application,
) -> laravel::Result<()> {
    stored_app().await?;
    let alice = person("alice").await?;
    let pull = box_for(&alice, "alice-kitchen-pr-9", "pull", 9).await?;
    let issue = box_for(&alice, "alice-kitchen-9", "issues", 9).await?;

    deliver(
        &app,
        "pull_request",
        &json!({
            "action": "closed",
            "number": 9,
            "pull_request": { "number": 9, "title": "Merged work", "state": "closed", "merged": true },
            "repository": { "full_name": "moyn-dev/kitchen" },
        }),
    )
    .await
    .assert_ok();

    let pull = pull.fresh().await?.unwrap();
    assert_eq!(pull.title.as_deref(), Some("Merged work"));
    assert_eq!(pull.target_state, Some(TargetState::Merged));
    assert_eq!(issue.fresh().await?.unwrap().target_state, None);

    Ok(())
}

fn installation_event(action: &str, selection: &str, extra: Value) -> Value {
    let mut event = json!({
        "action": action,
        "installation": {
            "id": 77,
            "account": { "login": "moyn-dev" },
            "repository_selection": selection,
            "permissions": granted(),
            "suspended_at": null,
        },
    });
    for (key, value) in extra.as_object().unwrap() {
        event[key] = value.clone();
    }

    event
}

/// An installation on a person's account is recorded as one, and its permissions are accepted in
/// the person's own settings (#407).
#[laravel::test(app = fresh_kitchen)]
async fn an_installation_event_records_a_personal_account(app: Application) -> laravel::Result<()> {
    stored_app().await?;
    let mut created = installation_event("created", "all", json!({}));
    created["installation"]["account"] = json!({ "login": "lena", "type": "User" });

    deliver(&app, "installation", &created).await.assert_ok();

    let installation = GitHubInstallation::first_where(GitHubInstallation::installation_id.eq(77_u64))
        .await?
        .expect("the installation is recorded");
    assert_eq!(installation.account_type, Some(AccountType::User));
    assert_eq!(
        github_app::accept_url(&installation),
        "https://github.com/settings/installations/77"
    );

    Ok(())
}

#[laravel::test(app = fresh_kitchen)]
async fn installation_events_record_where_the_app_is_installed(app: Application) -> laravel::Result<()> {
    stored_app().await?;
    let installed = || GitHubInstallation::first_where(GitHubInstallation::installation_id.eq(77_u64));

    let created = installation_event(
        "created",
        "selected",
        json!({ "repositories": [{ "full_name": "moyn-dev/kitchen" }] }),
    );
    deliver(&app, "installation", &created).await.assert_ok();
    // GitHub delivers an event again after a timeout.
    deliver(&app, "installation", &created).await.assert_ok();
    app.assert_database_count("github_installations", 1).await;
    let installation = installed().await?.expect("the installation is recorded");
    assert_eq!(installation.account, "moyn-dev");
    assert!(installation.covers("moyn-dev", "kitchen"));
    assert!(!installation.covers("moyn-dev", "other"));

    deliver(
        &app,
        "installation_repositories",
        &installation_event(
            "added",
            "selected",
            json!({
                "repositories_added": [{ "full_name": "moyn-dev/other" }],
                "repositories_removed": [{ "full_name": "moyn-dev/kitchen" }],
            }),
        ),
    )
    .await
    .assert_ok();
    let installation = installed().await?.unwrap();
    assert!(installation.covers("moyn-dev", "other"));
    assert!(!installation.covers("moyn-dev", "kitchen"));

    let mut suspended = installation_event("suspend", "selected", json!({}));
    suspended["installation"]["suspended_at"] = json!("2026-12-04T10:00:00Z");
    deliver(&app, "installation", &suspended).await.assert_ok();
    assert!(!installed().await?.unwrap().covers("moyn-dev", "other"));

    deliver(
        &app,
        "installation",
        &installation_event("deleted", "selected", json!({})),
    )
    .await
    .assert_ok();
    app.assert_database_count("github_installations", 0).await;

    Ok(())
}

#[laravel::test(app = fresh_kitchen)]
async fn an_event_the_kitchen_has_no_use_for_is_accepted_and_a_broken_payload_is_not(
    app: Application,
) -> laravel::Result<()> {
    stored_app().await?;

    deliver(&app, "ping", &json!({ "zen": "Keep it logically awesome." }))
        .await
        .assert_status(202);
    deliver(&app, "issues", &json!({ "action": "closed" }))
        .await
        .assert_status(400);

    Ok(())
}

/// The Dashboard lists a Box by its Sandcastle Path, so it needs the Launch Project.
fn kitchen_with_a_launch_project() -> Application {
    app::testing::configure()
        .with_envs([
            ("KITCHEN_GITHUB_ORG", ORG),
            ("KITCHEN_ADMINS", "alice"),
            ("KITCHEN_LAUNCH_PROJECT", "/sc/acme/boxes"),
        ])
        .create()
}

#[laravel::test(app = kitchen_with_a_launch_project)]
async fn the_launcher_sees_on_their_boxes_that_the_issue_was_closed(app: Application) -> laravel::Result<()> {
    let _sc = laravel::process::fake().with("*", "[]");
    stored_app().await?;
    let alice = person("alice").await?;
    box_for(&alice, "alice-kitchen-7", "issues", 7).await?;

    deliver(&app, "issues", &issue_event("closed", 7, "closed"))
        .await
        .assert_ok();

    app.get("/?view=mine")
        .acting_as(&alice)
        .await
        .assert_ok()
        .assert_inertia()
        .equals("boxes.0.title", "The new title")
        .equals("boxes.0.issue_state", "closed")
        .etc();

    Ok(())
}

#[laravel::test(app = fresh_kitchen)]
async fn a_delivery_older_than_the_one_taken_changes_nothing(app: Application) -> laravel::Result<()> {
    stored_app().await?;
    let alice = person("alice").await?;
    let record = box_for(&alice, "alice-kitchen-7", "issues", 7).await?;
    let at = |event: Value, updated_at: &str| {
        let mut event = event;
        event["issue"]["updated_at"] = json!(updated_at);
        event
    };
    let closed = at(issue_event("closed", 7, "closed"), "2026-12-04T10:00:00Z");
    let reopened = at(issue_event("reopened", 7, "open"), "2026-12-04T11:00:00Z");

    deliver(&app, "issues", &closed).await.assert_ok();
    deliver(&app, "issues", &reopened).await.assert_ok();
    // GitHub sends the first delivery again, or it arrives late.
    deliver(&app, "issues", &closed)
        .await
        .assert_ok()
        .assert_see("0 Boxes updated");

    assert_eq!(record.fresh().await?.unwrap().target_state, Some(TargetState::Open));

    Ok(())
}

#[laravel::test(app = fresh_kitchen)]
async fn an_installation_that_goes_from_all_repositories_to_selected_ones_is_read_from_github(
    app: Application,
) -> laravel::Result<()> {
    let _http = laravel::http::client::fake()
        .with(
            "api.github.com/app/installations?*",
            json!([{
                "id": 77,
                "account": { "login": "moyn-dev" },
                "repository_selection": "selected",
                "permissions": granted(),
                "suspended_at": null,
            }]),
        )
        .with(
            "api.github.com/app/installations/77/access_tokens",
            laravel::http::client::response()
                .status(201)
                .json(json!({ "token": "ghs_listing_0123456789abcdefgh", "expires_at": "2099-01-01T00:00:00Z" })),
        )
        .with(
            "api.github.com/installation/repositories*",
            json!({ "total_count": 1, "repositories": [{ "full_name": "moyn-dev/kitchen" }] }),
        )
        .prevent_stray_requests();
    stored_app().await?;
    deliver(&app, "installation", &installation_event("created", "all", json!({})))
        .await
        .assert_ok();

    deliver(
        &app,
        "installation_repositories",
        &installation_event(
            "removed",
            "selected",
            json!({ "repositories_removed": [{ "full_name": "moyn-dev/other" }] }),
        ),
    )
    .await
    .assert_ok();

    let installation = GitHubInstallation::first_where(GitHubInstallation::installation_id.eq(77_u64))
        .await?
        .unwrap();
    assert!(installation.covers("moyn-dev", "kitchen"));
    assert!(!installation.covers("moyn-dev", "other"));

    Ok(())
}

fn pull_event(number: u64, branch: &str, updated_at: &str, change: Value) -> Value {
    let mut pull = json!({
        "number": number, "title": "A pull request", "state": "open", "draft": false, "merged": false, "merged_at": null,
        "updated_at": updated_at, "additions": 30, "deletions": 12,
        "head": { "ref": branch, "sha": "one", "repo": { "full_name": "Moyn-Dev/Kitchen" } },
    });
    for (name, value) in change.as_object().unwrap() {
        pull[name] = value.clone();
    }

    json!({ "action": "edited", "pull_request": pull, "repository": { "full_name": "Moyn-Dev/Kitchen" } })
}

/// What an event says of a task's pull request is kept, twice and in any order the same, and it
/// says nothing of the checks (`actions::task_outcomes`).
#[laravel::test(app = fresh_kitchen)]
async fn a_pull_request_event_keeps_the_outcome_of_a_task(app: Application) -> laravel::Result<()> {
    stored_app().await?;
    let alice = person("alice").await?;
    box_for(&alice, "alice-kitchen-7", "issues", 7).await?;
    let open = pull_event(15, "issues/7-docs", "2026-12-20T10:00:00Z", json!({}));
    let merged = pull_event(
        15,
        "issues/7-docs",
        "2026-12-20T12:00:00Z",
        json!({ "state": "closed", "merged": true, "merged_at": "2026-12-20T12:00:00Z" }),
    );
    let fork = json!({ "head": { "ref": "issues/7", "sha": "x", "repo": { "full_name": "someone/kitchen" } } });
    let gone = json!({ "head": { "ref": "issues/7", "sha": "x", "repo": null } });

    for event in [
        &open,
        &merged,
        &merged,
        &open,
        &pull_event(16, "issues/71", "2026-12-20T10:00:00Z", json!({})),
        &pull_event(17, "issues/7", "2026-12-20T10:00:00Z", fork),
        &pull_event(18, "issues/7", "2026-12-20T10:00:00Z", gone),
    ] {
        deliver(&app, "pull_request", event).await.assert_ok();
    }

    let kept = PullOutcome::query().get().await?;
    assert_eq!(kept.len(), 1, "the others are no task's");
    let pull = &kept[0];
    assert_eq!((pull.number, pull.state), (15, PullState::Merged));
    assert_eq!((pull.changed_lines, pull.checks_green), (Some(42), None));
    assert_eq!(pull.merged_at, Some("2026-12-20T12:00:00Z".parse().unwrap()));

    Ok(())
}

#[laravel::test(app = fresh_kitchen)]
async fn a_new_commit_makes_the_checks_unknown_again(app: Application) -> laravel::Result<()> {
    stored_app().await?;
    let alice = person("alice").await?;
    box_for(&alice, "alice-kitchen-15", "pull", 15).await?;
    deliver(
        &app,
        "pull_request",
        &pull_event(15, "fix", "2026-12-20T10:00:00Z", json!({})),
    )
    .await
    .assert_ok();
    laravel::db::query!("UPDATE pull_outcomes SET checks_green = 1")
        .update()
        .await?;

    for (sha, green) in [("one", Some(true)), ("two", None)] {
        let mut event = pull_event(15, "fix", "2026-12-20T11:00:00Z", json!({}));
        event["pull_request"]["head"]["sha"] = json!(sha);
        deliver(&app, "pull_request", &event).await.assert_ok();
        assert_eq!(
            PullOutcome::query().first().await?.unwrap().checks_green,
            green,
            "{sha}"
        );
    }

    Ok(())
}

/// An archive knows its repository by name alone. After a rename GitHub sends the new name, which
/// is no task's: what was kept stays as it is (`docs/session-insights.md`, "Outcomes").
#[laravel::test(app = fresh_kitchen)]
async fn an_event_under_a_repositorys_new_name_changes_no_outcome(app: Application) -> laravel::Result<()> {
    stored_app().await?;
    let alice = person("alice").await?;
    box_for(&alice, "alice-kitchen-15", "pull", 15).await?;
    let open = pull_event(15, "fix", "2026-12-20T10:00:00Z", json!({}));
    deliver(&app, "pull_request", &open).await.assert_ok();
    let mut merged = pull_event(
        15,
        "fix",
        "2026-12-20T12:00:00Z",
        json!({ "state": "closed", "merged": true }),
    );
    merged["repository"]["full_name"] = json!("Moyn-Dev/Cookery");

    deliver(&app, "pull_request", &merged).await.assert_ok();

    let kept = PullOutcome::query().get().await?;
    assert_eq!(kept.len(), 1);
    assert_eq!((kept[0].repo.as_str(), kept[0].state), ("kitchen", PullState::Open));

    Ok(())
}
