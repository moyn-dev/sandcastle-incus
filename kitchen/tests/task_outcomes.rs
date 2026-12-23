//! What GitHub says of a task's pull requests, kept for good (`actions::task_outcomes`): from the
//! Box list's status, and from the refresh the Kitchen's App makes. The webhook's part is in
//! `tests/github_app/webhooks.rs`.

mod support;

use app::actions::pull_status::PullState;
use app::actions::task_outcomes::{self, Learned, REQUESTS_PER_RUN, TASKS_PER_RUN};
use app::models::{Archive, BoxRecord, PullOutcome, TaskRefresh, User};
use laravel::http::client::{self, HttpFake};
use laravel::model::{create, update};
use laravel::testing::prelude::*;
use laravel::time::{Timestamp, ToSpan};
use serde_json::{Value, json};
use support::cli::{Person, launched_box, sign_in, simulated_app};
use support::github_app::{MINT_PATH, granted, installed, minted};

fn live_app() -> Application {
    app::testing::configure()
        .with_envs([("KITCHEN_GITHUB_ORG", "moyn-dev")])
        .create()
}

async fn archived(kind: &str, number: u64) -> laravel::Result<Archive> {
    let user = match User::query().first().await? {
        Some(user) => user,
        None => User::factory().create().await?,
    };
    create!(Archive {
        file: format!("{kind}-{number}.tar.zst"),
        machine: format!("lena-kitchen-{number}"),
        user_id: user.id,
        owner: "Moyn-Dev",
        repo: "kitchen",
        kind: kind,
        number: number,
        branch: format!("issues/{number}"),
        launched_at: laravel::now(),
        bytes: 1_u64,
        tar_sha256: "0".repeat(64),
        tar_bytes: 1_u64,
        deleted_at: laravel::now(),
    })
    .await
}

fn pull(number: u64, branch: &str, state: &str, merged: bool) -> Value {
    json!({
        "number": number, "html_url": "", "title": "A pull request", "state": state,
        "merged_at": merged.then_some("2026-12-20T10:00:00Z"),
        "head": { "sha": format!("sha{number}"), "label": format!("moyn-dev:{branch}") },
        "updated_at": "2026-12-20T10:00:00Z",
    })
}

/// The answer to one pull request, which has its size.
fn whole(number: u64, branch: &str, state: &str, merged: bool) -> Value {
    let mut pull = pull(number, branch, state, merged);
    (pull["additions"], pull["deletions"]) = (json!(30), json!(12));

    pull
}

fn github() -> HttpFake {
    client::fake()
        .with(MINT_PATH, minted(granted()))
        .prevent_stray_requests()
}

async fn outcomes() -> laravel::Result<Vec<PullOutcome>> {
    PullOutcome::query().order_by(PullOutcome::number.asc()).get().await
}

async fn row(number: u64) -> laravel::Result<TaskRefresh> {
    Ok(TaskRefresh::first_where(TaskRefresh::number.eq(number))
        .await?
        .expect("a row"))
}

/// Requests about the repository, the token's left out.
fn asked(http: &HttpFake) -> usize {
    http.recorded()
        .iter()
        .filter(|(request, _)| request.url().contains("/repos/"))
        .count()
}

#[laravel::test(app = simulated_app)]
async fn the_box_lists_status_keeps_a_tasks_pull_requests_and_a_repositorys_not(
    app: Application,
) -> laravel::Result<()> {
    let bob = sign_in(
        &app,
        &Person::new("bob")
            .writes("moyn-dev/kitchen")
            .issues("moyn-dev/kitchen#7")
            .with("heads", "moyn-dev/kitchen#15=issues/7,moyn-dev/kitchen#16=main")
            .with("failing", "moyn-dev/kitchen#15"),
    )
    .await;
    let (record, _) = launched_box("bob", "kitchen", 7).await?;
    let (mut repository, _) = launched_box("bob", "kitchen", 9).await?;
    update!(repository {
        kind: "repo",
        number: None::<u64>,
        branch: "main"
    })
    .await?;

    for machine in [&record.machine, &repository.machine] {
        app.get(format!("/boxes/{machine}/status"))
            .with_cookies_from(&bob)
            .await
            .assert_ok();
    }

    let kept = outcomes().await?;
    assert_eq!(kept.len(), 1, "pull request 16 is no task's");
    assert_eq!((kept[0].number, kept[0].state), (15, PullState::Open));
    assert_eq!(kept[0].branch.as_deref(), Some("issues/7"));
    assert_eq!((kept[0].checks_green, kept[0].changed_lines), (Some(false), Some(150)));

    // It outlives the cache and the Box.
    record.delete().await?;
    app.travel(192.hours());
    assert_eq!(outcomes().await?.len(), 1);

    Ok(())
}

#[laravel::test(app = live_app)]
async fn the_refresh_asks_as_the_app_until_a_tasks_state_is_final(app: Application) -> laravel::Result<()> {
    installed(granted()).await?;
    archived("issues", 7).await?;
    archived("pull", 12).await?;
    let http = github()
        .with(
            "api.github.com/repos/moyn-dev/kitchen/pulls?*",
            json!([
                pull(16, "issues/7-docs", "open", false),
                pull(15, "issues/7", "closed", true),
                pull(14, "main", "open", false)
            ]),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/pulls/15",
            whole(15, "issues/7", "closed", true),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/pulls/16",
            whole(16, "issues/7-docs", "open", false),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/pulls/12",
            whole(12, "fix", "closed", true),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/commits/sha16/check-runs?*",
            json!({"check_runs": [{"status": "completed", "conclusion": "success"}]}),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/commits/sha16/status?*",
            json!({"statuses": []}),
        );

    assert_eq!(task_outcomes::refresh().await?, 2);

    let kept = outcomes().await?;
    let said: Vec<(u64, PullState, Option<bool>, Option<i64>)> = kept
        .iter()
        .map(|pull| (pull.number, pull.state, pull.checks_green, pull.changed_lines))
        .collect();
    assert_eq!(
        said,
        [
            (12, PullState::Merged, None, Some(42)),
            (15, PullState::Merged, None, Some(42)),
            (16, PullState::Open, Some(true), Some(42)),
        ]
    );
    assert_eq!(asked(&http), 6);
    http.assert_sent(|request| {
        request.url().ends_with("/pulls/12")
            && request.header("authorization") == Some(&format!("Bearer {}", support::github_app::BOX_TOKEN))
    });
    assert_eq!(row(12).await?.next_at, None, "it is final");
    assert!(row(7).await?.next_at.is_some(), "16 is open");

    assert_eq!(task_outcomes::refresh().await?, 0, "nothing is due");
    assert_eq!(asked(&http), 6);
    app.travel(169.hours());
    assert_eq!(task_outcomes::refresh().await?, 1);
    // The list, and 16 with its checks: what is final is not asked again.
    assert_eq!(asked(&http), 6 + 4);

    Ok(())
}

#[laravel::test(app = live_app)]
async fn a_run_stays_within_its_budget_and_the_next_one_goes_on(_app: Application) -> laravel::Result<()> {
    installed(granted()).await?;
    for number in 1..=60 {
        archived("pull", number).await?;
    }
    let http = github()
        .with(
            "api.github.com/repos/moyn-dev/kitchen/pulls/*",
            |request: &client::Request| {
                let number: u64 = request.url().rsplit('/').next().unwrap().parse().unwrap();
                client::response().json(whole(number, "fix", "open", false))
            },
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/commits/*/check-runs?*",
            json!({"check_runs": []}),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/commits/*/status?*",
            json!({"statuses": []}),
        );

    task_outcomes::refresh().await?;
    let first = asked(&http);
    assert!(first <= REQUESTS_PER_RUN as usize, "{first}");
    assert_eq!(outcomes().await?.len() as u64, TASKS_PER_RUN);

    task_outcomes::refresh().await?;
    assert!(asked(&http) <= 2 * REQUESTS_PER_RUN as usize);
    assert_eq!(outcomes().await?.len() as u64, 2 * TASKS_PER_RUN);

    Ok(())
}

#[laravel::test(app = live_app)]
async fn a_run_leaves_the_boxes_their_share_of_the_limit(_app: Application) -> laravel::Result<()> {
    installed(granted()).await?;
    archived("pull", 1).await?;
    archived("pull", 2).await?;
    let http = github().with(
        "api.github.com/repos/moyn-dev/kitchen/pulls/*",
        client::response()
            .header("x-ratelimit-remaining", "999")
            .json(whole(1, "fix", "closed", true)),
    );

    assert_eq!(task_outcomes::refresh().await?, 1);
    assert_eq!(asked(&http), 1);
    assert_eq!(row(2).await?.attempts, 0, "it is due in the next run");

    Ok(())
}

#[laravel::test(app = live_app)]
async fn a_rate_limit_stops_every_run_until_it_ends(app: Application) -> laravel::Result<()> {
    installed(granted()).await?;
    archived("pull", 1).await?;
    archived("pull", 2).await?;
    let http = github().with(
        "api.github.com/repos/moyn-dev/kitchen/pulls/*",
        client::response()
            .status(403)
            .header("retry-after", "1800")
            .json(json!({"message": "You have exceeded a secondary rate limit"})),
    );

    assert_eq!(task_outcomes::refresh().await?, 0);
    assert_eq!(asked(&http), 1);
    app.travel(20.minutes());
    assert_eq!(task_outcomes::refresh().await?, 0);
    assert_eq!(asked(&http), 1, "no request before the limit ends");
    app.travel(11.minutes());
    task_outcomes::refresh().await?;
    assert_eq!(asked(&http), 2);
    assert_eq!(outcomes().await?.len(), 0);

    Ok(())
}

#[laravel::test(app = live_app)]
async fn a_github_that_fails_keeps_what_is_known_and_is_asked_later(app: Application) -> laravel::Result<()> {
    installed(granted()).await?;
    for number in 1..=5 {
        archived("pull", number).await?;
    }
    create!(PullOutcome {
        owner: "moyn-dev",
        repo: "kitchen",
        number: 1_u64,
        state: PullState::Open,
        learned_at: laravel::now(),
    })
    .await?;
    let http = github().with(
        "api.github.com/repos/moyn-dev/kitchen/pulls/*",
        client::response().status(502),
    );

    assert_eq!(task_outcomes::refresh().await?, 0);

    assert_eq!(asked(&http), 3, "three failures in a row end the run");
    assert_eq!(outcomes().await?[0].state, PullState::Open);
    let failed = row(1).await?;
    assert_eq!(failed.attempts, 1);
    assert!(failed.next_at.unwrap() > Timestamp::from(laravel::now()) + 1.hour());
    app.travel(10.minutes());
    task_outcomes::refresh().await?;
    assert_eq!(asked(&http), 5, "only the two not asked yet");

    Ok(())
}

#[laravel::test(app = live_app)]
async fn checks_the_app_may_not_read_are_unknown_and_asked_once_a_run(_app: Application) -> laravel::Result<()> {
    installed(granted()).await?;
    archived("pull", 1).await?;
    archived("pull", 2).await?;
    let http = github()
        .with(
            "api.github.com/repos/moyn-dev/kitchen/pulls/1",
            whole(1, "a", "open", false),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/pulls/2",
            whole(2, "b", "open", false),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/commits/*",
            client::response()
                .status(403)
                .json(json!({"message": "Resource not accessible by integration"})),
        );

    assert_eq!(task_outcomes::refresh().await?, 2);

    assert_eq!(asked(&http), 3);
    assert!(outcomes().await?.iter().all(|pull| pull.checks_green.is_none()));

    Ok(())
}

#[laravel::test(app = live_app)]
async fn without_an_app_or_where_it_is_not_installed_nothing_is_asked(_app: Application) -> laravel::Result<()> {
    let http = client::fake()
        .with("api.github.com/app/installations?*", json!([]))
        .prevent_stray_requests();
    archived("pull", 1).await?;
    archived("pull", 2).await?;
    assert_eq!(task_outcomes::refresh().await?, 0);
    http.assert_nothing_sent();

    installed(granted()).await?.delete().await?;
    assert_eq!(task_outcomes::refresh().await?, 0);

    http.assert_sent_count(1);
    assert!(row(2).await?.next_at.unwrap() > Timestamp::from(laravel::now()) + 23.hours());

    Ok(())
}

#[laravel::test(app = live_app)]
async fn a_pull_request_that_reopens_or_follows_up_is_asked_about_again(app: Application) -> laravel::Result<()> {
    installed(granted()).await?;
    archived("issues", 7).await?;
    let http = github()
        .with(
            "api.github.com/repos/moyn-dev/kitchen/pulls?*",
            json!([pull(15, "issues/7", "closed", false)]),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/pulls/15",
            whole(15, "issues/7", "closed", false),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/commits/*/check-runs?*",
            json!({"check_runs": []}),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/commits/*/status?*",
            json!({"statuses": []}),
        );
    task_outcomes::refresh().await?;
    assert_eq!(row(7).await?.next_at, None, "closed is final");

    let repository = "moyn-dev/kitchen".parse().unwrap();
    for (number, branch) in [(15, "issues/7"), (16, "issues/7-more")] {
        let open = |state, day: i64| Learned {
            number,
            branch: Some(branch.into()),
            head_sha: Some("n".into()),
            state,
            checks_green: None,
            changed_lines: Some(3),
            merged_at: None,
            updated_at: Some(Timestamp::from(laravel::now()) + (24 * day).hours()),
        };
        task_outcomes::record(&repository, &open(PullState::Open, 1)).await?;
        let before = asked(&http);
        task_outcomes::refresh().await?;
        assert!(asked(&http) > before, "{number} is open and was not asked about");
        assert!(row(7).await?.next_at.is_some(), "{number} is open");
        // It is asked about for as long as it stays open, at least once a week.
        app.travel(2400.hours());
        let before = asked(&http);
        task_outcomes::refresh().await?;
        assert!(asked(&http) > before);
        assert!(row(7).await?.next_at.unwrap() <= Timestamp::from(laravel::now()) + 169.hours());

        task_outcomes::record(&repository, &open(PullState::Closed, 200)).await?;
        app.travel(169.hours());
        task_outcomes::refresh().await?;
        assert_eq!(row(7).await?.next_at, None, "{number} is closed");
    }

    Ok(())
}

/// The webhook of an older pull request's merge was lost.
#[laravel::test(app = live_app)]
async fn an_open_pull_request_behind_five_newer_ones_is_still_asked_about(_app: Application) -> laravel::Result<()> {
    installed(granted()).await?;
    archived("issues", 7).await?;
    let repository = "moyn-dev/kitchen".parse().unwrap();
    for number in [3, 10] {
        let open = Learned {
            number,
            branch: Some("issues/7".into()),
            head_sha: Some("n".into()),
            state: PullState::Open,
            checks_green: None,
            changed_lines: Some(3),
            merged_at: None,
            updated_at: "2026-12-19T10:00:00Z".parse().ok(),
        };
        task_outcomes::record(&repository, &open).await?;
    }
    // 10 is in the list, behind six newer ones, and 3 is too old for it.
    let mut listed: Vec<Value> = (11..=16)
        .rev()
        .map(|n| pull(n, "issues/7-more", "open", false))
        .collect();
    listed.push(pull(10, "issues/7", "closed", true));
    let _http = github()
        .with("api.github.com/repos/moyn-dev/kitchen/pulls?*", json!(listed))
        .with(
            "api.github.com/repos/moyn-dev/kitchen/pulls/*",
            |request: &client::Request| {
                let number: u64 = request.url().rsplit('/').next().unwrap().parse().unwrap();
                let merged = number <= 10;
                client::response().json(whole(
                    number,
                    "issues/7",
                    if merged { "closed" } else { "open" },
                    merged,
                ))
            },
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/commits/*/check-runs?*",
            json!({"check_runs": []}),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/commits/*/status?*",
            json!({"statuses": []}),
        );

    task_outcomes::refresh().await?;

    let merged: Vec<(u64, Option<i64>)> = outcomes()
        .await?
        .iter()
        .filter(|pull| pull.state == PullState::Merged)
        .map(|pull| (pull.number, pull.changed_lines))
        .collect();
    assert_eq!(merged, [(3, Some(42)), (10, Some(42))]);

    Ok(())
}

/// The App does not ask for the checks; an operator may add them.
#[laravel::test(app = live_app)]
async fn the_token_may_read_checks_where_the_installation_has_granted_them(_app: Application) -> laravel::Result<()> {
    for (more, asks) in [(None, false), (Some("read"), true)] {
        let mut permissions = granted();
        if let Some(level) = more {
            (permissions["checks"], permissions["statuses"]) = (json!(level), json!(level));
        }
        let mut installation = installed(granted()).await?;
        update!(installation {
            permissions: app::models::Permissions(serde_json::from_value(permissions).unwrap())
        })
        .await?;
        let repository = if asks { "moyn-dev/other" } else { "moyn-dev/kitchen" };
        let http = client::fake().with(MINT_PATH, minted(granted()));

        app::actions::github_app::installation_token(&repository.parse().unwrap())
            .await?
            .expect("a token");

        let sent = http.sent();
        let asked = sent.last().unwrap().data()["permissions"].clone();
        assert_eq!(asked["checks"], if asks { json!("read") } else { Value::Null });
        assert_eq!(asked["statuses"], asked["checks"]);
        assert_eq!(asked["contents"], "read");
    }

    Ok(())
}

/// The review of #549: the task took the branch of the Box launched last, so launching an issue's
/// second Box (#547) moved it onto that Box's branch and the first Box's pull request was no
/// longer the task's. The task keeps the first Box's branch and counts every Box's pull requests.
#[laravel::test(app = live_app)]
async fn an_issues_task_keeps_its_first_boxs_branch_and_counts_every_boxs_pull_requests(
    app: Application,
) -> laravel::Result<()> {
    installed(granted()).await?;
    let first = archived("issues", 7).await?;
    app.travel(1.hours());
    create!(BoxRecord {
        machine: "lena-kitchen-7-i2",
        user_id: first.user_id,
        owner: "moyn-dev",
        repo: "kitchen",
        kind: "issues",
        number: 7_u64,
        branch: "box/lena-kitchen-7-i2",
        launched_at: laravel::now(),
        instance: 2_u32,
    })
    .await?;
    let _http = github()
        .with(
            "api.github.com/repos/moyn-dev/kitchen/pulls?*",
            json!([
                pull(21, "box/lena-kitchen-7-i2", "open", false),
                pull(15, "issues/7", "open", false),
                pull(14, "main", "open", false)
            ]),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/pulls/15",
            whole(15, "issues/7", "open", false),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/pulls/21",
            whole(21, "box/lena-kitchen-7-i2", "open", false),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/commits/*/check-runs?*",
            json!({"check_runs": []}),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/commits/*/status?*",
            json!({"statuses": []}),
        );

    assert_eq!(task_outcomes::refresh().await?, 1);
    assert_eq!(row(7).await?.branch, "issues/7");
    let kept: Vec<(u64, Option<i64>)> = outcomes()
        .await?
        .iter()
        .map(|pull| (pull.number, pull.changed_lines))
        .collect();
    assert_eq!(kept, [(15, Some(42)), (21, Some(42))]);

    Ok(())
}
