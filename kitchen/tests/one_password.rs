//! Repository secrets from the Kitchen's 1Password vault (ADR-0002, #379). `op` and `sc` are
//! stand-ins run as real processes (`tests/fixtures/stand-in-op.sh` and `stand-in-sc.sh`), so a
//! test sees the environment the Kitchen gives `op` and what the Box read on stdin. GitHub is
//! simulated.

mod support;

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::{env, fs, process as os};

use app::models::{Job, JobLine, JobState};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use support::cli::*;

const VAULT: &str = "kitchen-secrets";
const OP_TOKEN: &str = "ops_TheKitchensServiceAccountToken0123456789";
const BOX: &str = "bob-kitchen-7";
const PAGE: &str = "/moyn-dev/kitchen/secrets";
const PAGE_URL: &str = "https://kitchen.example.dev/moyn-dev/kitchen/secrets";
const FROM_1PASSWORD: &str = "sk-live-From1Password-0123456789";
const STORED: &str = "sk-live-StoredInTheKitchen-0123456789";

const ASKS: &str = r#"
[secrets.API_KEY]
description = "the key of the test API"
required = true
[secrets.MIRROR_TOKEN]
description = "a token for the mirror"
required = false
"#;

const LISTED_ASKS: &str = r#"
[secrets.API_KEY]
description = "the key of the test API"
required = true
[secrets.MIRROR_TOKEN]
description = "a token for the mirror"
required = false
[secrets.SENTRY_DSN]
description = "where errors go"
required = false
"#;

const CLI_SECRETS: &str = "/api/cli/repositories/moyn-dev/kitchen/secrets";

/// The stand-in `sc` and `op`, linked into a directory of their own, which holds their state.
/// The links, and not copies: a file this process has just written cannot be run while another
/// of its threads forks.
struct StandIns {
    dir: PathBuf,
}

impl StandIns {
    fn dir() -> PathBuf {
        env::temp_dir().join(format!("kitchen-one-password-{}", os::id()))
    }

    fn prepared() -> PathBuf {
        let dir = Self::dir();
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("a directory for the stand-ins");
        let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        std::os::unix::fs::symlink(fixtures.join("stand-in-sc.sh"), dir.join("sc")).expect("a link to the stand-in sc");
        std::os::unix::fs::symlink(fixtures.join("stand-in-op.sh"), dir.join("op")).expect("a link to the stand-in op");
        fs::write(dir.join("vault"), VAULT).expect("the vault's name");
        fs::write(
            dir.join("box-output"),
            format!(
                "API_KEY is {FROM_1PASSWORD}\n== 4. box\nThread path: /threads/abc\n== 5. pairing\n\
                 Pairing URL: http://0.0.0.0:3773/pair#token=ghu_PairingToken1234567890\n\
                 App link: t3code://pair?token=ghu_PairingToken1234567890\n"
            ),
        )
        .expect("the Box's output");

        dir
    }

    fn of_this_test() -> Self {
        Self { dir: Self::dir() }
    }

    fn write(&self, name: &str, text: &str) {
        fs::write(self.dir.join(name), text).expect("a stand-in's file");
    }

    /// The vault's items: `(id, title)`.
    fn items(&self, items: &[(&str, &str)]) {
        let listed: Vec<Value> = items
            .iter()
            .map(|(id, title)| json!({ "id": id, "title": title, "vault": { "id": "v1", "name": VAULT } }))
            .collect();
        self.write("items.json", &Value::Array(listed).to_string());
    }

    /// The fields of the item `id`: `(label, value)`, each in a section of its own.
    fn fields(&self, id: &str, fields: &[(&str, &str)]) {
        let fields: Vec<Value> = fields
            .iter()
            .enumerate()
            .map(|(at, (label, value))| {
                json!({ "id": format!("f{at}"), "type": "CONCEALED", "label": label, "value": value,
                        "section": { "id": format!("s{at}") } })
            })
            .collect();
        self.write(
            &format!("item-{id}.json"),
            &json!({ "id": id, "title": "moyn-dev/kitchen", "fields": fields }).to_string(),
        );
    }

    /// One item for the repository, with its id and these fields.
    fn item(&self, fields: &[(&str, &str)]) {
        let id = kitchen_id();
        let mut all = vec![("github-repository-id", id.as_str())];
        all.extend_from_slice(fields);
        self.items(&[("kitchenitem", "moyn-dev/kitchen"), ("otheritem", "moyn-dev/other")]);
        self.fields("kitchenitem", &all);
    }

    /// Every call of `op` fails, and says `why` and the token it was given.
    fn fail(&self, why: &str) {
        self.write("fail", why);
    }

    fn answer_again(&self) {
        let _ = fs::remove_file(self.dir.join("fail"));
    }

    /// Every call of `op` waits a minute before it answers.
    fn stall(&self) {
        self.write("stall", "");
    }

    fn calls(&self) -> Vec<String> {
        fs::read_to_string(self.dir.join("calls"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// The names in the environment of every call of `op`.
    fn environment(&self) -> BTreeSet<String> {
        fs::read_to_string(self.dir.join("env"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn box_stdin(&self) -> String {
        fs::read_to_string(self.dir.join("box-stdin")).unwrap_or_default()
    }

    fn created(&self) -> bool {
        self.dir.join("created").exists()
    }
}

fn kitchen_id() -> String {
    app::testing::repository("moyn-dev/kitchen").id().to_string()
}

fn with_stand_ins(one_password: bool) -> Application {
    let dir = StandIns::prepared();
    let mut builder = kitchen().with_envs([
        ("KITCHEN_SC_BIN", dir.join("sc").display().to_string()),
        ("KITCHEN_OP_BIN", dir.join("op").display().to_string()),
    ]);
    if one_password {
        builder = builder.with_envs([
            ("KITCHEN_1PASSWORD_VAULT", VAULT),
            ("KITCHEN_1PASSWORD_TOKEN", OP_TOKEN),
        ]);
    }

    builder.create()
}

fn one_password_app() -> Application {
    with_stand_ins(true)
}

fn app_without_1password() -> Application {
    with_stand_ins(false)
}

fn alice() -> Person {
    Person::new("alice")
        .administers("moyn-dev/kitchen")
        .with("kitchen_setup", ASKS)
}

/// Alice administers the repository, whose file asks for one more secret than `ASKS`.
fn alice_listing() -> Person {
    Person::new("alice")
        .administers("moyn-dev/kitchen")
        .with("kitchen_setup", LISTED_ASKS)
}

fn bob(access: &'static str) -> Person {
    Person::new("bob")
        .with(access, "moyn-dev/kitchen")
        .issues("moyn-dev/kitchen#7")
        .with("kitchen_setup", ASKS)
}

async fn store(app: &Application, name: &str, value: &str) {
    let alice = sign_in(app, &alice()).await;
    app.post(PAGE)
        .with_cookies_from(&alice)
        .form([("name", name), ("value", value)])
        .await
        .assert_redirect_to(PAGE);
}

/// Bob launches a Box for issue 7 with `access` to the repository, and the job ends.
async fn launch_as_bob(app: &Application, access: &'static str) -> laravel::Result<(TestResponse, Job)> {
    let bob = sign_in(app, &bob(access)).await;
    let launched = app.post("/moyn-dev/kitchen/issues/7").with_cookies_from(&bob).await;
    let job = Job::query().order_by(Job::id.desc()).first().await?.expect("a job");

    Ok((launched, job))
}

async fn job_lines() -> laravel::Result<String> {
    let lines = JobLine::query().order_by(JobLine::id.asc()).get().await?;

    Ok(lines.into_iter().map(|line| line.text + "\n").collect())
}

#[laravel::test(app = app_without_1password)]
async fn a_kitchen_without_a_vault_and_a_token_reads_no_1password(app: Application) -> laravel::Result<()> {
    let stand_ins = StandIns::of_this_test();
    stand_ins.item(&[("API_KEY", FROM_1PASSWORD)]);

    let (_, job) = launch_as_bob(&app, "write").await?;

    assert_eq!(job.state, JobState::Failed);
    assert_eq!(
        job.failure.as_deref(),
        Some(
            format!(
                "moyn-dev/kitchen needs the secret API_KEY, which has no value. An admin of the repository sets it \
                 at {PAGE_URL}. Nothing was created or changed."
            )
            .as_str()
        )
    );
    let log = job_lines().await?;
    assert!(log.contains("secret API_KEY: required, and it has no value\n"), "{log}");
    assert!(!stand_ins.created());

    let browser = sign_in(&app, &alice()).await;
    app.get(PAGE)
        .with_cookies_from(&browser)
        .await
        .assert_ok()
        .assert_inertia()
        .equals("one_password", Value::Null)
        .missing("asked.0.one_password")
        .etc();
    let token = cli_token(&app, &alice()).await;
    let listed = get(&app, &token, CLI_SECRETS).await;
    listed.assert_ok();
    assert_eq!(
        listed.json()["asked"][0],
        json!({ "name": "API_KEY", "description": "the key of the test API", "required": true, "value": null })
    );
    assert_eq!(stand_ins.calls(), Vec::<String>::new());

    Ok(())
}

#[laravel::test(app = one_password_app)]
async fn a_stored_value_wins_and_op_does_not_run_when_every_name_has_one(app: Application) -> laravel::Result<()> {
    let stand_ins = StandIns::of_this_test();
    stand_ins.item(&[
        ("API_KEY", FROM_1PASSWORD),
        ("MIRROR_TOKEN", "mirror-From1Password-0123"),
    ]);
    store(&app, "API_KEY", STORED).await;
    store(&app, "MIRROR_TOKEN", "mirror-StoredInTheKitchen-0123").await;

    let (_, job) = launch_as_bob(&app, "write").await?;

    assert_eq!(job.state, JobState::Done, "{:?}", job.failure);
    let stdin = stand_ins.box_stdin();
    assert!(stdin.contains(&format!("API_KEY={STORED}\n")), "{stdin}");
    assert!(
        stdin.contains("MIRROR_TOKEN=mirror-StoredInTheKitchen-0123\n"),
        "{stdin}"
    );
    assert!(!stdin.contains("From1Password"), "{stdin}");
    assert_eq!(stand_ins.calls(), Vec::<String>::new());
    app.assert_database_count("given_secrets", 2).await;
    app.assert_database_missing("given_secrets", json!({ "source": "1password" }))
        .await;

    Ok(())
}

#[laravel::test(app = one_password_app)]
async fn a_value_from_1password_reaches_the_box_and_no_job_line(app: Application) -> laravel::Result<()> {
    let stand_ins = StandIns::of_this_test();
    stand_ins.item(&[("API_KEY", FROM_1PASSWORD), ("DEPLOY_KEY", "a-field-nobody-asks-for")]);

    let (launched, job) = launch_as_bob(&app, "write").await?;

    assert_eq!(job.state, JobState::Done, "{:?}", job.failure);
    let stdin = stand_ins.box_stdin();
    assert!(stdin.contains(&format!("API_KEY={FROM_1PASSWORD}\n")), "{stdin}");
    assert!(!stdin.contains("MIRROR_TOKEN="), "{stdin}");
    assert!(!stdin.contains("DEPLOY_KEY"), "{stdin}");
    assert!(!stdin.contains(OP_TOKEN), "{stdin}");

    let log = job_lines().await?;
    assert!(log.contains("secret API_KEY: set, from 1Password\n"), "{log}");
    assert!(
        log.contains(
            "secret MIRROR_TOKEN: optional, and it has no value, so the Box goes without it. The 1Password item \
             moyn-dev/kitchen has no field MIRROR_TOKEN.\n"
        ),
        "{log}"
    );
    // The Box printed the value it was handed.
    assert!(log.contains("API_KEY is [redacted]\n"), "{log}");
    assert!(!log.contains(FROM_1PASSWORD), "{log}");
    app.get(format!("/jobs/{}", job.id))
        .with_cookies_from(&launched)
        .await
        .assert_ok()
        .assert_dont_see(FROM_1PASSWORD);

    assert_eq!(
        stand_ins.calls(),
        [
            format!("item list --vault {VAULT} --format json"),
            format!("item get kitchenitem --vault {VAULT} --reveal --format json"),
        ]
    );
    assert_eq!(
        stand_ins.environment(),
        BTreeSet::from(["OP_CACHE", "OP_CONFIG_DIR", "OP_SERVICE_ACCOUNT_TOKEN"].map(str::to_owned))
    );
    app.assert_database_count("given_secrets", 1).await;
    app.assert_database_has("given_secrets", json!({ "machine": BOX, "source": "1password" }))
        .await;
    app.assert_database_missing("given_secrets", json!({ "value": FROM_1PASSWORD }))
        .await;

    Ok(())
}

/// ADR-0002, decision 5: without the read, the Kitchen could not tell a name that 1Password holds
/// from one without a value, and a reader's Launch would stop on it.
#[laravel::test(app = one_password_app)]
async fn a_reader_gets_a_box_without_the_value_from_1password_and_no_stop(app: Application) -> laravel::Result<()> {
    let stand_ins = StandIns::of_this_test();
    stand_ins.item(&[("API_KEY", FROM_1PASSWORD)]);

    let (_, job) = launch_as_bob(&app, "read").await?;

    assert_eq!(job.state, JobState::Done, "{:?}", job.failure);
    let stdin = stand_ins.box_stdin();
    assert!(stdin.lines().any(|line| line.starts_with("GH_TOKEN=")), "{stdin}");
    assert!(!stdin.contains("API_KEY="), "{stdin}");
    assert!(!stdin.contains(FROM_1PASSWORD), "{stdin}");

    let log = job_lines().await?;
    assert!(
        log.contains(
            "secret API_KEY: not handed to the Box. That takes write access to moyn-dev/kitchen, which the \
             launcher does not have.\n"
        ),
        "{log}"
    );
    assert!(!log.contains("API_KEY: required"), "{log}");
    // The Box prints the value from a file an earlier Launch wrote, and every reader sees the log.
    assert!(log.contains("API_KEY is [redacted]\n"), "{log}");
    assert!(!log.contains(FROM_1PASSWORD), "{log}");
    assert_eq!(stand_ins.calls().len(), 2);
    app.assert_database_count("given_secrets", 0).await;

    Ok(())
}

#[laravel::test(app = one_password_app)]
async fn a_required_name_stops_the_launch_when_1password_does_not_answer(app: Application) -> laravel::Result<()> {
    let stand_ins = StandIns::of_this_test();
    stand_ins.item(&[("API_KEY", FROM_1PASSWORD)]);
    stand_ins.fail("You have hit a rate limit");

    let (launched, job) = launch_as_bob(&app, "write").await?;

    assert_eq!(job.state, JobState::Failed);
    assert_eq!(
        job.failure.as_deref(),
        Some(
            format!(
                "moyn-dev/kitchen needs the secret API_KEY, which has no value. 1Password did not answer: op failed: \
                 You have hit a rate limit for the token [redacted]. Launch again when 1Password answers, or an \
                 admin of the repository sets a value at {PAGE_URL}. Nothing was created or changed."
            )
            .as_str()
        )
    );
    assert!(!stand_ins.created());
    assert_eq!(stand_ins.calls(), [format!("item list --vault {VAULT} --format json")]);

    let log = job_lines().await?;
    assert!(
        log.contains("secret API_KEY: required, and it has no value. 1Password did not answer: op failed:"),
        "{log}"
    );
    assert!(!log.contains(OP_TOKEN), "{log}");
    app.get(format!("/jobs/{}", job.id))
        .with_cookies_from(&launched)
        .await
        .assert_ok()
        .assert_dont_see(OP_TOKEN);
    app.assert_database_count("given_secrets", 0).await;

    Ok(())
}

/// ADR-0002, decision 7: each reason 1Password gives no value is a missing value, and the stop
/// names it. The item's values never reach the log.
#[laravel::test(app = one_password_app)]
async fn each_reason_1password_gives_no_value_is_named(app: Application) -> laravel::Result<()> {
    type Vault = fn(&StandIns);
    let id = kitchen_id();
    let cases: [(&str, Vault, String); 8] = [
        (
            "no item",
            |vault| vault.items(&[("otheritem", "moyn-dev/other")]),
            "The Kitchen's 1Password vault has no item titled moyn-dev/kitchen.".to_owned(),
        ),
        (
            "two items of the title",
            |vault| {
                vault.item(&[("API_KEY", FROM_1PASSWORD)]);
                vault.items(&[("kitchenitem", "moyn-dev/kitchen"), ("again", "Moyn-Dev/Kitchen")]);
            },
            "The Kitchen's 1Password vault has more than one item titled moyn-dev/kitchen, so none counts.".to_owned(),
        ),
        (
            "no id",
            |vault| {
                vault.items(&[("kitchenitem", "moyn-dev/kitchen")]);
                vault.fields("kitchenitem", &[("API_KEY", FROM_1PASSWORD)]);
            },
            "The 1Password item moyn-dev/kitchen has no field github-repository-id, so it counts for no repository."
                .to_owned(),
        ),
        (
            "two ids",
            |vault| {
                let id = kitchen_id();
                vault.items(&[("kitchenitem", "moyn-dev/kitchen")]);
                vault.fields(
                    "kitchenitem",
                    &[
                        ("github-repository-id", id.as_str()),
                        ("github-repository-id", id.as_str()),
                        ("API_KEY", FROM_1PASSWORD),
                    ],
                );
            },
            "The 1Password item moyn-dev/kitchen has more than one field github-repository-id, so it counts for no \
             repository."
                .to_owned(),
        ),
        (
            "another repository's id",
            |vault| {
                vault.items(&[("kitchenitem", "moyn-dev/kitchen")]);
                vault.fields(
                    "kitchenitem",
                    &[("github-repository-id", "1"), ("API_KEY", FROM_1PASSWORD)],
                );
            },
            format!(
                "The 1Password item moyn-dev/kitchen is for another repository: its github-repository-id is not \
                 {id}, GitHub's id of moyn-dev/kitchen."
            ),
        ),
        (
            "no field",
            |vault| vault.item(&[("MIRROR_TOKEN", "mirror-From1Password-0123")]),
            "The 1Password item moyn-dev/kitchen has no field API_KEY.".to_owned(),
        ),
        (
            "two fields of the name",
            |vault| {
                vault.item(&[
                    ("API_KEY", FROM_1PASSWORD),
                    ("API_KEY", "sk-live-AnotherValue-0123456789"),
                ])
            },
            "The 1Password item moyn-dev/kitchen has more than one field API_KEY, so none counts.".to_owned(),
        ),
        (
            "a value the log could not hide",
            |vault| vault.item(&[("API_KEY", "short-1")]),
            "The field API_KEY of the 1Password item moyn-dev/kitchen needs at least 8 characters on each line, so \
             a Launch's log can hide it."
                .to_owned(),
        ),
    ];

    for (case, vault, why) in cases {
        let stand_ins = StandIns::of_this_test();
        vault(&stand_ins);

        let (_, job) = launch_as_bob(&app, "write").await?;

        assert_eq!(job.state, JobState::Failed, "{case}");
        let failure = job.failure.unwrap_or_default();
        assert_eq!(
            failure,
            format!(
                "moyn-dev/kitchen needs the secret API_KEY, which has no value. {why} An admin of the repository \
                 sets it at {PAGE_URL}, or it is set in the Kitchen's 1Password vault. Nothing was created or \
                 changed."
            ),
            "{case}"
        );
        assert!(!stand_ins.created(), "{case}");
    }
    let log = job_lines().await?;
    for value in [
        FROM_1PASSWORD,
        "short-1",
        "sk-live-AnotherValue",
        "mirror-From1Password",
    ] {
        assert!(!log.contains(value), "{log}");
    }
    app.assert_database_count("given_secrets", 0).await;

    Ok(())
}

/// ADR-0002, decisions 4 and 9: the page and `sc kitchen secret list` show where each value comes
/// from, from the labels of the item, and read 1Password at most once in five minutes for a
/// repository.
#[laravel::test(app = one_password_app)]
async fn the_page_and_sc_show_where_each_value_comes_from(app: Application) -> laravel::Result<()> {
    let stand_ins = StandIns::of_this_test();
    stand_ins.item(&[
        ("API_KEY", FROM_1PASSWORD),
        ("MIRROR_TOKEN", "mirror-From1Password-0123"),
    ]);
    store(&app, "MIRROR_TOKEN", "mirror-StoredInTheKitchen-0123").await;
    let alice = sign_in(&app, &alice_listing()).await;

    let page = app.get(PAGE).with_cookies_from(&alice).await;
    page.assert_ok()
        .assert_dont_see(FROM_1PASSWORD)
        .assert_dont_see("mirror-From1Password");
    page.assert_inertia()
        .component("RepositorySecrets/Index")
        .equals(
            "one_password",
            json!({
                "vault": VAULT,
                "title": "moyn-dev/kitchen",
                "id_label": "github-repository-id",
                "repository_id": app::testing::repository("moyn-dev/kitchen").id(),
            }),
        )
        .equals("asked.0.name", "API_KEY")
        .equals("asked.0.value", Value::Null)
        .equals("asked.0.one_password", json!({ "state": "holds" }))
        .equals("asked.1.name", "MIRROR_TOKEN")
        .equals("asked.1.value.set_by", "alice")
        .equals("asked.1.one_password", json!({ "state": "holds" }))
        .equals("asked.2.name", "SENTRY_DSN")
        .equals(
            "asked.2.one_password",
            json!({ "state": "lacks", "why": "The 1Password item moyn-dev/kitchen has no field SENTRY_DSN." }),
        )
        .etc();

    let token = cli_token(&app, &alice_listing()).await;
    let listed = get(&app, &token, CLI_SECRETS).await;
    listed.assert_ok().assert_dont_see(FROM_1PASSWORD);
    let asked = &listed.json()["asked"];
    assert_eq!(
        asked[0],
        json!({ "name": "API_KEY", "description": "the key of the test API", "required": true, "value": null,
                "one_password": { "state": "holds" } })
    );
    assert_eq!(asked[1]["one_password"], json!({ "state": "holds" }));
    assert_eq!(asked[1]["value"]["set_by"], "alice");
    assert_eq!(
        asked[2]["one_password"],
        json!({ "state": "lacks", "why": "The 1Password item moyn-dev/kitchen has no field SENTRY_DSN." })
    );
    assert!(listed.json().get("one_password").is_none(), "{}", listed.json());

    // The page and `sc` read 1Password once for both.
    assert_eq!(stand_ins.calls().len(), 2);
    app.travel(4.minutes());
    app.get(PAGE).with_cookies_from(&alice).await.assert_ok();
    assert_eq!(stand_ins.calls().len(), 2);
    app.travel(2.minutes());
    app.get(PAGE).with_cookies_from(&alice).await.assert_ok();
    assert_eq!(stand_ins.calls().len(), 4);

    // A Launch never reads from the page's answer.
    stand_ins.fail("You have hit a rate limit");
    let (_, job) = launch_as_bob(&app, "write").await?;
    assert_eq!(job.state, JobState::Failed);
    assert_eq!(stand_ins.calls().len(), 5);

    Ok(())
}

#[laravel::test(app = one_password_app)]
async fn the_page_says_when_1password_did_not_answer(app: Application) -> laravel::Result<()> {
    let stand_ins = StandIns::of_this_test();
    stand_ins.item(&[("API_KEY", FROM_1PASSWORD)]);
    stand_ins.fail("You have hit a rate limit");
    let alice = sign_in(&app, &alice()).await;
    let unanswered = json!({
        "state": "unanswered",
        "why": "1Password did not answer: op failed: You have hit a rate limit for the token [redacted].",
    });

    let page = app.get(PAGE).with_cookies_from(&alice).await;
    page.assert_ok().assert_dont_see(OP_TOKEN);
    page.assert_inertia()
        .equals("asked.0.one_password", unanswered.clone())
        .equals("asked.1.one_password", unanswered.clone())
        .etc();
    assert_eq!(stand_ins.calls().len(), 1);

    // The failure counts as the read of five minutes too: the pages do not spend what the
    // Launches need.
    stand_ins.answer_again();
    app.get(PAGE)
        .with_cookies_from(&alice)
        .await
        .assert_inertia()
        .equals("asked.0.one_password", unanswered)
        .etc();
    app.travel(6.minutes());
    app.get(PAGE)
        .with_cookies_from(&alice)
        .await
        .assert_inertia()
        .equals("asked.0.one_password", json!({ "state": "holds" }))
        .etc();

    Ok(())
}

/// The page's read has ten seconds for both calls, and the page renders inside its route's 30
/// seconds. Takes ten seconds: `cargo test --test one_password -- --ignored`.
#[laravel::test(app = one_password_app)]
#[ignore = "waits ten seconds for op"]
async fn a_page_whose_read_runs_out_of_time_still_renders(app: Application) -> laravel::Result<()> {
    let stand_ins = StandIns::of_this_test();
    stand_ins.item(&[("API_KEY", FROM_1PASSWORD)]);
    stand_ins.stall();
    let alice = sign_in(&app, &alice()).await;

    let started = std::time::Instant::now();
    let page = app.get(PAGE).with_cookies_from(&alice).await;

    assert!(
        started.elapsed() < std::time::Duration::from_secs(15),
        "{:?}",
        started.elapsed()
    );
    page.assert_ok()
        .assert_inertia()
        .equals(
            "asked.0.one_password",
            json!({ "state": "unanswered", "why": "1Password did not answer: op gave no answer within 10 seconds." }),
        )
        .etc();

    Ok(())
}
