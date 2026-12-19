//! The live probe `472-snapshot` (#472, plan PR 05): `launch::image_at` against a running
//! kitchen-mock and its real bare Git repositories. `scripts/kitchen-472-snapshot.sh` starts the
//! mock with `tests/fixtures/image-snapshot-seed.json` and runs this with
//! `cargo test --test image_snapshot_live -- --ignored`. Without `KITCHEN_472_MOCK_URL` it does not run.

use std::process::Command;

use app::actions::github::{Repository, ResolvedRepository, SimulatedPerson};
use app::actions::launch::{self, ImageAt, Legacy};
use laravel::auth::social::Token;
use laravel::http::client;
use laravel::testing::prelude::*;
use serde_json::Value;

fn mock() -> String {
    std::env::var("KITCHEN_472_MOCK_URL").expect("KITCHEN_472_MOCK_URL: scripts/kitchen-472-snapshot.sh sets it")
}

fn live_kitchen() -> Application {
    app::testing::configure()
        .with_env("KITCHEN_GITHUB_API_URL", format!("{}/api/v3", mock()))
        .create()
}

fn token() -> Token {
    Token {
        access: "ghp_fixed_alice_472".to_owned(),
        refresh: None,
        expires_at: None,
        scopes: Vec::new(),
    }
}

async fn control(method: &str, path: &str, body: Value) -> laravel::Result<Value> {
    let url = format!("{}/_mock{path}", mock());
    let response = match method {
        "POST" => client::post(url).json(body).await?,
        _ => client::get(url).await?,
    };
    assert!(response.status().is_success(), "{path}: {}", response.text());

    Ok(response.json()?)
}

async fn resolved(name: &str) -> laravel::Result<ResolvedRepository> {
    let response = client::get(format!("{}/api/v3/repos/{name}", mock()))
        .token(&token().access)
        .await?;
    let id = response.json::<Value>()?["id"].as_u64().expect("an id");
    let repository: Repository = name.parse()?;

    Ok(SimulatedPerson {
        repository_ids: [(repository.clone(), id)].into(),
        ..Default::default()
    }
    .named(&repository))
}

fn git(name: &str, args: &[&str]) -> Vec<u8> {
    let dir = format!(
        "{}/repositories/{name}.git",
        std::env::var("KITCHEN_472_MOCK_DATA").expect("KITCHEN_472_MOCK_DATA")
    );
    let output = Command::new("git").arg("-C").arg(dir).args(args).output().expect("git");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

fn text(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes).expect("UTF-8").trim().to_owned()
}

#[laravel::test(app = live_kitchen)]
#[ignore = "needs a running kitchen-mock: scripts/kitchen-472-snapshot.sh"]
async fn snapshot_472(_app: Application) -> laravel::Result<()> {
    let widgets = resolved("acme/widgets").await?;
    let pinned = text(git("acme/widgets", &["rev-parse", "refs/heads/main"]));
    let armed = control(
        "POST",
        "/commit",
        json!({"repository": "acme/widgets", "on": "blob",
               "files": {"kitchen-setup.toml": "[image]\ndockerfile = \"Moved\"\n", "Moved": "FROM moved\n",
                         ".kitchen/packages.txt": "moved\n"}}),
    )
    .await?;
    assert_eq!(armed["armed"], "blob");
    let since = control("GET", "/requests", json!({}))
        .await?
        .as_array()
        .map_or(0, Vec::len);

    let ImageAt::Snapshot(snapshot) = launch::image_at(&token(), &widgets).await? else {
        panic!("acme/widgets opts in on its default branch");
    };
    let landed = control("GET", "/landed", json!({})).await?;
    let moved = landed[0]["commit"]
        .as_str()
        .expect("the held-back commit landed")
        .to_owned();
    assert_eq!(
        text(git("acme/widgets", &["rev-parse", "refs/heads/main"])),
        moved,
        "main moved midway"
    );
    assert_ne!(moved, pinned);
    assert_eq!(
        snapshot.commit.as_str(),
        pinned,
        "the snapshot keeps the commit it pinned"
    );
    println!("472-snapshot: pinned {pinned}, main moved to {moved} between the trees and the first blob");

    let context = format!("{pinned}:.kitchen");
    let listed = text(git("acme/widgets", &["ls-tree", "-r", &context]));
    for entry in &snapshot.entries {
        let line = format!("{} blob {}\t{}", entry.mode.as_str(), entry.blob, entry.path.as_str());
        assert!(
            listed.lines().any(|listed| listed == line),
            "git ls-tree lacks {line}:\n{listed}"
        );
        let size = text(git("acme/widgets", &["cat-file", "-s", entry.blob.as_str()]));
        assert_eq!(size, entry.size.to_string());
        println!("472-snapshot: ls-tree matches {line} ({size} bytes)");
    }
    assert_eq!(
        snapshot.recipe_bytes,
        git(
            "acme/widgets",
            &["cat-file", "blob", &format!("{pinned}:.kitchen/Dockerfile")]
        )
    );
    let ignore = snapshot.ignore_rules.as_ref().expect("ignore rules");
    assert_eq!(ignore.path.as_str(), ".kitchen/Dockerfile.dockerignore");
    assert_eq!(
        ignore.bytes,
        git(
            "acme/widgets",
            &[
                "cat-file",
                "blob",
                &format!("{pinned}:.kitchen/Dockerfile.dockerignore")
            ]
        )
    );

    let surviving: Vec<_> = snapshot
        .entries
        .iter()
        .skip(1)
        .map(|entry| entry.path.clone())
        .collect();
    for file in snapshot.bodies(&token(), &surviving).await? {
        let spec = format!("{pinned}:.kitchen/{}", file.entry.path.as_str());
        assert_eq!(file.bytes, git("acme/widgets", &["cat-file", "blob", &spec]), "{spec}");
        println!("472-snapshot: cat-file matches {spec}");
    }

    let sentinel = text(git(
        "acme/widgets",
        &["rev-parse", &format!("{pinned}:.kitchen/sentinel.txt")],
    ));
    let log = control("GET", &format!("/requests?since={since}"), json!({})).await?;
    let details: Vec<String> = log
        .as_array()
        .expect("the request log")
        .iter()
        .map(|record| {
            format!(
                "{} {} {}",
                record["path"].as_str().unwrap_or(""),
                record["detail"].as_str().unwrap_or(""),
                record["status"]
            )
        })
        .collect();
    for line in &details {
        println!("472-snapshot request: {line}");
    }
    assert!(
        !details.iter().any(|line| line.contains(&sentinel)),
        "the sentinel's blob was read"
    );
    assert!(
        !details
            .iter()
            .any(|line| line.contains("/contents/") || line.contains("upload-pack"))
    );

    let plain = resolved("acme/plain").await?;
    assert_eq!(
        launch::image_at(&token(), &plain).await?,
        ImageAt::Legacy(Legacy::NoImage),
        "a pull request's image only"
    );
    let bare = resolved("acme/bare").await?;
    assert_eq!(
        launch::image_at(&token(), &bare).await?,
        ImageAt::Legacy(Legacy::NoSetupFile),
        "no setup file"
    );
    println!("472-snapshot: acme/plain (image on a pull request only) and acme/bare (no setup file) are Legacy");

    Ok(())
}
