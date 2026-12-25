use laravel::prelude::*;
use laravel::rate_limit::{self, Limit};
use serde_json::json;

use crate::actions::workstation_boxes::{self, Reported};
use crate::actions::workstation_keys;

#[laravel::input]
pub struct Report {
    r#box: Option<String>,
    result: Option<String>,
    link_until: Option<String>,
    message: Option<String>,
}

/// What a Workstation's service did for a Box (ADR-0009, decision 11), for display only.
pub async fn store(request: Request) -> laravel::Result<Response> {
    let workstation = workstation_keys::current(&request).await?;
    rate_limit::attempt(
        &format!("workstation-reports:{}", workstation.id),
        Limit::per_minute(60),
    )
    .await??;
    let report = request.parse::<Report>().ok();
    let field = |pick: fn(&Report) -> &Option<String>| report.as_ref().and_then(|report| pick(report).clone());
    let word = field(|report| &report.r#box).unwrap_or_default();
    let result = field(|report| &report.result).unwrap_or_default();

    Ok(
        match workstation_boxes::report(
            &workstation,
            &word,
            &result,
            field(|report| &report.link_until).as_deref(),
            field(|report| &report.message).as_deref(),
        )
        .await?
        {
            Reported::Stored => StatusCode::NO_CONTENT.into_response(),
            Reported::NotOnList => (
                StatusCode::NOT_FOUND,
                Json(json!({ "error": "That Box is not on this Workstation's list." })),
            )
                .into_response(),
            Reported::Invalid(field, sentence) => (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(json!({ "error": sentence, "field": field })),
            )
                .into_response(),
        },
    )
}
