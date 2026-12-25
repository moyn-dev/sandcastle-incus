//! A Box's pull request status on the Box list (#419): `/boxes/{machine}/status`.

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use app::actions::{github, github_grant, visibility};
use app::models::{BoxRecord, TargetState, User};
use laravel::auth::social::Token;
use laravel::cache;
use laravel::http::client;
use laravel::model::{create, update};
use laravel::process::{self, ProcessFake};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use serde_json::json;
use support::answered;

const SIMULATE_TOKEN: &str = "e2e-shared-secret";
const PROJECT: &str = "/sc/acme/boxes";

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

/// Bob writes to `moyn-dev/kitchen`: issue 7 has pull request 15 opened from `issues/7`, pull
/// request 12 failed its checks and was approved, 13 is a draft whose checks run, changes were
/// asked of it, and it conflicts. Dave reads only `moyn-dev/secret`.
async fn sign_in(app: &Application, login: &str) -> TestResponse {
    let access = match login {
        "dave" => ("read", "moyn-dev/secret"),
        _ => ("write", "moyn-dev/kitchen"),
    };
    app.post("/auth/simulate")
        .form([
            ("token", SIMULATE_TOKEN),
            ("login", login),
            access,
            ("issues", "moyn-dev/kitchen#7,moyn-dev/kitchen#8"),
            ("heads", "moyn-dev/kitchen#15=issues/7"),
            ("failing", "moyn-dev/kitchen#12"),
            ("approved", "moyn-dev/kitchen#12"),
            ("drafts", "moyn-dev/kitchen#13"),
            ("pending", "moyn-dev/kitchen#13"),
            ("changes_requested", "moyn-dev/kitchen#13"),
            ("conflicts", "moyn-dev/kitchen#13"),
        ])
        .await
}

async fn boxed(login: &str, kind: &str, number: u64, branch: &str) -> laravel::Result<String> {
    let user = User::first_where(User::login.eq(login)).await?.expect("signed in");
    let machine = format!("{login}-kitchen-{number}");
    create!(BoxRecord {
        machine: &machine,
        user_id: user.id,
        owner: "moyn-dev",
        repo: "kitchen",
        kind: kind,
        number: number,
        branch: branch,
        title: format!("Recorded title {number}"),
        launched_at: laravel::now(),
    })
    .await?;

    Ok(machine)
}

fn sc_listing() -> ProcessFake {
    process::fake()
        .with("sc ls --json *", json!({ "listings": [] }).to_string())
        .prevent_stray_processes()
}

#[laravel::test(app = simulated_app)]
async fn a_pull_request_box_shows_its_state_checks_review_mergeable_and_link(app: Application) -> laravel::Result<()> {
    let bob = sign_in(&app, "bob").await;
    let approved = boxed("bob", "pull", 12, "simulated/12").await?;
    let draft = boxed("bob", "pull", 13, "simulated/13").await?;

    answered(&app, &bob, &format!("/boxes/{approved}/status"))
        .await
        .assert_ok()
        .assert_json(json!({
            "pull": {
                "number": 12,
                "url": "https://github.com/moyn-dev/kitchen/pull/12",
                "title": "Simulated pull request 12",
                "state": "open",
                "checks": "failing",
                "review": "approved",
                "mergeable": "clean",
            },
            "issue_state": null,
            "title": "Simulated pull request 12",
            "stale": false,
        }));
    answered(&app, &bob, &format!("/boxes/{draft}/status")).await
        .assert_json(json!({
            "pull": { "number": 13, "state": "draft", "checks": "pending", "review": "changes_requested", "mergeable": "conflicts" },
            "stale": false,
        }));

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn an_issue_box_shows_the_pull_request_opened_from_its_branch(app: Application) -> laravel::Result<()> {
    let bob = sign_in(&app, "bob").await;
    let with_pull = boxed("bob", "issues", 7, "issues/7").await?;
    let without = boxed("bob", "issues", 8, "issues/8").await?;

    answered(&app, &bob, &format!("/boxes/{with_pull}/status"))
        .await
        .assert_json(json!({
            "pull": { "number": 15, "state": "open", "checks": "passing", "review": "required", "mergeable": "clean" },
            "issue_state": "open",
            "title": "Simulated issue 7",
            "stale": false,
        }));
    answered(&app, &bob, &format!("/boxes/{without}/status"))
        .await
        .assert_json(json!({ "pull": null, "issue_state": "open", "stale": false, "usage": null }));

    Ok(())
}

/// With GitHub failing, the launcher's status says it is stale, and an older one shows none of
/// GitHub's fields: only the launcher's own ask may say they still read the repository (#567).
#[laravel::test(app = simulated_app)]
async fn when_github_fails_the_last_status_known_comes_back_marked_stale(app: Application) -> laravel::Result<()> {
    let bob = sign_in(&app, "bob").await;
    let known = boxed("bob", "pull", 12, "simulated/12").await?;
    let never = boxed("bob", "issues", 8, "issues/8").await?;
    let mut record = BoxRecord::first_where(BoxRecord::machine.eq(&never))
        .await?
        .expect("a Box");
    update!(record {
        target_state: TargetState::Closed
    })
    .await?;
    answered(&app, &bob, &format!("/boxes/{known}/status"))
        .await
        .assert_json(json!({ "pull": { "checks": "failing" }, "stale": false }));

    github::set_simulated_trouble(&"moyn-dev/kitchen".parse()?, true).await?;
    app.travel(21.seconds());

    answered(&app, &bob, &format!("/boxes/{known}/status"))
        .await
        .assert_ok()
        .assert_json(json!({ "pull": null, "checked_at": null, "stale": true, "github_hidden": true }));
    answered(&app, &bob, &format!("/boxes/{never}/status"))
        .await
        .assert_ok()
        .assert_json(json!({
            "pull": null,
            "issue_state": "closed",
            "title": "Recorded title 8",
            "stale": true,
            "checked_at": null,
        }));

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_person_who_does_not_see_the_box_gets_no_status(app: Application) -> laravel::Result<()> {
    let _processes = sc_listing();
    sign_in(&app, "bob").await;
    let dave = sign_in(&app, "dave").await;
    let machine = boxed("bob", "pull", 12, "simulated/12").await?;

    answered(&app, &dave, &format!("/boxes/{machine}/status"))
        .await
        .assert_not_found();
    answered(&app, &dave, "/boxes/nobody-kitchen-1/status")
        .await
        .assert_not_found();

    Ok(())
}

/// Issue 7 made pull requests 15 (its branch), 16 (merged) and 18 (failing) from follow-up branches;
/// 17 belongs to issue 71.
#[laravel::test(app = simulated_app)]
async fn an_issue_box_lists_every_pull_request_made_for_the_issue(app: Application) -> laravel::Result<()> {
    let bob = app
        .post("/auth/simulate")
        .form([
            ("token", SIMULATE_TOKEN),
            ("login", "bob"),
            ("write", "moyn-dev/kitchen"),
            ("issues", "moyn-dev/kitchen#7"),
            (
                "heads",
                "moyn-dev/kitchen#15=issues/7,moyn-dev/kitchen#16=issues/7-docs,\
                 moyn-dev/kitchen#17=issues/71,moyn-dev/kitchen#18=issues/7-tests",
            ),
            ("merged", "moyn-dev/kitchen#16"),
            ("failing", "moyn-dev/kitchen#16,moyn-dev/kitchen#18"),
        ])
        .await;
    let machine = boxed("bob", "issues", 7, "issues/7").await?;

    let response = answered(&app, &bob, &format!("/boxes/{machine}/status")).await;
    response.assert_json(json!({
        "pull": { "number": 15 },
        "pulls": [
            { "number": 18, "state": "open", "checks": "failing" },
            { "number": 16, "state": "merged", "checks": "none" },
            { "number": 15, "state": "open", "checks": "passing" },
        ],
    }));
    response.assert_dont_see("pull/17");
    // One warning for the open pull request whose checks fail: a merged one fails nothing.
    app.tick("warnings").await?;
    app.get("/warnings")
        .with_cookies_from(&bob)
        .await
        .assert_inertia()
        .equals("warnings.0.kind", "failing_pull")
        .equals("warnings.0.pull.number", 18)
        .missing("warnings.1")
        .etc();

    Ok(())
}

/// Six minutes after Bob's last allow, GitHub stops letting him read `moyn-dev/kitchen`. His next
/// status of `path` asks the repository behind the answer, and this returns once GitHub's refusal
/// is stored, with his browser.
async fn revoked_bob(app: &Application, path: &str) -> laravel::Result<(TestResponse, TestResponse)> {
    app.travel(6.minutes());
    let revoked = sign_in(app, "dave").await;
    let bob_without = app
        .post("/auth/simulate")
        .form([("token", SIMULATE_TOKEN), ("login", "bob"), ("read", "moyn-dev/secret")])
        .await;
    drop(revoked);
    let checking = app.get(path).with_cookies_from(&bob_without).await;

    let user = User::first_where(User::login.eq("bob")).await?.expect("signed in");
    let repository = "moyn-dev/kitchen".parse()?;
    for _ in 0..1000 {
        if visibility::stored(user.id, &repository)
            .await?
            .is_some_and(|stored| stored.refuses())
        {
            break;
        }
        laravel::task::sleep(10.milliseconds()).await;
    }

    Ok((bob_without, checking))
}

/// The launcher of a Box whose access to its repository is gone sees none of its cached GitHub
/// fields once they are older than 20 seconds (#567): without an allow GitHub gave them in the
/// last 20 seconds, the status leaves them out while the repository is asked, and GitHub's
/// refusal hides the recorded title and issue state too.
#[laravel::test(app = simulated_app)]
async fn a_launcher_who_lost_access_gets_no_cached_github_fields(app: Application) -> laravel::Result<()> {
    let bob = sign_in(&app, "bob").await;
    let machine = boxed("bob", "pull", 12, "simulated/12").await?;
    let path = format!("/boxes/{machine}/status");
    answered(&app, &bob, &path)
        .await
        .assert_json(json!({ "pull": { "number": 12 }, "title": "Simulated pull request 12" }));

    let (bob_without, checking) = revoked_bob(&app, &path).await?;
    checking
        .assert_ok()
        .assert_json(json!({ "pull": null, "pulls": [], "title": "Recorded title 12", "checked_at": null }))
        .assert_json(json!({ "refreshing": true, "github_hidden": true }));
    checking.assert_dont_see("Simulated pull request 12");

    let refused = app.get(&path).with_cookies_from(&bob_without).await;
    refused
        .assert_json(json!({ "pull": null, "pulls": [], "title": null, "issue_state": null, "checked_at": null }))
        .assert_json(json!({ "refreshing": false, "github_hidden": true }));
    refused.assert_dont_see("Simulated pull request 12");
    refused.assert_dont_see("Recorded title 12");

    Ok(())
}

/// After GitHub refused the launcher the repository, a title and issue state a webhook records
/// for their Box are in neither its Dashboard row nor its status: both show the target alone.
#[laravel::test(app = simulated_app)]
async fn a_refused_launcher_sees_no_title_or_issue_state_a_webhook_recorded(app: Application) -> laravel::Result<()> {
    let _processes = sc_listing();
    let bob = sign_in(&app, "bob").await;
    let machine = boxed("bob", "issues", 7, "issues/7").await?;
    let path = format!("/boxes/{machine}/status");
    answered(&app, &bob, &path)
        .await
        .assert_json(json!({ "issue_state": "open" }));
    let (bob_without, _) = revoked_bob(&app, &path).await?;

    let mut record = BoxRecord::first_where(BoxRecord::machine.eq(&machine))
        .await?
        .expect("a Box");
    update!(record {
        title: Some("Webhook title 7".to_owned()),
        target_state: TargetState::Closed
    })
    .await?;

    let status = app.get(&path).with_cookies_from(&bob_without).await;
    status.assert_json(json!({ "title": null, "issue_state": null }));
    status.assert_dont_see("Webhook title 7");
    let dashboard = app.get("/").with_cookies_from(&bob_without).await;
    dashboard
        .assert_inertia()
        .equals("boxes.0.machine", machine.as_str())
        .equals("boxes.0.title", serde_json::Value::Null)
        .equals("boxes.0.issue_state", serde_json::Value::Null)
        .equals("boxes.0.target.label", "moyn-dev/kitchen#7")
        .etc();
    dashboard.assert_dont_see("Webhook title 7");

    Ok(())
}

/// A refusal wins over a status another person asked GitHub for a moment ago: Carol, who writes
/// to the repository, refreshes the status of Bob's Box, and Bob, refused, gets none of it. The
/// refusal holds past five minutes, until GitHub lets Bob read the repository again.
#[laravel::test(app = simulated_app)]
async fn a_refused_launcher_gets_no_status_a_coworker_just_refreshed(app: Application) -> laravel::Result<()> {
    let bob = sign_in(&app, "bob").await;
    let machine = boxed("bob", "pull", 12, "simulated/12").await?;
    let path = format!("/boxes/{machine}/status");
    answered(&app, &bob, &path).await;
    let (bob_without, _) = revoked_bob(&app, &path).await?;

    let carol = sign_in(&app, "carol").await;
    answered(&app, &carol, &path)
        .await
        .assert_json(json!({ "pull": { "number": 12 }, "title": "Simulated pull request 12", "stale": false }));

    let refused = app.get(&path).with_cookies_from(&bob_without).await;
    refused.assert_json(json!({ "pull": null, "pulls": [], "title": null, "issue_state": null, "checked_at": null }));
    refused.assert_json(json!({ "github_hidden": true }));
    refused.assert_dont_see("Simulated pull request 12");

    app.travel(6.minutes());
    answered(&app, &carol, &path)
        .await
        .assert_json(json!({ "pull": { "number": 12 }, "stale": false, "github_hidden": false }));
    let still = app.get(&path).with_cookies_from(&bob_without).await;
    still.assert_json(json!({ "pull": null, "pulls": [], "title": null, "issue_state": null, "checked_at": null }));
    still.assert_json(json!({ "github_hidden": true }));
    still.assert_dont_see("Simulated pull request 12");
    still.assert_dont_see("Recorded title 12");

    // GitHub lets Bob read the repository again: the ask behind with his token lifts the refusal.
    app.travel(31.seconds());
    let bob_again = sign_in(&app, "bob").await;
    answered(&app, &bob_again, &path).await.assert_json(json!({
        "pull": { "number": 12 },
        "title": "Simulated pull request 12",
        "github_hidden": false,
    }));

    Ok(())
}

/// thieso2's decision on PR #611 (ADR-0007): a fresh status another person's ask wrote is shown
/// to the launcher without asking only on an allow of their own from the last 80 seconds, since
/// GitHub may have refused them after it. Six minutes after Bob's last allow, Carol's card
/// refreshes his Box's status: Carol sees it at once, Bob's card leaves its fields out and asks
/// nothing beside it, and shows it once the status aged and his own ask allowed him.
#[laravel::test(app = simulated_app)]
async fn a_launcher_sees_a_coworkers_fresh_status_only_after_their_own_allow(app: Application) -> laravel::Result<()> {
    let bob = sign_in(&app, "bob").await;
    let machine = boxed("bob", "pull", 12, "simulated/12").await?;
    let path = format!("/boxes/{machine}/status");
    answered(&app, &bob, &path).await;

    app.travel(6.minutes());
    let carol = sign_in(&app, "carol").await;
    answered(&app, &carol, &path)
        .await
        .assert_json(json!({ "pull": { "number": 12, "checks": "failing" }, "github_hidden": false }));

    let bob = sign_in(&app, "bob").await;
    let asking = app.get(&path).with_cookies_from(&bob).await;
    asking
        .assert_json(json!({ "pull": null, "pulls": [], "checked_at": null }))
        .assert_json(json!({ "title": null, "issue_state": null }))
        .assert_json(json!({ "refreshing": false, "github_hidden": true, "github_refused": false }));
    asking.assert_dont_see("Simulated pull request 12");
    asking.assert_dont_see("Recorded title 12");
    app.travel(21.seconds());
    answered(&app, &bob, &path)
        .await
        .assert_json(json!({ "pull": { "number": 12, "checks": "failing" }, "github_hidden": false }));

    Ok(())
}

/// A refusal's retry waits from GitHub's answer, not from when a slow ask started (ADR-0007): a
/// refusal stored 12 seconds after its ask began holds Bob's card back for 30 seconds from then,
/// so a quick retry beside another viewer's fresh status cannot fail for the whole Box.
#[laravel::test(app = simulated_app)]
async fn a_slow_refusal_holds_the_retry_from_its_answer(app: Application) -> laravel::Result<()> {
    let bob = sign_in(&app, "bob").await;
    let machine = boxed("bob", "pull", 12, "simulated/12").await?;
    let record = BoxRecord::first_where(BoxRecord::machine.eq(&machine))
        .await?
        .expect("a Box");
    let path = format!("/boxes/{machine}/status");
    let started = Timestamp::from(laravel::now());
    app.travel(12.seconds());
    visibility::store(
        record.user_id,
        &record.target()?.repository,
        github::RepositoryAccess::None,
        started,
    )
    .await?;

    app.travel(19.seconds());
    app.get(&path)
        .with_cookies_from(&bob)
        .await
        .assert_json(json!({ "refreshing": false, "github_refused": true }));

    Ok(())
}

/// A launcher's cached GitHub fields count no longer than a status is fresh (#567): 25 seconds
/// after GitHub last let Bob read the repository, and after it stopped, his status leaves them out
/// while GitHub is asked behind it, as a status older than 20 seconds waited for GitHub before.
#[laravel::test(app = simulated_app)]
async fn a_launcher_revoked_after_a_recent_allow_gets_no_cached_fields(app: Application) -> laravel::Result<()> {
    let bob = sign_in(&app, "bob").await;
    let machine = boxed("bob", "pull", 12, "simulated/12").await?;
    let path = format!("/boxes/{machine}/status");
    let first = answered(&app, &bob, &path).await;
    let checked_at = first.json()["checked_at"].clone();

    app.travel(15.seconds());
    app.get(&path).with_cookies_from(&bob).await.assert_json(json!({
        "pull": { "number": 12 },
        "checked_at": checked_at,
        "refreshing": false,
        "github_hidden": false,
    }));

    app.travel(10.seconds());
    let revoked = sign_in(&app, "dave").await;
    let bob_without = app
        .post("/auth/simulate")
        .form([("token", SIMULATE_TOKEN), ("login", "bob"), ("read", "moyn-dev/secret")])
        .await;
    drop(revoked);
    let checking = app.get(&path).with_cookies_from(&bob_without).await;
    checking
        .assert_json(json!({ "pull": null, "pulls": [], "checked_at": null }))
        .assert_json(json!({ "refreshing": true, "github_hidden": true }));
    checking.assert_dont_see("Simulated pull request 12");

    Ok(())
}

/// Another person's failed ask opens nothing to the launcher (#567): with a failure kept for the
/// Box, as a coworker's ask behind leaves it, and GitHub's refusal stored for Bob, his status has
/// none of the cached fields, and they are `github_hidden`.
#[laravel::test(app = simulated_app)]
async fn a_coworkers_failed_ask_shows_a_refused_launcher_nothing(app: Application) -> laravel::Result<()> {
    let bob = sign_in(&app, "bob").await;
    let machine = boxed("bob", "pull", 12, "simulated/12").await?;
    let path = format!("/boxes/{machine}/status");
    answered(&app, &bob, &path).await;
    let (bob_without, _) = revoked_bob(&app, &path).await?;
    let record = BoxRecord::first_where(BoxRecord::machine.eq(&machine))
        .await?
        .expect("a Box");
    let failed = format!("box-status:{}:{}:failed", record.machine, record.target()?);
    cache::store("database")?
        .put(&failed, Timestamp::from(laravel::now()), 60.seconds())
        .await?;

    app.travel(31.seconds());
    let status = app.get(&path).with_cookies_from(&bob_without).await;
    status.assert_json(json!({ "pull": null, "pulls": [], "checked_at": null, "github_hidden": true }));
    status.assert_dont_see("Simulated pull request 12");

    Ok(())
}

/// A Kitchen with a real GitHub client.
const LIVE: [(&str, &str); 6] = [
    ("APP_URL", "https://kitchen.example.dev"),
    ("GITHUB_CLIENT_ID", "Iv23-kitchen"),
    ("GITHUB_CLIENT_SECRET", "kitchen-secret"),
    ("KITCHEN_GITHUB_ORG", "moyn-dev"),
    ("KITCHEN_SC_BIN", "sc"),
    ("KITCHEN_LAUNCH_PROJECT", PROJECT),
];

fn live_app() -> Application {
    app::testing::configure().with_envs(LIVE).create()
}

/// A live Kitchen that hands Boxes their launcher's token, so it keeps each person's grant.
fn launcher_app() -> Application {
    app::testing::configure()
        .with_envs(LIVE.into_iter().chain([("KITCHEN_BOX_TOKEN", "launcher")]))
        .create()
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

/// GitHub as `alice_through_github` meets it, where pull request 21 was opened from `issues/7`
/// of `moyn-dev/kitchen`: its checks pass, it was approved, and it conflicts.
fn github_with_pull_21() -> client::HttpFake {
    let pull = json!({
        "number": 21,
        "html_url": "https://github.com/moyn-dev/kitchen/pull/21",
        "title": "Fix the kitchen",
        "draft": false,
        "state": "open",
        "merged_at": null,
        "mergeable": false,
        "mergeable_state": "dirty",
        "head": { "sha": "abc123" },
        "updated_at": "2026-12-15T10:00:00Z",
    });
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
            "api.github.com/repos/moyn-dev/kitchen/issues/7",
            json!({ "title": "The live title", "state": "open" }),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/pulls?*head=moyn-dev%3Aissues%2F7*",
            json!([pull]),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/pulls?*per_page=100*",
            json!([pull]),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/pulls/21/reviews?*",
            json!([
                { "user": { "login": "ann" }, "state": "CHANGES_REQUESTED" },
                { "user": { "login": "ann" }, "state": "APPROVED" },
                { "user": { "login": "bo" }, "state": "COMMENTED" },
            ]),
        )
        .with("api.github.com/repos/moyn-dev/kitchen/pulls/21", pull.clone())
        .with(
            "api.github.com/repos/moyn-dev/kitchen",
            json!({ "permissions": { "pull": true, "push": true } }),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/commits/abc123/status?*",
            json!({ "state": "pending", "statuses": [{ "state": "success" }] }),
        )
        .with("api.github.com/repos/moyn-dev/kitchen/commits/abc123/check-runs?*", 403)
        .prevent_stray_requests()
}

#[laravel::test(app = live_app)]
async fn the_page_renders_without_github_and_the_status_comes_from_github_after(
    app: Application,
) -> laravel::Result<()> {
    let _processes = sc_listing();
    let http = github_with_pull_21();
    let alice = alice_through_github(&app).await;
    let machine = boxed("alice", "issues", 7, "issues/7").await?;

    let page = app.get("/?view=mine").with_cookies_from(&alice).await;
    page.assert_inertia()
        .component("Dashboard")
        .equals("boxes.0.machine", machine.as_str())
        .equals("boxes.0.title", "Recorded title 7")
        .etc();
    http.assert_not_sent(|request| request.url().contains("/repos/"));

    answered(&app, &alice, &format!("/boxes/{machine}/status"))
        .await
        .assert_ok()
        .assert_json(json!({
            "pull": {
                "number": 21,
                "url": "https://github.com/moyn-dev/kitchen/pull/21",
                "title": "Fix the kitchen",
                "state": "open",
                "checks": "passing",
                "review": "approved",
                "mergeable": "conflicts",
                "head_sha": "abc123",
            },
            "issue_state": "open",
            "title": "The live title",
            "stale": false,
        }));

    // The session keeps a GitHub token for an hour and loses it to a launch. The Dashboard stays open longer.
    app.travel(61.minutes());
    answered(&app, &alice, &format!("/boxes/{machine}/status"))
        .await
        .assert_json(json!({ "pull": { "number": 21 }, "issue_state": "open", "stale": false }));

    Ok(())
}

#[laravel::test(app = live_app)]
async fn a_github_that_fails_gives_a_stale_status_not_an_error(app: Application) -> laravel::Result<()> {
    let _processes = sc_listing();
    let _http = client::fake()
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
        .with("api.github.com/repos/*", 502)
        .prevent_stray_requests();
    let alice = alice_through_github(&app).await;
    let machine = boxed("alice", "pull", 21, "fix").await?;

    app.get("/?view=mine").with_cookies_from(&alice).await.assert_ok();
    answered(&app, &alice, &format!("/boxes/{machine}/status"))
        .await
        .assert_ok()
        .assert_json(json!({ "pull": null, "issue_state": null, "title": "Recorded title 21", "stale": true }));

    // A person's own Box renders without a token, and its status is then stale too.
    app.travel(61.minutes());
    answered(&app, &alice, &format!("/boxes/{machine}/status"))
        .await
        .assert_ok()
        .assert_json(json!({ "stale": true }));

    Ok(())
}

/// No status waits for GitHub (#567): without a known answer the status says it is asking
/// GitHub, and an answer older than 20 seconds comes back at once with its time, while GitHub is
/// asked behind it. The launcher, whom `find_box` admits without GitHub, gets its GitHub fields
/// only once the ask behind it has answered: GitHub may have refused them since.
#[laravel::test(app = simulated_app)]
async fn a_status_answers_at_once_and_github_is_asked_behind_it(app: Application) -> laravel::Result<()> {
    let bob = sign_in(&app, "bob").await;
    let known = boxed("bob", "pull", 12, "simulated/12").await?;
    let path = format!("/boxes/{known}/status");

    app.get(&path)
        .with_cookies_from(&bob)
        .await
        .assert_ok()
        .assert_json(json!({ "pull": null, "checked_at": null, "stale": false, "refreshing": true }));
    let first = answered(&app, &bob, &path).await;
    first.assert_json(json!({ "pull": { "number": 12, "checks": "failing" }, "refreshing": false }));
    let checked_at = first.json()["checked_at"].clone();
    assert!(checked_at.is_string());

    let carol = sign_in(&app, "carol").await;
    app.travel(21.seconds());
    app.get(&path).with_cookies_from(&carol).await.assert_json(json!({
        "pull": { "number": 12, "checks": "failing" },
        "checked_at": checked_at,
        "stale": false,
        "refreshing": true,
    }));
    // Bob's view does not ask GitHub before it answers, so it answers while GitHub fails too.
    github::set_simulated_trouble(&"moyn-dev/kitchen".parse()?, true).await?;
    app.travel(31.seconds());
    app.get(&path).with_cookies_from(&bob).await.assert_json(json!({
        "pull": null,
        "checked_at": null,
        "refreshing": true,
        "github_hidden": true,
    }));

    Ok(())
}

/// Without the session's token the status is asked with the person's grant, which may first be
/// renewed at GitHub. That happens behind the answer: with the renewal held up, the status comes
/// back at once.
#[laravel::test(app = launcher_app)]
async fn a_status_waits_for_no_renewal_of_a_grant(app: Application) -> laravel::Result<()> {
    let _processes = sc_listing();
    let _http = github_with_pull_21();
    let alice = alice_through_github(&app).await;
    let machine = boxed("alice", "issues", 7, "issues/7").await?;
    let path = format!("/boxes/{machine}/status");
    answered(&app, &alice, &path)
        .await
        .assert_json(json!({ "pull": { "number": 21 }, "stale": false }));

    // The session's token is gone after an hour, and the grant ends within ten minutes, so it is
    // renewed first. Another renewal holds the grant's lock.
    let user = User::first_where(User::login.eq("alice")).await?.expect("signed in");
    let ends = Token {
        access: "ghu_AliceGrant1234567890abcdefghijklmnop".to_owned(),
        refresh: Some("ghr_AliceRefresh1234567890abcdefghijklmnopqrstuvwxyz".to_owned()),
        expires_at: Some(Timestamp::from(laravel::now()) + 70.minutes()),
        scopes: Vec::new(),
    };
    github_grant::keep(&user, &ends).await?;
    app.travel(61.minutes());
    let renewal = cache::store("database")?.lock(&format!("github-grant:refresh:{}", user.id), 1.minute());
    assert!(renewal.acquire().await?);

    let status = tokio::time::timeout(Duration::from_secs(5), app.get(&path).with_cookies_from(&alice))
        .await
        .expect("the status answers while the grant's renewal is held");
    // An hour on, GitHub's allow for Alice is too old to show her cached fields: the status is
    // the one that checks.
    status
        .assert_ok()
        .assert_json(json!({ "pull": null, "stale": false, "refreshing": true }));
    renewal.release().await?;

    Ok(())
}

/// Alice's card asks with her grant, which must be renewed first, and the renewal waits. Her
/// other Box meanwhile stores an allow, and then GitHub takes the repository from her. The card's
/// refusal, asked after the renewal, is newer than that allow and stands (ADR-0007).
#[laravel::test(app = launcher_app)]
async fn a_refusal_asked_after_a_slow_renewal_stands(app: Application) -> laravel::Result<()> {
    let _processes = sc_listing();
    let refused = Arc::new(AtomicBool::new(false));
    let refusing = refused.clone();
    let http = client::fake()
        .with(
            "github.com/login/oauth/access_token",
            json!({ "access_token": "ghu_alice0123456789abcdefghij", "refresh_token": "ghr_alice", "expires_in": 28800 }),
        )
        .with(
            "api.github.com/user/memberships/orgs/moyn-dev",
            json!({ "state": "active" }),
        )
        .with("api.github.com/user/emails", 404)
        .with("api.github.com/user", json!({ "id": 4242, "login": "alice" }))
        .with("api.github.com/repos/moyn-dev/kitchen", move |_: &client::Request| {
            match refusing.load(Ordering::SeqCst) {
                true => client::response().status(404).json(json!({ "message": "Not Found" })),
                false => client::response().json(json!({ "permissions": { "pull": true } })),
            }
        })
        .prevent_stray_requests();
    let alice = alice_through_github(&app).await;
    let machine = boxed("alice", "issues", 7, "issues/7").await?;
    let record = BoxRecord::first_where(BoxRecord::machine.eq(&machine))
        .await?
        .expect("a Box");
    let repository = record.target()?.repository.clone();
    let user = User::first_where(User::login.eq("alice")).await?.expect("signed in");
    let ends = Token {
        access: "ghu_AliceGrant1234567890abcdefghijklmnop".to_owned(),
        refresh: Some("ghr_AliceRefresh1234567890abcdefghijklmnopqrstuvwxyz".to_owned()),
        expires_at: Some(Timestamp::from(laravel::now()) + 70.minutes()),
        scopes: Vec::new(),
    };
    github_grant::keep(&user, &ends).await?;
    app.travel(61.minutes());
    let renewal = cache::store("database")?.lock(&format!("github-grant:refresh:{}", user.id), 1.minute());
    assert!(renewal.acquire().await?);

    let path = format!("/boxes/{machine}/status");
    app.get(&path)
        .with_cookies_from(&alice)
        .await
        .assert_json(json!({ "refreshing": true }));
    let card = cache::store("database")?.lock(
        &format!("box-status:{}:{}:refreshing", record.machine, record.target()?),
        2.minutes(),
    );
    // The card's ask runs in the background: wait until it holds the Box's lock, however long a
    // loaded machine takes, then give it time to reach the renewal it waits for. A probe that took
    // the lock first may have turned that ask away, so the card is opened again for a new one.
    let mut waiting = false;
    for _ in 0..1000 {
        if !card.acquire().await? {
            waiting = true;
            break;
        }
        card.release().await?;
        laravel::task::sleep(10.milliseconds()).await;
        app.get(&path).with_cookies_from(&alice).await.assert_ok();
    }
    assert!(waiting, "the card's ask waits for the renewal");
    laravel::task::sleep(200.milliseconds()).await;

    app.travel(3.seconds());
    visibility::store(
        user.id,
        &repository,
        github::RepositoryAccess::Read,
        Timestamp::from(laravel::now()),
    )
    .await?;
    app.travel(2.seconds());
    refused.store(true, Ordering::SeqCst);
    renewal.release().await?;
    let asked = || {
        http.sent()
            .iter()
            .filter(|request| request.url().ends_with("/repos/moyn-dev/kitchen"))
            .count()
    };
    for _ in 0..1000 {
        if asked() > 0 && card.acquire().await? {
            break;
        }
        laravel::task::sleep(10.milliseconds()).await;
    }
    assert_eq!(asked(), 1, "the card asked GitHub once");

    let kept = visibility::stored(user.id, &repository).await?.expect("an answer");
    assert!(kept.refuses(), "the refusal asked after the renewal stands");

    Ok(())
}

/// After an ask behind a status failed, GitHub is not asked again for 30 seconds: the status is
/// stale and not `refreshing`. Then it is asked again, and its answer ends
/// the stale status.
#[laravel::test(app = simulated_app)]
async fn a_failed_ask_waits_30_seconds_before_github_is_asked_again(app: Application) -> laravel::Result<()> {
    let bob = sign_in(&app, "bob").await;
    let known = boxed("bob", "pull", 12, "simulated/12").await?;
    let path = format!("/boxes/{known}/status");
    answered(&app, &bob, &path).await.assert_json(json!({ "stale": false }));
    github::set_simulated_trouble(&"moyn-dev/kitchen".parse()?, true).await?;
    app.travel(21.seconds());
    answered(&app, &bob, &path).await.assert_json(json!({ "stale": true }));

    app.travel(29.seconds());
    app.get(&path)
        .with_cookies_from(&bob)
        .await
        .assert_json(json!({ "pull": null, "stale": true, "refreshing": false }));

    github::set_simulated_trouble(&"moyn-dev/kitchen".parse()?, false).await?;
    app.travel(2.seconds());
    app.get(&path)
        .with_cookies_from(&bob)
        .await
        .assert_json(json!({ "stale": true, "refreshing": true }));
    for _ in 0..1000 {
        let status = app.get(&path).with_cookies_from(&bob).await;
        if status.json()["stale"] == false {
            status.assert_json(json!({ "pull": { "number": 12 }, "refreshing": false }));
            return Ok(());
        }
        laravel::task::sleep(10.milliseconds()).await;
    }
    panic!("GitHub's answer never ended the stale status");
}
