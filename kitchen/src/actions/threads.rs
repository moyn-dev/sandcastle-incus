use laravel::prelude::*;
use laravel::process::ProcessTimedOut;
use serde_json::{Value, json};

use crate::actions::redact::Redactor;
use crate::actions::sc;
use crate::actions::sessions::BoxState;
use crate::models::BoxRecord;

pub async fn call(record: &BoxRecord, name: &str, args: &Value) -> laravel::Result<Value> {
    match BoxState::of(record).await {
        BoxState::Running => {}
        BoxState::Stopped => return Err(laravel::abort_with(409, "The Box is stopped.")),
        BoxState::Absent => return Err(laravel::abort_with(404, "The Box is absent.")),
        BoxState::Unknown => return Err(laravel::abort_with(503, "Sandcastle did not answer.")),
    }

    let known = Redactor::of_box(record).await?;
    let thread = || {
        required(args, "thread").and_then(|id| {
            if id.starts_with('-') {
                return Err(laravel::abort_with(422, "Give a thread id."));
            }
            Ok(id)
        })
    };
    let command = match name {
        "list_threads" => list(),
        "show_thread" => show(thread()?),
        "start_thread" => start(args),
        "send" => send(thread()?, args),
        "handoff_thread" => return handoff(record, thread()?, args["note"].as_str().unwrap_or(""), &known).await,
        _ => return Err(laravel::abort_with(422, "Unknown thread command.")),
    };
    let mut input = String::new();
    if name == "send"
        && let Some(schema) = args.get("schema")
    {
        if !schema.is_object() {
            return Err(laravel::abort_with(422, "Give a JSON Schema object."));
        }
        input.push_str(&schema.to_string());
        input.push('\n');
    }
    if matches!(name, "send" | "start_thread") {
        input.push_str(required(args, "message")?);
    }
    let wait = name == "send" && args["wait"] == true;
    let mut answer = run(record, &command, input, wait, &known).await?;
    // T3 0.1.13 prints a null reply when a run needs input.
    if name == "send"
        && answer["state"] == "waiting_for_you"
        && answer["reply"].is_null()
        && answer["question"].is_null()
        && BoxState::of(record).await == BoxState::Running
        && let Ok(latest) = run(record, &show(thread()?), String::new(), false, &known).await
    {
        answer["latest"] = latest;
    }
    Ok(answer)
}

fn required<'a>(args: &'a Value, key: &str) -> laravel::Result<&'a str> {
    args[key]
        .as_str()
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| laravel::abort_with(422, format!("Give a {key}.")))
}

fn list() -> String {
    "t3 thread list".to_owned()
}

fn show(thread: &str) -> String {
    format!("t3 thread show {}", quoted(thread))
}

fn start(args: &Value) -> String {
    let (provider, model) = provider_and_model(args["model"].as_str());
    let mut command = format!(
        "t3 thread start . - --provider {} --model {}",
        quoted(provider),
        quoted(model)
    );
    if let Some(title) = args["title"].as_str() {
        command.push_str(&format!(" --title {}", quoted(title)));
    }
    command
}

/// T3's provider and model for a model as `start_thread` and `launch_box` take it: `provider/model`,
/// a `gpt-…` model for Codex, any other for Claude, and the Launch's default without one.
pub fn provider_and_model(model: Option<&str>) -> (&str, &str) {
    const LAUNCH_MODEL: &str = "claude-opus-5-5";
    let model = model.unwrap_or(LAUNCH_MODEL);
    model.split_once('/').unwrap_or_else(|| {
        (
            if model.starts_with("gpt-") {
                "codex"
            } else {
                "claudeAgent"
            },
            model,
        )
    })
}

fn send(thread: &str, args: &Value) -> String {
    let mut command = format!("t3 thread send {} -", quoted(thread));
    if args["wait"] == true {
        command.push_str(" --wait");
    }
    if args.get("schema").is_some() {
        // Only the first line is the compact schema. T3 reads the remaining stdin unchanged.
        command = format!(
            r#"schema=$(mktemp) || exit 1
trap 'rm -f "$schema"' EXIT
IFS= read -r line && printf '%s' "$line" > "$schema" || exit 1
{command} --output-schema "$schema""#
        );
    }
    command
}

/// Hands a thread off to a new one that starts from T3's summary of it (`handoff.sh`).
async fn handoff(record: &BoxRecord, thread: &str, note: &str, known: &Redactor) -> laravel::Result<Value> {
    let script = format!(
        "thread={}\nnote={}\n{}",
        quoted(thread),
        quoted(note),
        include_str!("handoff.sh")
    );
    let result = sc::connect(&record.name()?, "bash -s")?
        .input(script)
        .timeout(60.seconds())
        .run()
        .await;
    // sc collapses the script's status: its last JSON line tells.
    let mut answer = result
        .ok()
        .and_then(|result| {
            result
                .output()
                .lines()
                .rev()
                .find_map(|line| serde_json::from_str::<Value>(line).ok())
        })
        .filter(Value::is_object)
        .ok_or_else(|| laravel::abort_with(502, "The Box did not hand the thread off."))?;
    if let Some(error) = answer["error"].as_str() {
        let error = match answer["thread"].as_str() {
            Some(started) => format!("{error} The new thread is {started}: use it, do not hand the thread off again."),
            None => error.to_owned(),
        };
        return Err(laravel::abort_with(502, known.text(&error)));
    }
    redact(&mut answer, known);
    Ok(answer)
}

fn quoted(word: &str) -> String {
    format!("'{}'", word.replace('\'', "'\\''"))
}

async fn run(record: &BoxRecord, command: &str, input: String, wait: bool, known: &Redactor) -> laravel::Result<Value> {
    // sc collapses nonzero remote statuses. Keep T3's status on its own final line.
    let script = format!(
        "if [ -r ~/.kitchen-setup/shell.sh ]; then . ~/.kitchen-setup/shell.sh; fi\ncd \"$HOME\"/{} || exit 1\n{command} --json 2>&1\nprintf '\\n%s\\n' \"$?\"",
        // A Box for a link has no clone of its own repository: it works in `~/link`.
        quoted(
            record
                .target()?
                .repository()
                .map_or("link", |repository| repository.name())
        )
    );
    let process = sc::connect(&record.name()?, &script)?.input(input);
    let result = process
        .timeout(if wait { 120.seconds() } else { 30.seconds() })
        .run()
        .await;
    match result {
        Ok(result) if result.successful() => parse(&result.output(), known),
        Err(error) if wait && error.is::<ProcessTimedOut>() => Ok(json!({"state": "working"})),
        _ => Err(laravel::abort_with(502, "The Box did not answer the T3 command.")),
    }
}

fn parse(output: &str, known: &Redactor) -> laravel::Result<Value> {
    let invalid = || laravel::abort_with(502, "T3 did not return a thread result.");
    let (body, code) = output.trim_end().rsplit_once('\n').ok_or_else(invalid)?;
    // A failed run prints one JSON line followed by a diagnostic.
    let value = serde_json::from_str(body)
        .ok()
        .or_else(|| body.lines().find_map(|line| serde_json::from_str(line).ok()));
    let mut value = match (code, value) {
        ("0", Some(value)) => value,
        ("1" | "2", value) => {
            let mut answer = match value {
                Some(object @ Value::Object(_)) => object,
                _ if code == "2" => json!({"question":body.trim()}),
                _ => json!({"error":body.trim()}),
            };
            answer["state"] = if code == "2" {
                json!("waiting_for_you")
            } else {
                json!("failed")
            };
            answer
        }
        _ => return Err(invalid()),
    };
    redact(&mut value, known);
    Ok(value)
}

fn redact(value: &mut Value, known: &Redactor) {
    match value {
        Value::String(text) => *text = known.text(text),
        Value::Array(values) => values.iter_mut().for_each(|v| redact(v, known)),
        Value::Object(fields) => {
            for (key, mut v) in std::mem::take(fields) {
                let lower = key.to_ascii_lowercase();
                if lower.ends_with("token") || lower.ends_with("password") || lower.ends_with("secret") {
                    v = json!("[secret]");
                } else {
                    redact(&mut v, known);
                }
                fields.insert(known.text(&key), v);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_json_before_a_run_diagnostic_and_redacts_decoded_fields() {
        let known = Redactor::knowing(["sensitive value".to_owned()]);
        let answer = parse(
            "{\"error\":\"sensitive\\u0020value\",\"output\":[{\"token\":\"opaque\"}]}\nRun failed.\n\n1\n",
            &known,
        )
        .unwrap();
        assert_eq!(
            answer,
            json!({"state":"failed","error":"[secret]","output":[{"token":"[secret]"}]})
        );
        assert!(parse("sensitive value\n0\n", &known).is_err());
    }
}
