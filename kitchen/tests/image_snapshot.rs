//! `launch::image_at` against a fake GitHub that serves real Git objects by their IDs (#472, plan
//! PR 05): one pinned commit, by-ID trees and blobs, and every refusal before any work.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};

use app::actions::github::image_tree::{GitDataUnreadable, GitMode};
use app::actions::github::{self, RateLimited, Repository, ResolvedRepository};
use app::actions::launch::{self, ImageAt, Legacy, Snapshot, SnapshotRefused};
use laravel::auth::social::Token;
use laravel::http::client::{self, HttpFake, Request};
use laravel::process;
use laravel::queue;
use laravel::testing::prelude::*;
use ring::digest::{SHA1_FOR_LEGACY_USE_ONLY, digest};

const API: &str = "https://api.github.com/repos/acme/widgets";
const ID: u64 = 4242;

fn token() -> Token {
    Token {
        access: "ghu_alice".to_owned(),
        refresh: None,
        expires_at: None,
        scopes: Vec::new(),
    }
}

fn widgets() -> ResolvedRepository {
    resolved_with_id(ID)
}

fn resolved_with_id(id: u64) -> ResolvedRepository {
    let person = github::SimulatedPerson {
        repository_ids: [("acme/widgets".parse::<Repository>().unwrap(), id)].into(),
        ..Default::default()
    };
    person.named(&"acme/widgets".parse().unwrap())
}

fn hash(kind: &str, content: &[u8]) -> String {
    let mut object = format!("{kind} {}\0", content.len()).into_bytes();
    object.extend_from_slice(content);
    digest(&SHA1_FOR_LEGACY_USE_ONLY, &object)
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[derive(Clone)]
enum Object {
    Blob(Vec<u8>),
    /// (mode, name, id), in Git's order.
    Tree(Vec<(String, String, String)>),
    Commit(String),
}

/// A file of a commit: its path, mode and bytes. Mode `120000` is a symbolic link to the bytes,
/// `160000` a submodule at the commit the bytes name.
type File<'a> = (&'a str, &'a str, &'a [u8]);

/// GitHub's Git database for acme/widgets, with the ways a test makes it misbehave.
#[derive(Default)]
struct Git {
    objects: HashMap<String, Object>,
    branches: BTreeMap<String, String>,
    /// The commit `main` moves to right before the first blob is answered.
    move_on_first_blob: Option<String>,
    missing: HashSet<String>,
    truncated: HashSet<String>,
    /// Blob ID to the bytes answered instead of its own.
    replaced: HashMap<String, Vec<u8>>,
    /// Blob ID to the size a tree answers for it instead of its own.
    sizes: HashMap<String, u64>,
    rate_limited: bool,
    repository_hidden: bool,
}

impl Git {
    fn commit(&mut self, files: &[File]) -> String {
        let root = self.tree(files, "");
        let id = hash("commit", format!("tree {root}\n\nfake\n").as_bytes());
        self.objects.insert(id.clone(), Object::Commit(root));
        id
    }

    fn tree(&mut self, files: &[File], prefix: &str) -> String {
        let mut entries: BTreeMap<String, (String, String)> = BTreeMap::new();
        let mut directories: BTreeMap<String, Vec<File>> = BTreeMap::new();
        for (path, mode, bytes) in files {
            let Some(rest) = path.strip_prefix(prefix) else {
                continue;
            };
            match rest.split_once('/') {
                Some((directory, _)) => directories
                    .entry(directory.to_owned())
                    .or_default()
                    .push((path, mode, bytes)),
                None => {
                    let id = if *mode == "160000" {
                        String::from_utf8(bytes.to_vec()).unwrap()
                    } else {
                        let id = hash("blob", bytes);
                        self.objects.insert(id.clone(), Object::Blob(bytes.to_vec()));
                        id
                    };
                    // Git sorts a tree's names as if a directory's had a trailing slash...
                    entries.insert(rest.to_owned(), (mode.to_string(), id));
                }
            }
        }
        for (directory, inside) in directories {
            let id = self.tree(&inside, &format!("{prefix}{directory}/"));
            entries.insert(format!("{directory}/"), ("40000".to_owned(), id));
        }
        let entries: Vec<(String, String, String)> = entries
            .into_iter()
            .map(|(name, (mode, id))| (mode, name.trim_end_matches('/').to_owned(), id))
            .collect();
        let mut object = Vec::new();
        for (mode, name, id) in &entries {
            object.extend_from_slice(format!("{mode} {name}\0").as_bytes());
            object.extend((0..20).map(|at| u8::from_str_radix(&id[at * 2..at * 2 + 2], 16).unwrap()));
        }
        let id = hash("tree", &object);
        self.objects.insert(id.clone(), Object::Tree(entries));
        id
    }

    fn blob_id(&self, commit: &str, path: &str) -> String {
        let Object::Commit(mut at) = self.objects[commit].clone() else {
            panic!()
        };
        for name in path.split('/') {
            let Object::Tree(entries) = &self.objects[&at] else {
                panic!()
            };
            at = entries.iter().find(|(_, n, _)| n == name).unwrap().2.clone();
        }
        at
    }

    fn answer(&mut self, request: &Request) -> client::FakeResponse {
        let url = request.url().to_owned();
        let path = url.strip_prefix(API).unwrap_or("?");
        if self.rate_limited {
            return client::response()
                .status(403)
                .header("x-ratelimit-remaining", "0")
                .header("x-ratelimit-reset", "4102444800")
                .json(json!({"message": "API rate limit exceeded"}));
        }
        if path.is_empty() {
            if self.repository_hidden {
                return client::response().status(404).json(json!({"message": "Not Found"}));
            }
            return client::response().json(json!({
                "id": ID, "full_name": "acme/widgets", "default_branch": "main",
                "created_at": "2020-01-01T00:00:00Z", "permissions": {"pull": true},
            }));
        }
        let not_found = || client::response().status(404).json(json!({"message": "Not Found"}));
        if let Some(branch) = path.strip_prefix("/git/ref/heads/") {
            return match self.branches.get(branch) {
                Some(sha) => client::response()
                    .json(json!({"ref": format!("refs/heads/{branch}"), "object": {"sha": sha, "type": "commit"}})),
                None => not_found(),
            };
        }
        let Some((kind, id)) = path.strip_prefix("/git/").and_then(|rest| rest.split_once('/')) else {
            return not_found();
        };
        if kind == "blobs"
            && let Some(moved) = self.move_on_first_blob.take()
        {
            self.branches.insert("main".to_owned(), moved);
        }
        if self.missing.contains(id) {
            return not_found();
        }
        match (kind, self.objects.get(id)) {
            ("commits", Some(Object::Commit(tree))) => {
                client::response().json(json!({"sha": id, "tree": {"sha": tree}}))
            }
            ("trees", Some(Object::Tree(entries))) => {
                let mut tree: Vec<serde_json::Value> = entries
                    .iter()
                    .map(|(mode, name, sha)| {
                        let (mode, kind) = match mode.as_str() {
                            "40000" => ("040000", "tree"),
                            "160000" => ("160000", "commit"),
                            other => (other, "blob"),
                        };
                        let size = match self.objects.get(sha) {
                            Some(Object::Blob(_)) if self.sizes.contains_key(sha) => json!(self.sizes[sha]),
                            Some(Object::Blob(bytes)) => json!(bytes.len()),
                            _ => serde_json::Value::Null,
                        };
                        json!({"path": name, "mode": mode, "type": kind, "sha": sha, "size": size})
                    })
                    .collect();
                let truncated = self.truncated.contains(id);
                if truncated {
                    tree.pop();
                }
                client::response().json(json!({"sha": id, "tree": tree, "truncated": truncated}))
            }
            ("blobs", Some(Object::Blob(bytes))) => {
                let bytes = self.replaced.get(id).unwrap_or(bytes).clone();
                client::response()
                    .header("content-type", "application/vnd.github.raw")
                    .body(bytes)
            }
            _ => not_found(),
        }
    }
}

fn serve(git: Git) -> (Arc<Mutex<Git>>, HttpFake) {
    let git = Arc::new(Mutex::new(git));
    let shared = git.clone();
    let http = client::fake()
        .with("api.github.com/*", move |request: &Request| {
            shared.lock().unwrap().answer(request)
        })
        .prevent_stray_requests();
    (git, http)
}

fn repository_with(files: &[File]) -> Git {
    let mut git = Git::default();
    let main = git.commit(files);
    git.branches.insert("main".to_owned(), main);
    git
}

const IMAGE: &[u8] = b"[image]\ndockerfile = \".kitchen/Dockerfile\"\nfiles = [\"packages.txt\", \"conf/apt/sources.list\", \"bin/run\", \"data/blob.bin\"]\n";
const RECIPE: &[u8] = b"FROM sandcastle/kitchen-box:stable\nCOPY . /src/\n";
const BINARY: &[u8] = &[0, 0xff, 0x80, b'\n', 0x1b, 0];

fn opted_in() -> Vec<File<'static>> {
    vec![
        ("kitchen-setup.toml", "100644", IMAGE),
        (".kitchen/Dockerfile", "100644", RECIPE),
        (".kitchen/Dockerfile.dockerignore", "100644", b"*.md\n"),
        (".kitchen/.dockerignore", "100644", b"**\n"),
        (".kitchen/packages.txt", "100644", b"hello\n"),
        (
            ".kitchen/conf/apt/sources.list",
            "100644",
            b"deb http://mirror/ stable main\n",
        ),
        (".kitchen/bin/run", "100755", b"#!/bin/sh\n"),
        (".kitchen/data/blob.bin", "100644", BINARY),
        (".kitchen/sentinel.txt", "100644", b"never read\n"),
        ("README.md", "100644", b"# widgets\n"),
    ]
}

async fn snapshot_of(files: &[File<'_>]) -> laravel::Result<(Snapshot, Arc<Mutex<Git>>, HttpFake)> {
    let (git, http) = serve(repository_with(files));
    match launch::image_at(&token(), &widgets()).await? {
        ImageAt::Snapshot(snapshot) => Ok((*snapshot, git, http)),
        other => panic!("not a snapshot: {other:?}"),
    }
}

fn blobs_read(http: &HttpFake) -> Vec<String> {
    http.sent()
        .iter()
        .filter_map(|request| request.url().split_once("/git/blobs/").map(|(_, id)| id.to_owned()))
        .collect()
}

/// What a refusal leaves: nothing queued, no command run.
struct NoWork(queue::QueueFake, process::ProcessFake);

fn no_work() -> NoWork {
    NoWork(queue::fake(), process::fake())
}

impl NoWork {
    fn assert(&self) {
        self.0.assert_nothing_pushed();
        self.1.assert_nothing_ran();
    }
}

async fn refusal(git: Git) -> laravel::Error {
    let work = no_work();
    let (_git, _http) = serve(git);
    let error = launch::image_at(&token(), &widgets()).await.expect_err("a refusal");
    work.assert();
    error
}

#[laravel::test]
async fn a_nested_recipe_and_its_files_come_from_one_commit_by_their_ids(_app: Application) -> laravel::Result<()> {
    let (snapshot, git, http) = snapshot_of(&opted_in()).await?;
    let main = git.lock().unwrap().branches["main"].clone();

    assert_eq!(snapshot.repository_id, ID);
    assert_eq!(snapshot.default_ref, "refs/heads/main");
    assert_eq!(snapshot.commit.as_str(), main);
    assert_eq!(snapshot.dockerfile_path.as_str(), ".kitchen/Dockerfile");
    assert_eq!(snapshot.recipe_bytes, RECIPE);
    let entries: Vec<(&str, GitMode, String, u64)> = snapshot
        .entries
        .iter()
        .map(|entry| (entry.path.as_str(), entry.mode, entry.blob.to_string(), entry.size))
        .collect();
    let id = |path: &str| git.lock().unwrap().blob_id(&main, path);
    assert_eq!(
        entries,
        [
            (
                "Dockerfile",
                GitMode::Regular,
                id(".kitchen/Dockerfile"),
                RECIPE.len() as u64
            ),
            ("packages.txt", GitMode::Regular, id(".kitchen/packages.txt"), 6),
            (
                "conf/apt/sources.list",
                GitMode::Regular,
                id(".kitchen/conf/apt/sources.list"),
                31
            ),
            ("bin/run", GitMode::Executable, id(".kitchen/bin/run"), 10),
            (
                "data/blob.bin",
                GitMode::Regular,
                id(".kitchen/data/blob.bin"),
                BINARY.len() as u64
            ),
        ]
    );
    let ignore = snapshot.ignore_rules.as_ref().expect("ignore rules");
    assert_eq!(
        (ignore.path.as_str(), ignore.bytes.as_slice()),
        (".kitchen/Dockerfile.dockerignore", b"*.md\n".as_slice()),
        "the Dockerfile's own ignore file comes before the context's"
    );
    assert_eq!(
        blobs_read(&http),
        [
            id("kitchen-setup.toml"),
            id(".kitchen/Dockerfile"),
            id(".kitchen/Dockerfile.dockerignore")
        ],
        "only the config, the recipe and the ignore rules are read before a filter"
    );
    http.assert_not_sent(|request| request.url().contains("/contents/") || request.url().contains("recursive"));

    let surviving: Vec<_> = snapshot
        .entries
        .iter()
        .skip(2)
        .map(|entry| entry.path.clone())
        .collect();
    let files = snapshot.bodies(&token(), &surviving).await?;
    let bodies: Vec<(&str, &[u8])> = files
        .iter()
        .map(|file| (file.entry.path.as_str(), file.bytes.as_slice()))
        .collect();
    assert_eq!(
        bodies,
        [
            ("conf/apt/sources.list", b"deb http://mirror/ stable main\n".as_slice()),
            ("bin/run", b"#!/bin/sh\n".as_slice()),
            ("data/blob.bin", BINARY),
        ]
    );
    let sentinel = id(".kitchen/sentinel.txt");
    assert!(
        !blobs_read(&http).contains(&sentinel),
        "the unselected sentinel's body is never read"
    );

    Ok(())
}

#[laravel::test]
async fn a_recipe_at_the_root_without_files_is_the_whole_context(_app: Application) -> laravel::Result<()> {
    let (snapshot, _git, _http) = snapshot_of(&[
        (
            "kitchen-setup.toml",
            "100644",
            b"[image]\ndockerfile = \"Dockerfile\"\n",
        ),
        ("Dockerfile", "100755", b"FROM base\n"),
        (".dockerignore", "100644", b".git\n"),
    ])
    .await?;

    assert_eq!(snapshot.entries.len(), 1);
    assert_eq!(
        (snapshot.entries[0].path.as_str(), snapshot.entries[0].mode),
        ("Dockerfile", GitMode::Executable)
    );
    assert_eq!(
        snapshot
            .ignore_rules
            .map(|rules| rules.path.as_str().to_owned())
            .as_deref(),
        Some(".dockerignore")
    );

    Ok(())
}

#[laravel::test]
async fn the_default_branch_moving_midway_changes_nothing_that_was_pinned(_app: Application) -> laravel::Result<()> {
    let mut git = repository_with(&opted_in());
    let mut moved_files = opted_in();
    moved_files[0] = ("kitchen-setup.toml", "100644", b"[image]\ndockerfile = \"Other\"\n");
    moved_files[1] = (".kitchen/Dockerfile", "100644", b"FROM elsewhere\n");
    moved_files[4] = (".kitchen/packages.txt", "100644", b"evil\n");
    moved_files.push(("Other", "100644", b"FROM evil\n"));
    let moved = git.commit(&moved_files);
    let pinned = git.branches["main"].clone();
    git.move_on_first_blob = Some(moved.clone());
    let (git, _http) = serve(git);

    let ImageAt::Snapshot(snapshot) = launch::image_at(&token(), &widgets()).await? else {
        panic!()
    };
    assert_eq!(
        git.lock().unwrap().branches["main"],
        moved,
        "main did move while the snapshot was read"
    );
    assert_eq!(snapshot.commit.as_str(), pinned);
    assert_eq!(snapshot.dockerfile_path.as_str(), ".kitchen/Dockerfile");
    assert_eq!(snapshot.recipe_bytes, RECIPE);
    let packages = snapshot.entries[1].path.clone();
    let files = snapshot.bodies(&token(), &[packages]).await?;
    assert_eq!(files[0].bytes, b"hello\n", "a body is read by the pinned blob's id");

    Ok(())
}

#[laravel::test]
async fn a_pull_request_branch_cannot_seed_or_change_the_image(_app: Application) -> laravel::Result<()> {
    let mut git = repository_with(&[("kitchen-setup.toml", "100644", b"[setup]\napt = [\"jq\"]\n")]);
    let pull = git.commit(&opted_in());
    git.branches.insert("feature/image".to_owned(), pull);
    let (_git, http) = serve(git);

    assert_eq!(
        launch::image_at(&token(), &widgets()).await?,
        ImageAt::Legacy(Legacy::NoImage)
    );
    http.assert_not_sent(|request| request.url().contains("feature"));

    let mut git = repository_with(&[("README.md", "100644", b"# widgets\n")]);
    let pull = git.commit(&opted_in());
    git.branches.insert("feature/image".to_owned(), pull);
    let (_git, _http) = serve(git);
    assert_eq!(
        launch::image_at(&token(), &widgets()).await?,
        ImageAt::Legacy(Legacy::NoSetupFile)
    );

    Ok(())
}

#[laravel::test]
async fn a_replaced_blob_or_tree_entry_is_an_error_and_not_the_answer(_app: Application) -> laravel::Result<()> {
    let mut git = repository_with(&opted_in());
    let main = git.branches["main"].clone();
    let recipe = git.blob_id(&main, ".kitchen/Dockerfile");
    git.replaced.insert(recipe, b"FROM evil\nCOPY . /src/\n".to_vec());
    let error = refusal(git).await;
    assert!(error.is::<GitDataUnreadable>(), "{error}");

    let mut git = repository_with(&opted_in());
    let main = git.branches["main"].clone();
    let kitchen = git.blob_id(&main, ".kitchen");
    let Some(Object::Tree(entries)) = git.objects.get_mut(&kitchen) else {
        panic!()
    };
    let evil = hash("blob", b"evil\n");
    entries
        .iter_mut()
        .find(|(_, name, _)| name == "packages.txt")
        .unwrap()
        .2 = evil.clone();
    git.objects.insert(evil, Object::Blob(b"evil\n".to_vec()));
    let error = refusal(git).await;
    assert!(error.to_string().contains("does not hash to it"), "{error}");

    let mut git = repository_with(&opted_in());
    let main = git.branches["main"].clone();
    let kitchen = git.blob_id(&main, ".kitchen");
    git.truncated.insert(kitchen);
    let error = refusal(git).await;
    assert!(error.to_string().contains("truncated"), "{error}");

    Ok(())
}

#[laravel::test]
async fn links_submodules_and_directories_are_never_followed_or_selected(_app: Application) -> laravel::Result<()> {
    let config =
        |files: &str| format!("[image]\ndockerfile = \".kitchen/Dockerfile\"\nfiles = [{files}]\n").into_bytes();
    let gitlink = b"ce013625030ba8dba906f756967f9e9ca394464a";
    let cases: Vec<(Vec<u8>, Vec<File>, &str)> = vec![
        (
            config(""),
            vec![(".kitchen", "120000", b"elsewhere")],
            ".kitchen/Dockerfile on the default branch goes through .kitchen, which is a symbolic link, not a directory",
        ),
        (
            config("\"conf/apt.list\""),
            vec![
                (".kitchen/Dockerfile", "100644", RECIPE),
                (".kitchen/conf", "120000", b"/etc"),
            ],
            "goes through .kitchen/conf, which is a symbolic link",
        ),
        (
            config("\"packages.txt\""),
            vec![
                (".kitchen/Dockerfile", "100644", RECIPE),
                (".kitchen/packages.txt", "120000", b"/etc/shadow"),
            ],
            ".kitchen/packages.txt on the default branch is a symbolic link, not a tracked regular file",
        ),
        (
            config("\"vendor/lib/x\""),
            vec![
                (".kitchen/Dockerfile", "100644", RECIPE),
                (".kitchen/vendor/lib", "160000", gitlink),
            ],
            "goes through .kitchen/vendor/lib, which is a submodule",
        ),
        (
            config("\"vendor\""),
            vec![
                (".kitchen/Dockerfile", "100644", RECIPE),
                (".kitchen/vendor/x", "100644", b"x\n"),
            ],
            ".kitchen/vendor on the default branch is a directory, not a tracked regular file",
        ),
        (
            config("\"lib\""),
            vec![
                (".kitchen/Dockerfile", "100644", RECIPE),
                (".kitchen/lib", "160000", gitlink),
            ],
            ".kitchen/lib on the default branch is a submodule",
        ),
        (
            config("\"absent.txt\""),
            vec![(".kitchen/Dockerfile", "100644", RECIPE)],
            ".kitchen/absent.txt is not on the default branch",
        ),
        (
            config(""),
            vec![
                (".kitchen/Dockerfile", "100644", RECIPE),
                (".kitchen/.dockerignore", "120000", b"/etc/x"),
            ],
            ".kitchen/.dockerignore on the default branch is a symbolic link",
        ),
        (
            config(""),
            vec![
                (".kitchen/Dockerfile", "100644", RECIPE),
                ("kitchen-setup.toml", "120000", b"x"),
            ],
            "kitchen-setup.toml on the default branch is a symbolic link",
        ),
    ];
    for (setup, mut files, words) in cases {
        if !files.iter().any(|(path, _, _)| *path == "kitchen-setup.toml") {
            files.push(("kitchen-setup.toml", "100644", &setup));
        }
        let error = refusal(repository_with(&files)).await;
        assert!(error.is::<SnapshotRefused>(), "{error}");
        assert!(error.to_string().contains(words), "{error} lacks {words}");
    }

    Ok(())
}

#[laravel::test]
async fn an_invalid_default_config_is_refused_in_the_readers_words(_app: Application) -> laravel::Result<()> {
    let error = refusal(repository_with(&[(
        "kitchen-setup.toml",
        "100644",
        b"[image]\ndockerfile = \"../Dockerfile\"\n",
    )]))
    .await;

    assert!(error.is::<SnapshotRefused>(), "{error}");
    assert!(
        error
            .to_string()
            .starts_with("kitchen-setup.toml on the default branch: "),
        "{error}"
    );

    Ok(())
}

#[laravel::test]
async fn an_unreadable_repository_or_a_missing_object_is_no_absence(_app: Application) -> laravel::Result<()> {
    let mut git = repository_with(&opted_in());
    git.repository_hidden = true;
    let error = refusal(git).await;
    assert!(error.is::<GitDataUnreadable>(), "{error}");

    let mut git = repository_with(&[("README.md", "100644", b"x\n")]);
    let main = git.branches["main"].clone();
    let Object::Commit(root) = git.objects[&main].clone() else {
        panic!()
    };
    git.missing.insert(root);
    let error = refusal(git).await;
    assert!(
        error.is::<GitDataUnreadable>(),
        "a missing root tree is not a missing config: {error}"
    );

    let mut git = repository_with(&opted_in());
    let main = git.branches["main"].clone();
    let setup = git.blob_id(&main, "kitchen-setup.toml");
    git.missing.insert(setup);
    assert!(refusal(git).await.is::<GitDataUnreadable>());

    let mut git = repository_with(&opted_in());
    git.branches.clear();
    assert!(
        refusal(git).await.is::<GitDataUnreadable>(),
        "a default branch GitHub does not find"
    );

    let (_git, _http) = serve(repository_with(&opted_in()));
    let error = launch::image_at(&token(), &resolved_with_id(ID + 1))
        .await
        .expect_err("another repository");
    assert!(
        error.to_string().contains("leads to repository 4242, not 4243"),
        "{error}"
    );

    Ok(())
}

#[laravel::test]
async fn a_rate_limit_is_the_rate_limit(_app: Application) -> laravel::Result<()> {
    let mut git = repository_with(&opted_in());
    git.rate_limited = true;
    let error = refusal(git).await;

    assert!(error.is::<RateLimited>(), "{error}");

    Ok(())
}

#[laravel::test]
async fn too_many_files_or_bytes_are_refused_before_any_body_is_read(_app: Application) -> laravel::Result<()> {
    let names: Vec<String> = (0..launch::MAX_CONTEXT_FILES).map(|n| format!("\"f{n}\"")).collect();
    let setup = format!("[image]\ndockerfile = \"Dockerfile\"\nfiles = [{}]\n", names.join(", "));
    let work = no_work();
    let (_git, http) = serve(repository_with(&[("kitchen-setup.toml", "100644", setup.as_bytes())]));
    let error = launch::image_at(&token(), &widgets()).await.expect_err("too many");
    assert!(
        matches!(error.downcast_ref(), Some(SnapshotRefused::TooManyFiles { count }) if *count == launch::MAX_CONTEXT_FILES + 1),
        "{error}"
    );
    assert_eq!(blobs_read(&http).len(), 1, "only the config was read");
    work.assert();

    let big = vec![b'x'; (launch::MAX_RECIPE_BYTES + 1) as usize];
    let error = refusal(repository_with(&[
        (
            "kitchen-setup.toml",
            "100644",
            b"[image]\ndockerfile = \"Dockerfile\"\n",
        ),
        ("Dockerfile", "100644", &big),
    ]))
    .await;
    assert!(
        matches!(error.downcast_ref(), Some(SnapshotRefused::TooLarge { .. })),
        "{error}"
    );

    // GitHub's sizes are taken as they come, so a sum past u64 is a refusal, not a wrap...
    let mut git = repository_with(&opted_in());
    let main = git.branches["main"].clone();
    for path in [".kitchen/packages.txt", ".kitchen/data/blob.bin"] {
        let blob = git.blob_id(&main, path);
        git.sizes.insert(blob, u64::MAX / 2 + 1);
    }
    let error = refusal(git).await;
    assert!(
        matches!(error.downcast_ref(), Some(SnapshotRefused::ContextTooLarge)),
        "{error}"
    );

    Ok(())
}

#[laravel::test]
async fn a_body_outside_the_snapshot_is_refused_before_github_is_asked(_app: Application) -> laravel::Result<()> {
    let (snapshot, _git, http) = snapshot_of(&opted_in()).await?;
    let before = http.sent().len();
    let mut stray = snapshot.clone();
    stray.entries.truncate(1);
    let other = snapshot.entries[1].path.clone();

    let error = stray.bodies(&token(), &[other]).await.expect_err("not an entry");
    assert_eq!(
        error.to_string(),
        "packages.txt is not one of the snapshot's build files"
    );
    assert_eq!(http.sent().len(), before);

    Ok(())
}

fn simulated_kitchen() -> Application {
    app::testing::configure()
        .with_env("KITCHEN_SIMULATE_GITHUB_TOKEN", "simulated")
        .create()
}

#[laravel::test(app = simulated_kitchen)]
async fn simulated_github_proves_absence_and_refuses_an_image(_app: Application) -> laravel::Result<()> {
    let repository: Repository = "acme/widgets".parse().unwrap();
    let person = |setup: Option<&str>| github::SimulatedPerson {
        login: "alice".to_owned(),
        member: true,
        repositories: [(repository.clone(), github::RepositoryAccess::Write)].into(),
        kitchen_setup: setup.map(str::to_owned),
        ..Default::default()
    };
    let widgets = person(None).named(&repository);
    let _http = client::fake().prevent_stray_requests();

    let token = person(None).token()?;
    assert_eq!(
        launch::image_at(&token, &widgets).await?,
        ImageAt::Legacy(Legacy::NoSetupFile)
    );
    let token = person(Some("[setup]\napt = [\"jq\"]\n")).token()?;
    assert_eq!(
        launch::image_at(&token, &widgets).await?,
        ImageAt::Legacy(Legacy::NoImage)
    );
    let token = person(Some("[image]\ndockerfile = \"Dockerfile\"\n")).token()?;
    let error = launch::image_at(&token, &widgets).await.expect_err("no Git objects");
    assert!(
        error.to_string().contains("simulated GitHub keeps no Git objects"),
        "{error}"
    );

    Ok(())
}

/// Main's Launch reads `kitchen-setup.toml` with one request. The snapshot's count depends on the
/// depth of the selected paths, not on how many other files the repository has.
#[laravel::test]
async fn the_request_count_does_not_grow_with_unrelated_files(_app: Application) -> laravel::Result<()> {
    let _http = client::fake()
        .with("api.github.com/*/contents/kitchen-setup.toml", "[features]\n")
        .prevent_stray_requests();
    github::file(&token(), &"acme/widgets".parse().unwrap(), "kitchen-setup.toml", None).await?;
    let main_requests = _http.sent().len();
    drop(_http);

    let mut counts = Vec::new();
    for unrelated in [10, 10_000] {
        let names: Vec<(String, Vec<u8>)> = (0..unrelated)
            .map(|n| {
                (
                    format!("{}/file-{n}.txt", if n % 2 == 0 { "src" } else { ".kitchen/other" }),
                    format!("{n}\n").into_bytes(),
                )
            })
            .collect();
        let mut files = opted_in();
        files.extend(
            names
                .iter()
                .map(|(path, bytes)| (path.as_str(), "100644", bytes.as_slice())),
        );
        let (snapshot, git, http) = snapshot_of(&files).await?;
        let surviving: Vec<_> = snapshot.entries.iter().map(|entry| entry.path.clone()).collect();
        snapshot.bodies(&token(), &surviving).await?;
        let main = git.lock().unwrap().branches["main"].clone();
        let selected: HashSet<String> = [
            "kitchen-setup.toml",
            ".kitchen/Dockerfile.dockerignore",
            ".kitchen/packages.txt",
            ".kitchen/conf/apt/sources.list",
            ".kitchen/bin/run",
            ".kitchen/data/blob.bin",
            ".kitchen/Dockerfile",
        ]
        .iter()
        .map(|path| git.lock().unwrap().blob_id(&main, path))
        .collect();
        for blob in blobs_read(&http) {
            assert!(selected.contains(&blob), "an unselected blob was read: {blob}");
        }
        http.assert_not_sent(|request| {
            request.url().contains("/contents/")
                || request.url().contains("recursive")
                || request.url().contains("upload-pack")
        });
        counts.push(http.sent().len());
    }
    eprintln!(
        "472-snapshot perf: main reads the config with {main_requests} request; the snapshot and every body take {counts:?} requests with 10 and 10000 unrelated files"
    );
    assert_eq!(main_requests, 1);
    assert_eq!(counts[0], counts[1], "more unrelated files cost no request");

    Ok(())
}
