mod support;

use std::os::unix::fs::PermissionsExt;
use std::{env, fs, process as os};

use app::actions::threads;
use laravel::process;
use laravel::testing::prelude::*;
use serde_json::json;
use support::cli::*;

const RUNNING: &str = r#"{"listings":[{"entries":[{"kind":"machine","name":"bob-kitchen-7","state":"running"}]}]}"#;

fn stand_ins() -> Application {
    let dir = env::temp_dir().join(format!("kitchen-threads-{}", os::id()));
    fs::create_dir_all(dir.join("kitchen")).unwrap();
    let sc = r#"#!/bin/sh
set -eu
export HOME=$(dirname "$0")
export PATH="$HOME:$PATH"
if [ "$1" = ls ]; then cat "$HOME/listing"; exit; fi
[ "$1 $2 $3 $4" = "connect -q /sc/acme/boxes/bob-kitchen-7 --" ]
exec sh -c "$5"
"#;
    let t3 = r#"#!/bin/sh
set -eu
[ "$PWD" = "$HOME/kitchen" ]
[ "$1" = thread ]
printf '%s\n' "$@" > "$HOME/args"
case "$2" in
  list) [ "$*" = "thread list --json" ]; echo '[{"threadId":"abc"}]' ;;
  show) [ "$*" = "thread show abc --json" ]; echo '{"messages":[{"text":"Proceed? ghp_123456789012345678901234"}]}' ;;
  start) cat > "$HOME/input"; echo '{"threadId":"new"}' ;;
  send)
    [ "$3 $4" = "abc -" ]
    cat > "$HOME/input"
    case "$(cat "$HOME/input")" in
      failure) echo '{"error":"run failed"}'; echo 'Run ended.' >&2; exit 1 ;;
      ask) echo '{"status":"waiting","reply":null}'; exit 2 ;;
    esac
    if [ "$5" = --wait ]; then
        [ "$6" = --output-schema ] && [ "$8" = --json ]
        cat "$7" > "$HOME/schema"
        echo "$7" > "$HOME/path"
        echo '{"output":{"ok":true}}'
    else
        [ "$5" = --json ]
        echo '{"status":"queued"}'
    fi ;;
  *) exit 1 ;;
esac
"#;
    for (name, script) in [("sc", sc), ("t3", t3)] {
        let path = dir.join(name);
        fs::write(&path, script).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    fs::write(dir.join("listing"), RUNNING).unwrap();
    kitchen()
        .with_env("KITCHEN_SC_BIN", dir.join("sc").display().to_string())
        .create()
}

#[laravel::test(app = stand_ins)]
async fn thread_commands_run_in_the_project_and_keep_the_message_on_stdin(app: Application) -> laravel::Result<()> {
    sign_in(&app, &Person::new("bob")).await;
    let (record, _) = launched_box("bob", "kitchen", 7).await?;
    let dir = env::temp_dir().join(format!("kitchen-threads-{}", os::id()));
    let read = |file: &str| fs::read_to_string(dir.join(file)).unwrap();
    let list = threads::call(&record, "list_threads", &json!({})).await?;
    assert_eq!(list, json!([{"threadId":"abc"}]));
    let show = threads::call(&record, "show_thread", &json!({"thread":"abc"})).await?;
    assert_eq!(show["messages"][0]["text"], "Proceed? [secret]");

    let title = "Bob's $(date)";
    let message = "What's next?\n  $(date)\n";
    let args = json!({"title":title,"message":message,"model":"codex/gpt-5"});
    assert_eq!(threads::call(&record, "start_thread", &args).await?["threadId"], "new");
    assert_eq!(read("input"), message);
    assert_eq!(
        read("args"),
        format!("thread\nstart\n.\n-\n--provider\ncodex\n--model\ngpt-5\n--title\n{title}\n--json\n")
    );

    let mut args = json!({"thread":"abc","message":message});
    assert_eq!(threads::call(&record, "send", &args).await?["status"], "queued");
    args["wait"] = json!(true);
    args["schema"] = json!({"type":"object","description":"It's\nmultiline"});
    assert_eq!(threads::call(&record, "send", &args).await?["output"]["ok"], true);
    assert_eq!(read("input"), message);
    assert_eq!(read("schema"), args["schema"].to_string());
    assert!(!std::path::Path::new(read("path").trim()).exists());

    let args = json!({"thread":"abc","message":"failure","wait":true});
    assert_eq!(
        threads::call(&record, "send", &args).await?,
        json!({"state":"failed","error":"run failed"})
    );
    let args = json!({"thread":"abc","message":"ask","wait":true});
    let waiting = threads::call(&record, "send", &args).await?;
    assert_eq!(waiting["state"], "waiting_for_you");
    assert_eq!(waiting["latest"], show);
    fs::remove_dir_all(dir)?;
    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn wait_stops_after_two_minutes_and_a_stopped_box_never_connects(app: Application) -> laravel::Result<()> {
    sign_in(&app, &Person::new("bob")).await;
    let (record, _) = launched_box("bob", "kitchen", 7).await?;
    let args = json!({"thread":"abc","message":"wait","wait":true});
    let running = process::fake()
        .with("sc ls*", RUNNING)
        .with("sc connect*", process::result().timed_out());
    assert_eq!(threads::call(&record, "send", &args).await?, json!({"state":"working"}));
    running.assert_ran_where(|cmd| cmd.command().contains("connect") && cmd.timeout().unwrap().as_secs() == 120);
    drop(running);

    let stopped = process::fake().with("sc ls*", RUNNING.replace("running", "stopped"));
    assert_eq!(threads::call(&record, "send", &args).await.unwrap_err().status(), 409);
    assert!(stopped.ran().iter().all(|cmd| cmd.command().starts_with("sc ls ")));
    Ok(())
}

/// The script's answer in a live handoff on T3 0.1.13 (#524).
const HANDOFF: &str = r#"{"thread":"73b56c44-deb2-4759-844c-d1d2cb1949a6","from":"mcp:0e4961e5-f326-459a-945d-437cdf59d2ac","link":"https://3773-box.example.dev/threads/e510fa94-e867-494b-9be4-27d7a3995722/73b56c44-deb2-4759-844c-d1d2cb1949a6"}"#;

#[laravel::test(app = simulated_app)]
async fn handoff_thread_hands_the_box_its_script_with_the_thread_and_note(app: Application) -> laravel::Result<()> {
    sign_in(&app, &Person::new("bob")).await;
    let (record, _) = launched_box("bob", "kitchen", 7).await?;
    let processes = process::fake()
        .with("sc ls*", RUNNING)
        .with("sc connect -q */bob-kitchen-7 -- *bash -s*", format!("{HANDOFF}\n"))
        .prevent_stray_processes();
    let thread = "mcp:0e4961e5-f326-459a-945d-437cdf59d2ac";
    let note = "It's done: $(date)\n`next`";
    let args = json!({"thread":thread,"note":note});
    let answer = threads::call(&record, "handoff_thread", &args).await?;
    assert_eq!(answer, serde_json::from_str::<serde_json::Value>(HANDOFF)?);

    // The Box's bash reads the thread and the note as they were given.
    let sent = processes
        .ran()
        .into_iter()
        .find(|cmd| cmd.command().contains(" connect "))
        .unwrap();
    let script = String::from_utf8_lossy(sent.input().unwrap_or_default()).into_owned();
    assert!(script.ends_with(include_str!("../src/actions/handoff.sh")));
    let lines = script.strip_suffix(include_str!("../src/actions/handoff.sh")).unwrap();
    let read = os::Command::new("bash")
        .arg("-c")
        .arg(format!("{lines}printf '%s\\0%s' \"$thread\" \"$note\""))
        .output()?;
    assert_eq!(String::from_utf8(read.stdout)?, format!("{thread}\0{note}"));
    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn handoff_thread_reports_what_the_box_could_not_do(app: Application) -> laravel::Result<()> {
    sign_in(&app, &Person::new("bob")).await;
    let (record, _) = launched_box("bob", "kitchen", 7).await?;
    let failing = process::fake().with("sc ls*", RUNNING).with(
        "sc connect*",
        process::result()
            .output("{\"error\":\"No such thread.\"}\n")
            .exit_code(1),
    );
    let failed = threads::call(&record, "handoff_thread", &json!({"thread":"gone"}))
        .await
        .unwrap_err();
    assert_eq!(
        (failed.status().as_u16(), failed.to_string()),
        (502, "No such thread.".to_owned())
    );
    drop(failing);

    let halfway = process::fake().with("sc ls*", RUNNING).with(
        "sc connect*",
        process::result()
            .output("{\"error\":\"The new thread was started, but the handoff stopped before the old thread settled.\",\"thread\":\"thr-new\"}\n")
            .exit_code(1),
    );
    let failed = threads::call(&record, "handoff_thread", &json!({"thread":"abc"}))
        .await
        .unwrap_err();
    assert_eq!(
        (failed.status().as_u16(), failed.to_string()),
        (
            502,
            "The new thread was started, but the handoff stopped before the old thread settled. \
             The new thread is thr-new: use it, do not hand the thread off again."
                .to_owned()
        )
    );
    drop(halfway);

    let silent = process::fake()
        .with("sc ls*", RUNNING)
        .with("sc connect*", "bash: t3: command not found\n");
    let failed = threads::call(&record, "handoff_thread", &json!({"thread":"abc"}))
        .await
        .unwrap_err();
    assert_eq!(failed.status().as_u16(), 502);
    drop(silent);

    let flag = process::fake().with("sc ls*", RUNNING);
    let refused = threads::call(&record, "handoff_thread", &json!({"thread":"--help"}))
        .await
        .unwrap_err();
    assert_eq!(refused.status().as_u16(), 422);
    assert!(flag.ran().iter().all(|cmd| !cmd.command().contains(" connect ")));
    Ok(())
}
