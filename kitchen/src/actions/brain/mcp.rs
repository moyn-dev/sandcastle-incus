//! The brain's `put_page`, over MCP's streamable HTTP at `<brain>/mcp`, as kitchen-setup wrote its
//! pages. The brain may answer plain JSON or server-sent events.

use laravel::http::client::{self, Response};
use laravel::prelude::*;
use serde_json::{Value, json};

use super::Settings;
use super::page::{ERROR_CHARS, one_line};

const PROTOCOL: &str = "2025-06-18";
const SOURCE: &str = "sessions";

/// Writes `content` as the page `slug` in the brain's source `sessions`, replacing it.
pub async fn put_page(settings: &Settings, slug: &str, content: &str) -> laravel::Result<()> {
    let (started, session) = post(
        settings,
        None,
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": PROTOCOL,
            "capabilities": {},
            "clientInfo": {"name": "kitchen", "version": crate::build::VERSION},
        }}),
    )
    .await?;
    match started {
        Some(answer) if answer.get("error").is_none() => {}
        Some(answer) => return Err(failed(settings, "initialize", &answer["error"])),
        None => return Err(laravel::Error::msg("the brain did not answer initialize")),
    }
    let session = session.as_deref();
    post(
        settings,
        session,
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
    )
    .await?;

    let (done, _) = post(
        settings,
        session,
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {
            "name": "put_page",
            "arguments": {
                "slug": slug,
                "content": content,
                "source_id": SOURCE,
                "force": true,
                "content_origin": "inferred",
                "reason": "the Kitchen: the summary of a deleted box's sessions",
            },
        }}),
    )
    .await?;
    let Some(done) = done else {
        return Err(laravel::Error::msg("the brain did not answer put_page"));
    };
    if let Some(error) = done.get("error") {
        return Err(failed(settings, "put_page", error));
    }
    if done["result"]["isError"] == true {
        let said: String = done["result"]["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|block| block["text"].as_str())
            .collect();
        return Err(laravel::Error::msg(format!(
            "the brain refused put_page: {}",
            one_line(
                &settings.scrub(if said.is_empty() { "failed" } else { &said }),
                ERROR_CHARS
            )
        )));
    }

    Ok(())
}

fn failed(settings: &Settings, method: &str, error: &Value) -> laravel::Error {
    let said = error["message"]
        .as_str()
        .map_or_else(|| error.to_string(), str::to_owned);
    laravel::Error::msg(format!(
        "the brain refused {method}: {}",
        one_line(&settings.scrub(&said), ERROR_CHARS)
    ))
}

/// One JSON-RPC message: the answer with the message's id, if it has one, and the session the
/// brain names.
async fn post(
    settings: &Settings,
    session: Option<&str>,
    message: Value,
) -> laravel::Result<(Option<Value>, Option<String>)> {
    let mut request = client::post(format!("{}/mcp", settings.brain_url.trim_end_matches('/')))
        .token(&settings.brain_token)
        .header("accept", "application/json, text/event-stream")
        .header("mcp-protocol-version", PROTOCOL)
        .json(&message)
        .timeout(120.seconds());
    if let Some(session) = session {
        request = request.header("mcp-session-id", session);
    }
    let response = request
        .await
        .map_err(|error| laravel::Error::msg(format!("the brain did not answer: {error}")))?;
    if !response.successful() {
        return Err(laravel::Error::msg(format!(
            "the brain answered HTTP {}: {}",
            response.status().as_u16(),
            one_line(&settings.scrub(&response.text()), ERROR_CHARS)
        )));
    }
    let named = response
        .header("mcp-session-id")
        .map(str::to_owned)
        .or_else(|| session.map(str::to_owned));
    let answer = match message.get("id") {
        Some(id) => answer(&response, id)?,
        None => None,
    };

    Ok((answer, named))
}

/// The JSON-RPC answer to `id` in a response, plain JSON or server-sent events.
fn answer(response: &Response, id: &Value) -> laravel::Result<Option<Value>> {
    let text = response.text();
    let unreadable = || laravel::Error::msg("the brain's answer is not JSON-RPC");
    let messages: Vec<Value> = if response
        .header("content-type")
        .is_some_and(|kind| kind.contains("text/event-stream"))
    {
        text.replace("\r\n", "\n")
            .split("\n\n")
            .filter_map(|event| {
                let data: Vec<&str> = event
                    .lines()
                    .filter_map(|line| line.strip_prefix("data:"))
                    .map(str::trim_start)
                    .collect();
                (!data.is_empty()).then(|| data.join("\n"))
            })
            .filter(|data| !data.trim().is_empty())
            .map(|data| serde_json::from_str(&data).map_err(|_| unreadable()))
            .collect::<laravel::Result<_>>()?
    } else if text.trim().is_empty() {
        Vec::new()
    } else {
        vec![serde_json::from_str(&text).map_err(|_| unreadable())?]
    };

    Ok(messages.into_iter().find(|message| message.get("id") == Some(id)))
}
