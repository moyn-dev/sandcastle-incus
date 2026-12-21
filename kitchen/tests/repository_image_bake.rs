//! Repository images (#395): the bake.

mod support;

use std::sync::{Arc, Mutex};

use app::actions::repository_image::{self, RepositoryImage};
use app::models::{Job, JobKind, JobLine, JobState, RepositorySecret, User};
use laravel::http::client;
use laravel::model::create;
use laravel::process::{self, Invocation, ProcessFake};
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use support::github_app::*;

const PROJECT: &str = "/sc/acme/boxes";
const ALIAS: &str = "kitchen-repo-moyn-dev-kitchen";
/// `repository_image::bake_machine` of `moyn-dev/kitchen`: no dash, so no Box has the name.
const BAKE: &str = "bakemoyndevkitchen6797f9cc";
const PREVIOUS: &str = "kitchen-repo-moyn-dev-kitchen-20261201-000000";
const OLDER: &str = "kitchen-repo-moyn-dev-kitchen-20261101-000000";
const API_KEY: &str = "api-key-value-12345678";
const KITCHEN_SETUP: &str = "[secrets.API_KEY]\ndescription = \"x\"\nrequired = true\n";
const MISE: &str = "[tools]\nnode = \"24\"\n";

fn live_app() -> Application {
    app::testing::configure()
        .with_envs([
            ("APP_URL", "https://kitchen.example.dev"),
            ("KITCHEN_GITHUB_ORG", "moyn-dev"),
            ("KITCHEN_SC_BIN", "sc"),
            ("KITCHEN_LAUNCH_PROJECT", PROJECT),
            ("GITHUB_CLIENT_ID", "Iv23-kitchen"),
            ("GITHUB_CLIENT_SECRET", "kitchen-secret"),
            ("KITCHEN_REPOSITORY_IMAGES", "true"),
        ])
        .create()
}

/// What the fake Launch Project holds: its Machines, and its image aliases as `name`,
/// `fingerprint`, `description`, which `sc image save` adds to.
#[derive(Clone, Default)]
struct Project {
    machines: Arc<Mutex<Vec<String>>>,
    aliases: Arc<Mutex<Vec<(String, String, String)>>>,
}

impl Project {
    /// The Box image alone.
    fn new() -> Self {
        let project = Self::default();
        project.alias("kitchen-box-latest", "feedface", "");

        project
    }

    /// The Box image, and an image of `moyn-dev/kitchen` with the build before it.
    fn with_an_image() -> Self {
        let project = Self::new();
        let old = RepositoryImage {
            alias: ALIAS.to_owned(),
            repository: REPOSITORY_ID,
            build: PREVIOUS.to_owned(),
            base: "feedface".to_owned(),
            setup: repository_image::setup_hash(None, None),
            secrets: repository_image::secrets_hash([]),
            siblings: Vec::new(),
        };
        project.alias(OLDER, "01d", "");
        project.alias(PREVIOUS, "0ld", "");
        project.alias(ALIAS, "0ld", &old.description());

        project
    }

    fn alias(&self, name: &str, fingerprint: &str, description: &str) {
        self.aliases
            .lock()
            .unwrap()
            .push((name.to_owned(), fingerprint.to_owned(), description.to_owned()));
    }

    /// `sc image alias list --json`.
    fn listed(&self) -> String {
        self.aliases
            .lock()
            .unwrap()
            .iter()
            .map(|(name, fingerprint, description)| {
                json!({ "name": name, "fingerprint": fingerprint, "description": description })
            })
            .collect::<Value>()
            .to_string()
    }

    fn listing(&self) -> String {
        let entries: Vec<Value> = self
            .machines
            .lock()
            .unwrap()
            .iter()
            .map(|name| json!({ "name": name, "kind": "machine", "state": "running" }))
            .collect();

        json!({ "listings": [{ "path": PROJECT, "level": "project", "entries": entries }] }).to_string()
    }
}

/// The Box's output of a bake that goes well.
fn baked() -> String {
    "== 4. box\n-- repo: clone moyn-dev/kitchen\n   done 3s\n== 5. generalize\n-- generalize: forget the launch\n   done 0s\n"
        .to_owned()
}

/// A fake `sc` for a bake. Commands that match `failing` exit 1.
fn sc(project: &Project, on_box: impl Into<process::FakeHandler>, failing: &[&str]) -> ProcessFake {
    let mut fake = process::fake();
    for pattern in failing {
        fake = fake.with(
            pattern,
            process::result().error_output("Error: it failed\n").exit_code(1),
        );
    }
    let (listed, aliased, created, saved, deleted) = (
        project.clone(),
        project.clone(),
        project.clone(),
        project.clone(),
        project.clone(),
    );

    fake.with("sc ls --json *", move |_: &Invocation| {
        process::result().output(listed.listing())
    })
    .with("sc image alias list *", move |_: &Invocation| {
        process::result().output(aliased.listed())
    })
    .with("sc create *", move |_: &Invocation| {
        created.machines.lock().unwrap().push(BAKE.to_owned());
        process::result().output("Machine created.\n")
    })
    .with(format!("sc connect -q {PROJECT}/{BAKE} -- true").as_str(), "")
    .with("sc connect -q * tar -x -C *", "")
    .with("sc connect -q *box.sh secrets*", on_box)
    .with("sc stop *", "")
    .with("sc image save *", move |process: &Invocation| {
        let build = process.command().rsplit(' ').next().unwrap_or_default().to_owned();
        saved.alias(&build, "0new", "");
        process::result().output("Saved image\n")
    })
    .with("sc image alias set *", "")
    .with("sc image rm *", "")
    .with("sc delete *", move |_: &Invocation| {
        deleted.machines.lock().unwrap().clear();
        process::result()
    })
    .prevent_stray_processes()
}

/// GitHub as the Kitchen's own App sees `moyn-dev/kitchen`, whose `kitchen-setup.toml` asks for
/// one secret.
fn github() -> client::HttpFake {
    github_with_setup(KITCHEN_SETUP)
}

fn github_with_setup(setup: &'static str) -> client::HttpFake {
    client::fake()
        .with(MINT_PATH, mints_among(&[(REPOSITORY_ID, "moyn-dev/kitchen")]))
        .with("api.github.com/repos/moyn-dev/kitchen", a_writer())
        .with(
            "api.github.com/repos/moyn-dev/kitchen/contents/kitchen-setup.toml",
            client::response().body(setup),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/contents/mise.toml",
            client::response().body(MISE),
        )
        .prevent_stray_requests()
}

/// A bake of `moyn-dev/kitchen` started by a person. The test queue is sync, so it runs where it
/// is dispatched.
async fn bake() -> laravel::Result<Job> {
    installed(granted()).await?;
    let admin = User::factory().create().await?;
    create!(RepositorySecret {
        repository_id: Some(REPOSITORY_ID),
        owner: "moyn-dev",
        repo: "kitchen",
        name: "API_KEY",
        value: API_KEY,
        set_by: admin.id,
        set_at: laravel::now(),
    })
    .await?;
    let user = User::factory().create().await?;
    let job = repository_image::bake(&"moyn-dev/kitchen".parse()?, &user)
        .await?
        .expect("a bake starts");

    Job::find_or_fail(job.id).await
}

fn commands(processes: &ProcessFake) -> Vec<String> {
    processes
        .ran()
        .iter()
        .map(|process| process.command().to_owned())
        .collect()
}

async fn stored_log() -> laravel::Result<String> {
    let lines = JobLine::query().order_by(JobLine::id.asc()).get().await?;

    Ok(lines.into_iter().map(|line| line.text + "\n").collect())
}

#[laravel::test(app = live_app)]
async fn an_invalid_inline_image_still_skips_a_legacy_bake(_app: Application) -> laravel::Result<()> {
    let _http = github_with_setup("image = { dockerfile = '../Dockerfile' }\n");
    let processes = sc(&Project::with_an_image(), baked(), &[]);

    let job = bake().await?;

    assert_eq!(job.state, JobState::Done, "{:?}", job.failure);
    assert!(stored_log().await?.contains("skipped"));
    assert!(commands(&processes).iter().all(|command| command.starts_with("sc ls ")));
    Ok(())
}

#[laravel::test(app = live_app)]
async fn a_manual_bake_skips_a_dockerfile_image_before_reading_legacy_setup(_app: Application) -> laravel::Result<()> {
    let http = github_with_setup("[image]\ndockerfile = 'Dockerfile'\n[setup]\napt = 42\n");
    let processes = sc(&Project::with_an_image(), baked(), &[]);

    let job = bake().await?;

    assert_eq!(job.state, JobState::Done, "{:?}", job.failure);
    http.assert_not_sent(|request| request.url().contains("/contents/mise.toml"));
    http.assert_not_sent(|request| is_box_mint(request, REPOSITORY_ID, &box_write()));
    assert!(
        stored_log()
            .await?
            .contains("sc kitchen image rebuild moyn-dev/kitchen")
    );
    assert!(commands(&processes).iter().all(|command| command.starts_with("sc ls ")));
    Ok(())
}

#[laravel::test(app = live_app)]
async fn the_daily_bake_skips_a_dockerfile_image_once_a_day(_app: Application) -> laravel::Result<()> {
    let _http = github_with_setup("[image]\ndockerfile = 'Dockerfile'\n");
    let processes = sc(&Project::with_an_image(), baked(), &[]);
    installed(granted()).await?;
    let user = User::factory().create().await?;
    create!(Job {
        kind: JobKind::Launch,
        machine: "writer-kitchen",
        user_id: user.id,
        owner: "moyn-dev",
        repo: "kitchen",
        state: JobState::Done,
        by_writer: true,
    })
    .await?;

    repository_image::bake_when_due().await?;
    repository_image::bake_when_due().await?;

    let jobs = Job::query().filter(Job::kind.eq(JobKind::Bake)).get().await?;
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].state, JobState::Done, "{:?}", jobs[0].failure);
    assert!(stored_log().await?.contains("skipped"));
    assert!(commands(&processes).iter().all(|command| command.starts_with("sc ls ")));
    Ok(())
}

#[laravel::test(app = live_app)]
async fn a_bake_saves_the_repository_image_and_moves_its_alias(_app: Application) -> laravel::Result<()> {
    let _http = github();
    let processes = sc(&Project::with_an_image(), baked(), &[]);

    let job = bake().await?;

    assert_eq!(job.kind, JobKind::Bake);
    assert_eq!(job.machine, BAKE);
    assert_eq!(job.state, JobState::Done, "{:?} {}", job.failure, stored_log().await?);
    assert!(job.launcher_alone);
    let ran = commands(&processes);
    let at = |part: &str| {
        ran.iter()
            .position(|command| command.contains(part))
            .unwrap_or_else(|| panic!("{part} did not run: {ran:#?}"))
    };
    assert!(at("sc create") < at("box.sh secrets"));
    assert!(at("box.sh secrets") < at("sc stop"));
    assert!(at("sc stop") < at("sc image save"));
    assert!(at("sc image save") < at("sc image alias set"));
    assert!(at("sc image alias set") < at("sc image rm"));
    assert!(at("sc image rm") < at(&format!("sc delete {PROJECT}/{BAKE}")));
    assert_eq!(
        ran[at("sc create")],
        format!("sc create {PROJECT}/{BAKE} --image kitchen-box-latest --port 3773 --nesting --kvm")
    );

    // What the Box got: the App's token and the repository's secret, no person's and no renewal.
    let stdin = processes
        .ran()
        .iter()
        .find(|process| process.command().contains("box.sh secrets"))
        .map(|process| String::from_utf8_lossy(process.input().unwrap_or_default()).into_owned())
        .unwrap();
    assert!(stdin.contains(&format!("GH_TOKEN={BOX_TOKEN}\n")), "{stdin}");
    assert!(stdin.contains(&format!("API_KEY={API_KEY}\n")), "{stdin}");
    assert!(stdin.contains("GH_GIT_NAME=Kitchen\n"), "{stdin}");
    assert!(stdin.contains("GH_GIT_EMAIL=kitchen@kitchen.example.dev\n"), "{stdin}");
    assert!(
        !stdin.contains("GH_RENEWAL") && !stdin.contains("KITCHEN_JOT_TOKEN"),
        "{stdin}"
    );
    let on_box = &ran[at("box.sh secrets")];
    assert!(on_box.contains("box.sh moyn-dev/kitchen repo - - 3773"), "{on_box}");
    assert!(on_box.contains("box.sh generalize"), "{on_box}");

    // The build is saved under a name of its own, and the alias moves to it with what it holds.
    let save = &ran[at("sc image save")];
    let build = save.rsplit(' ').next().unwrap().to_owned();
    assert!(repository_image::is_build_of(&build, ALIAS), "{save}");
    assert_eq!(save, &format!("sc image save {PROJECT}/{BAKE} {build}"));
    let set = processes
        .ran()
        .iter()
        .find(|process| process.command().starts_with("sc image alias set"))
        .cloned()
        .unwrap();
    let arguments: Vec<String> = set
        .arguments()
        .iter()
        .map(|argument| argument.to_string_lossy().into_owned())
        .collect();
    assert_eq!(arguments.len(), 9, "{arguments:?}");
    assert_eq!(
        [&arguments[..6], &arguments[7..]].concat(),
        [
            "image",
            "alias",
            "set",
            ALIAS,
            "0new",
            "--description",
            "--project",
            "boxes"
        ]
    );
    let image = RepositoryImage::parse(ALIAS, &arguments[6]).expect("a description");
    assert_eq!(image.build, build);
    assert_eq!(image.repository, REPOSITORY_ID);
    assert_eq!(image.base, "feedface");
    assert_eq!(
        image.setup,
        repository_image::setup_hash(Some(KITCHEN_SETUP), Some(MISE))
    );
    assert_eq!(image.secrets, repository_image::secrets_hash([("API_KEY", API_KEY)]));
    assert!(image.siblings.is_empty());

    // The previous build stays for a rollback; the one before it goes.
    assert_eq!(
        ran.iter()
            .filter(|command| command.starts_with("sc image rm"))
            .collect::<Vec<_>>(),
        [&format!("sc image rm {OLDER} --project boxes")]
    );
    let log = stored_log().await?;
    assert!(
        log.contains(&format!("{ALIAS} names {build}, before {PREVIOUS}")),
        "{log}"
    );
    assert!(!log.contains(API_KEY), "{log}");

    Ok(())
}

#[laravel::test(app = live_app)]
async fn a_bake_that_fails_on_the_box_leaves_the_alias_as_it_was(_app: Application) -> laravel::Result<()> {
    let _http = github();
    let processes = sc(
        &Project::with_an_image(),
        process::result()
            .output("== 4. box\n!! mise run setup failed\n")
            .exit_code(1),
        &[],
    );

    let job = bake().await?;

    assert_eq!(job.state, JobState::Failed);
    let failure = job.failure.unwrap_or_default();
    assert!(failure.contains("The Repository image is as it was"), "{failure}");
    assert!(failure.contains("4. box"), "{failure}");
    processes.assert_not_ran("sc image save *");
    processes.assert_not_ran("sc image alias set *");
    processes.assert_not_ran("sc image rm *");

    Ok(())
}

#[laravel::test(app = live_app)]
async fn a_bake_that_fails_deletes_its_machine_which_holds_the_repository_secrets(
    _app: Application,
) -> laravel::Result<()> {
    let _http = github();
    let project = Project::with_an_image();
    let processes = sc(
        &project,
        process::result()
            .output("== 4. box\n!! mise run setup failed\n")
            .exit_code(1),
        &[],
    );

    let job = bake().await?;

    assert_eq!(job.state, JobState::Failed);
    processes.assert_ran(&format!("sc delete {PROJECT}/{BAKE} --yes"));
    assert!(project.machines.lock().unwrap().is_empty());
    let log = stored_log().await?;
    assert!(log.contains(&format!("{BAKE} deleted")), "{log}");

    Ok(())
}

#[laravel::test(app = live_app)]
async fn a_bake_machine_that_cannot_be_deleted_is_a_line_in_the_log(_app: Application) -> laravel::Result<()> {
    let _http = github();
    let processes = sc(&Project::with_an_image(), baked(), &["sc delete *"]);

    let job = bake().await?;

    assert_eq!(job.state, JobState::Done, "{:?}", job.failure);
    processes.assert_ran(&format!("sc delete {PROJECT}/{BAKE} --yes"));
    let log = stored_log().await?;
    assert!(
        log.contains(&format!("!! {BAKE} stays; the next bake deletes it first")),
        "{log}"
    );

    Ok(())
}

#[laravel::test(app = live_app)]
async fn a_bake_whose_image_save_fails_leaves_the_alias_as_it_was(_app: Application) -> laravel::Result<()> {
    let _http = github();
    let processes = sc(&Project::with_an_image(), baked(), &["sc image save *"]);

    let job = bake().await?;

    assert_eq!(job.state, JobState::Failed);
    let failure = job.failure.unwrap_or_default();
    assert!(failure.contains("The Repository image is as it was"), "{failure}");
    processes.assert_not_ran("sc image alias set *");

    Ok(())
}

#[laravel::test(app = live_app)]
async fn a_bake_makes_the_alias_of_a_repository_that_has_none(_app: Application) -> laravel::Result<()> {
    let _http = github();
    let processes = sc(&Project::new(), baked(), &[]);

    let job = bake().await?;

    assert_eq!(job.state, JobState::Done, "{:?}", job.failure);
    processes.assert_ran_where(|process| {
        process
            .command()
            .starts_with(&format!("sc image alias set {ALIAS} 0new --description "))
    });
    processes.assert_not_ran("sc image rm *");
    assert!(stored_log().await?.contains("before nothing"));

    Ok(())
}

#[laravel::test(app = live_app)]
async fn a_bake_deletes_the_machine_an_earlier_bake_left_first(_app: Application) -> laravel::Result<()> {
    let _http = github();
    let project = Project::with_an_image();
    project.machines.lock().unwrap().push(BAKE.to_owned());
    let processes = sc(&project, baked(), &[]);

    let job = bake().await?;

    assert_eq!(job.state, JobState::Done, "{:?}", job.failure);
    let ran = commands(&processes);
    let deleted = ran
        .iter()
        .position(|command| command == &format!("sc delete {PROJECT}/{BAKE} --yes"))
        .expect("the leftover is deleted");
    let created = ran.iter().position(|command| command.starts_with("sc create")).unwrap();
    assert!(deleted < created, "{ran:#?}");

    Ok(())
}
