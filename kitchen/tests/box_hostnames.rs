use app::models::{Job, JobLine, JobState};
use laravel::process::{self, Invocation, ProcessFake};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

const SIMULATE_TOKEN: &str = "e2e-shared-secret";
const PROJECT: &str = "/sc/acme/boxes";
const BOX: &str = "bob-kitchen-7";
const HOSTNAME: &str = "bob-kitchen-7.boxes.example.dev";
const PAIRING_TOKEN: &str = "ghu_PairingToken1234567890";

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

async fn sign_in_as_bob(app: &Application) -> TestResponse {
    app.post("/auth/simulate")
        .form([
            ("token", SIMULATE_TOKEN),
            ("login", "bob"),
            ("read", "moyn-dev/kitchen"),
            ("issues", "moyn-dev/kitchen#7"),
        ])
        .await
}

/// A fake Launch Project whose Box, once created, `sc ls` lists with `public_hostnames` and
/// `default_port`. The Box prints no router line: since ADR-0037 step 6 it has no router, and the
/// Kitchen waits for none.
fn sc(public_hostnames: &'static [&'static str], default_port: u16) -> ProcessFake {
    let created = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let listed = created.clone();

    process::fake()
        .with("sc ls --json *", move |_: &Invocation| {
            let mut entries = Vec::new();
            if listed.load(std::sync::atomic::Ordering::SeqCst) {
                let mut entry = json!({
                    "name": BOX, "kind": "machine", "state": "running", "privateIP": "10.0.0.5",
                    "defaultPort": default_port,
                });
                if !public_hostnames.is_empty() {
                    entry["publicHostnames"] = json!(public_hostnames);
                }
                entries.push(entry);
            }
            process::result().output(json!({ "listings": [{ "path": PROJECT, "entries": entries }] }).to_string())
        })
        .with("sc create *", move |_: &Invocation| {
            created.store(true, std::sync::atomic::Ordering::SeqCst);
            process::result().output("Machine created.\n")
        })
        .with(format!("sc connect -q {PROJECT}/{BOX} -- true").as_str(), "")
        .with("sc connect -q * tar -x -C *", "")
        .with(
            "sc connect -q *box.sh secrets*",
            format!(
                "== 4. box\nThread path: /threads/abc\n== 5. pairing\n\
                 Pairing id: pair-123\nPairing URL: http://0.0.0.0:3773/pair#token={PAIRING_TOKEN}\nApp link: t3code://pair?pairingUrl=http%3A%2F%2F0.0.0.0%3A3773%2Fpair%23token%3D{PAIRING_TOKEN}\n"
            ),
        )
        .with("sc connect -q *bash -s*", include_str!("fixtures/t3-unused.txt"))
        .prevent_stray_processes()
}

async fn launch(app: &Application) -> laravel::Result<(TestResponse, Job)> {
    let signed_in = sign_in_as_bob(app).await;
    let launched = app
        .post("/moyn-dev/kitchen/issues/7")
        .with_cookies_from(&signed_in)
        .await;
    let job = Job::query().first().await?.expect("a job");
    launched.assert_redirect_to(format!("/jobs/{}", job.id));
    assert_eq!(job.state, JobState::Done);

    Ok((launched, job))
}

async fn stored_log() -> laravel::Result<String> {
    let lines = JobLine::query().order_by(JobLine::id.asc()).get().await?;

    Ok(lines.into_iter().map(|line| line.text + "\n").collect())
}

#[laravel::test(app = simulated_app)]
async fn the_launcher_lands_on_the_boxs_own_https_hostname(app: Application) -> laravel::Result<()> {
    let _processes = sc(&["bob-kitchen-7.boxes.example.dev"], 3773);
    let (launched, job) = launch(&app).await?;

    app.get(format!("/jobs/{}", job.id))
        .with_cookies_from(&launched)
        .await
        .assert_ok()
        .assert_inertia()
        .component("Jobs/Show")
        .equals(
            "links.pairing_url",
            format!("https://{HOSTNAME}/pair#token={PAIRING_TOKEN}"),
        )
        .equals("links.thread_url", format!("https://{HOSTNAME}/threads/abc"))
        .equals(
            "links.app_link",
            format!("t3code://pair?pairingUrl=https%3A%2F%2F{HOSTNAME}%2Fpair%23token%3D{PAIRING_TOKEN}"),
        )
        .equals("links.hostname", HOSTNAME)
        .etc();

    let log = stored_log().await?;
    assert!(
        log.contains(&format!(
            "The Box's T3 is at https://{HOSTNAME}, and a port it opens at https://<port>-{HOSTNAME}, on the \
             tenant's network."
        )),
        "{log}"
    );
    assert!(!log.contains(PAIRING_TOKEN), "{log}");

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn without_a_project_domain_the_kitchen_launches_and_says_the_box_has_no_public_hostname(
    app: Application,
) -> laravel::Result<()> {
    let _processes = sc(&[], 3773);
    let (launched, job) = launch(&app).await?;

    app.get(format!("/jobs/{}", job.id))
        .with_cookies_from(&launched)
        .await
        .assert_ok()
        .assert_inertia()
        .component("Jobs/Show")
        .equals(
            "links.pairing_url",
            format!("http://10.0.0.5:3773/pair#token={PAIRING_TOKEN}"),
        )
        .equals("links.hostname", Value::Null)
        .etc();

    let log = stored_log().await?;
    assert!(
        log.contains("The Box has no public hostname: the Launch Project has no Project Domain."),
        "{log}"
    );

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_box_created_before_t3_was_its_default_port_keeps_its_links_on_the_private_address(
    app: Application,
) -> laravel::Result<()> {
    let _processes = sc(&["bob-kitchen-7.boxes.example.dev"], 3000);
    let (launched, job) = launch(&app).await?;

    app.get(format!("/jobs/{}", job.id))
        .with_cookies_from(&launched)
        .await
        .assert_ok()
        .assert_inertia()
        .component("Jobs/Show")
        .equals(
            "links.pairing_url",
            format!("http://10.0.0.5:3773/pair#token={PAIRING_TOKEN}"),
        )
        .equals("links.hostname", Value::Null)
        .etc();

    let log = stored_log().await?;
    assert!(
        log.contains(&format!(
            "The Box has the hostname {HOSTNAME}, but it was created before T3's port was its default port"
        )),
        "{log}"
    );

    Ok(())
}
