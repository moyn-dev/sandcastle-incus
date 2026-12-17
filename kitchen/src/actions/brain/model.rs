//! The model, through Anthropic's Messages API at the configured base URL, as kitchen-setup
//! asked its model proxy.

use laravel::http::client;
use laravel::prelude::*;
use serde_json::{Value, json};

use super::Settings;

/// The most the model may write. The page's sections stay under 450 words, and a model that
/// thinks first or writes long must still reach the last one. An answer cut at this limit is no
/// page.
const MAX_TOKENS: u64 = 4000;

/// The model's answer to `prompt`. An error names the status, never the body, which may repeat
/// the request.
pub async fn ask(settings: &Settings, prompt: &str) -> laravel::Result<String> {
    ask_at(&settings.model_url, &settings.model_key, &settings.model, prompt).await
}

/// [`ask`] of a model at `url` with `key`, for another reader than the brain: the evaluation of a
/// session (#436).
pub async fn ask_at(url: &str, key: &str, model: &str, prompt: &str) -> laravel::Result<String> {
    let response = client::post(format!("{}/v1/messages", url.trim_end_matches('/')))
        .header("x-api-key", key)
        .token(key)
        .header("anthropic-version", "2023-06-01")
        .json(json!({
            "model": model,
            "max_tokens": MAX_TOKENS,
            "messages": [{ "role": "user", "content": prompt }],
        }))
        .timeout(180.seconds())
        .await
        .map_err(|error| laravel::Error::msg(format!("the model did not answer: {error}")))?;
    if !response.successful() {
        return Err(laravel::Error::msg(format!(
            "the model answered HTTP {}",
            response.status().as_u16()
        )));
    }
    let answer: Value = response
        .json()
        .map_err(|_| laravel::Error::msg("the model's answer is not JSON"))?;
    if answer["stop_reason"] == "max_tokens" {
        return Err(laravel::Error::msg("the model's answer was cut at max_tokens"));
    }
    let text: String = answer["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|block| block["type"] == "text")
        .filter_map(|block| block["text"].as_str())
        .collect();
    if text.trim().is_empty() {
        return Err(laravel::Error::msg("the model gave no summary"));
    }

    Ok(text)
}
