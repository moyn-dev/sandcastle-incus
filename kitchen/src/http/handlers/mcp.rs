mod boxes;

use laravel::auth::RequestGuard;
use laravel::prelude::*;
use serde_json::{Value, json};

use crate::actions::github::{GitHubSource, GitHubTokenNeeded};
use crate::actions::{attention, reach, redact, threads};
use crate::http::guards::JotTokens;
use crate::models::{BoxId, BoxRecord, User};

struct Tool {
    name: &'static str,
    description: &'static str,
    required: &'static [&'static str],
    optional: &'static [&'static str],
}

const fn tool(
    name: &'static str,
    description: &'static str,
    required: &'static [&'static str],
    optional: &'static [&'static str],
) -> Tool {
    Tool {
        name,
        description,
        required,
        optional,
    }
}

const TOOLS: &[Tool] = &[
    tool(
        "whoami",
        "Show your Kitchen login, organization and GitHub access.",
        &[],
        &[],
    ),
    tool(
        "list_boxes",
        "List your Boxes by default. Choose others or deleted for another view.",
        &[],
        &["view"],
    ),
    tool(
        "box_status",
        "Show a Box's state, latest job and T3 counts.",
        &["box"],
        &[],
    ),
    tool(
        "box_stats",
        "Show a Box's statistics over a range (1h, 6h, 24h, 7d or 30d, default 24h): CPU, memory, disk and network I/O, tokens per model, tool calls, threads and failed tool calls, as buckets with gaps as null and totals. Reads stored samples only.",
        &["box"],
        &["range"],
    ),
    tool(
        "launch_box",
        "Launch a repository, issue or pull request. Optionally wait for the job. With a message the Box starts that thread (title and model optional, as for start_thread) in place of the default one that reads the issue or pull request; a Box that is ready or launching already answers 409, so use start_thread there.",
        &["target"],
        &["wait", "message", "title", "model"],
    ),
    tool(
        "job_log",
        "Read a job log after an optional line ID.",
        &["job"],
        &["after"],
    ),
    tool(
        "pair_link",
        "Create a private T3 pairing link. Share it only with the caller. open_url is a stable Kitchen link that opens the Box's T3 already paired for whoever signs in and may reach the Box.",
        &["box"],
        &[],
    ),
    tool("stop_box", "Stop a Box you launched.", &["box"], &[]),
    tool(
        "delete_box",
        "Delete a Box you launched. Repeat its exact name in confirm.",
        &["box", "confirm"],
        &[],
    ),
    tool("list_sessions", "List the Box's agent sessions.", &["box"], &[]),
    tool(
        "read_session",
        "Read a redacted session from an offset (a byte, or a row for agy), or its tail. agent is the session's agent from list_sessions, claude by default.",
        &["box", "session"],
        &["from", "agent"],
    ),
    tool("list_threads", "List T3 threads on a running Box.", &["box"], &[]),
    tool("show_thread", "Read one T3 thread by ID.", &["box", "thread"], &[]),
    tool(
        "start_thread",
        "Start a T3 thread with a message.",
        &["box", "message"],
        &["title", "model"],
    ),
    tool(
        "send",
        "Queue a message. Optionally supply a JSON output schema and wait up to two minutes. Follow working runs with show_thread.",
        &["box", "thread", "message"],
        &["wait", "schema"],
    ),
    tool(
        "attention",
        "Find threads waiting for you across running Boxes you can reach.",
        &[],
        &[],
    ),
];

impl Tool {
    fn schema(&self) -> Value {
        let properties: serde_json::Map<_, _> = self
            .required
            .iter()
            .chain(self.optional)
            .map(|&field| {
                let rule = match field {
                    "wait" => json!({"type":"boolean"}),
                    "job" | "after" | "from" => json!({"type":"integer","minimum":0}),
                    "schema" => json!({"type":"object"}),
                    "view" => json!({"type":"string","enum":["mine","others","deleted"]}),
                    "range" => json!({"type":"string","enum":["1h","6h","24h","7d","30d"]}),
                    "agent" => json!({"type":"string","enum":["claude","codex","agy"]}),
                    "box" => json!({"type":"string","minLength":1,"description":"The Box's machine name or its ID, such as B-42."}),
                    _ => json!({"type":"string","minLength":1}),
                };
                (field.to_owned(), rule)
            })
            .collect();
        json!({"name":self.name,"description":self.description,"inputSchema":{
            "type":"object","properties":properties,"required":self.required,"additionalProperties":false
        }})
    }

    fn accepts(&self, args: &Value) -> bool {
        let Some(fields) = args.as_object() else { return false };
        let schema = self.schema();
        self.required.iter().all(|&key| fields.contains_key(key))
            && fields.iter().all(|(key, value)| {
                let rule = &schema["inputSchema"]["properties"][key];
                match rule["type"].as_str() {
                    Some("boolean") => value.is_boolean(),
                    Some("integer") => value.is_u64(),
                    Some("object") => value.is_object(),
                    Some("string") => {
                        value.as_str().is_some_and(|s| !s.trim().is_empty())
                            && rule["enum"].as_array().is_none_or(|values| values.contains(value))
                    }
                    _ => false,
                }
            })
    }

    async fn call(&self, user: &User, args: &Value) -> laravel::Result<Value> {
        let mut args = args.clone();
        if let Some(typed) = args["box"].as_str() {
            args["box"] = json!(machine_named(typed).await?);
        }
        let args = &args;
        match self.name {
            "attention" => attention::waiting(user).await,
            "list_threads" | "show_thread" | "start_thread" | "send" => {
                let record = reach::find_box(GitHubSource::Mcp, user, args["box"].as_str().unwrap()).await?;
                threads::call(&record, self.name, args).await
            }
            name => {
                let mut answer = boxes::call(user, name, args).await?;
                if name == "box_status" && answer["reach"] == true {
                    answer["t3"] = attention::summary(user, args["box"].as_str().unwrap(), &answer["state"]).await?;
                }
                if name != "pair_link" {
                    redact_fields(&mut answer);
                }
                Ok(answer)
            }
        }
    }
}

/// The machine name a `box` argument names: a machine name, or a Box's visible ID such as `B-42`
/// (#421). A Box whose machine name is the typed text wins. Whether the person may see the Box is
/// asked later, by machine name, so an ID of a Box they do not see is a `404` like its name.
async fn machine_named(typed: &str) -> laravel::Result<String> {
    if let Ok(BoxId(id)) = typed.parse()
        && !BoxRecord::query().filter(BoxRecord::machine.eq(typed)).exists().await?
        && let Some(record) = BoxRecord::find(id).await?
    {
        return Ok(record.machine);
    }

    Ok(typed.to_owned())
}

fn redact_fields(value: &mut Value) {
    match value {
        Value::String(s) => *s = redact::redact(s),
        Value::Array(values) => values.iter_mut().for_each(redact_fields),
        Value::Object(fields) => fields.values_mut().for_each(redact_fields),
        _ => {}
    }
}

fn error(id: &Value, status: StatusCode, code: i32, message: &str) -> Response {
    (
        status,
        Json(json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})),
    )
        .into_response()
}

fn refusal(failed: &laravel::Error) -> String {
    if failed.is::<GitHubTokenNeeded>() {
        return "Sign in to the Kitchen with GitHub again.".into();
    }
    match failed.status().as_u16() {
        404 => "No such item, or you do not have access to it.".into(),
        401 | 403 | 409 | 422 | 502 | 503 if failed.chain().count() == 1 => redact::redact(&failed.to_string()),
        _ => "The Kitchen could not complete the request.".into(),
    }
}

pub async fn store(request: Request) -> Response {
    if request
        .header("origin")
        .is_some_and(|origin| !origin.eq_ignore_ascii_case(laravel::config().app.url.trim_end_matches('/')))
    {
        return error(
            &Value::Null,
            StatusCode::FORBIDDEN,
            -32001,
            "This origin cannot call the Kitchen.",
        );
    }
    let rpc = request
        .content()
        .and_then(|bytes| serde_json::from_slice::<Value>(bytes).ok());
    let id = rpc
        .as_ref()
        .and_then(|rpc| rpc.get("id"))
        .filter(|id| id.is_string() || id.is_number())
        .unwrap_or(&Value::Null);
    let user = match JotTokens.user(&request).await {
        Ok(Some(user)) => user,
        Ok(None) => {
            return error(
                id,
                StatusCode::UNAUTHORIZED,
                -32001,
                "Supply a jot automation token as a bearer.",
            );
        }
        Err(failed) => return error(id, failed.status(), -32001, &refusal(&failed)),
    };
    let Some(rpc) = rpc.as_ref() else {
        return error(id, StatusCode::BAD_REQUEST, -32700, "Invalid JSON.");
    };
    let invalid = || error(id, StatusCode::BAD_REQUEST, -32600, "Invalid JSON-RPC request.");
    let Some(method) = rpc["method"].as_str() else {
        return invalid();
    };
    if rpc["jsonrpc"] != "2.0" {
        return invalid();
    }
    if rpc.get("id").is_none() && method.starts_with("notifications/") {
        return StatusCode::ACCEPTED.into_response();
    }
    if id.is_null() {
        return invalid();
    }
    let params = &rpc["params"];
    let result = match method {
        "initialize" => {
            let version = params["protocolVersion"]
                .as_str()
                .filter(|v| matches!(*v, "2025-03-26" | "2025-06-18" | "2025-11-25"))
                .unwrap_or("2025-11-25");
            json!({"protocolVersion":version,"capabilities":{"tools":{}},"serverInfo":{"name":"kitchen","version":crate::build::VERSION}})
        }
        "ping" => json!({}),
        "tools/list" => json!({"tools":TOOLS.iter().map(Tool::schema).collect::<Vec<_>>()}),
        "tools/call" => {
            let Some(tool) = TOOLS.iter().find(|t| params["name"] == t.name) else {
                return error(id, StatusCode::OK, -32602, "Unknown tool.");
            };
            let empty = json!({});
            let args = params.get("arguments").unwrap_or(&empty);
            if !tool.accepts(args) {
                return error(id, StatusCode::OK, -32602, "Invalid tool arguments.");
            }
            match tool.call(&user, args).await {
                Ok(value) => {
                    let content = if value.is_object() {
                        value
                    } else {
                        json!({"value":value})
                    };
                    json!({"content":[{"type":"text","text":content.to_string()}],"structuredContent":content,"isError":false})
                }
                Err(failed) => json!({"content":[{"type":"text","text":refusal(&failed)}],"isError":true}),
            }
        }
        _ => return error(id, StatusCode::OK, -32601, "Unknown method."),
    };
    Json(json!({"jsonrpc":"2.0","id":id,"result":result})).into_response()
}
