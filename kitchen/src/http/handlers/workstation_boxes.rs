use std::time::Duration;

use laravel::prelude::*;
use laravel::rate_limit::{self, Limit};

use crate::actions::workstation_boxes::{self, OpenList};
use crate::actions::workstation_keys;

/// How long a list request is held while nothing changes, and how often it reads the rows.
const HOLD: Duration = Duration::from_secs(50);
const EVERY: Duration = Duration::from_secs(3);

#[laravel::query]
pub struct After {
    after: Option<String>,
}

/// The Workstation's list (ADR-0009, decision 9): answered as soon as it differs from `after`,
/// else with the same list after 50 seconds. It reads the stored rows every 3 seconds and runs
/// no `sc`, and it reads the Workstation's row each time, so a removed one stops at once.
pub async fn index(Query(after): Query<After>, request: Request) -> laravel::Result<Response> {
    let workstation = workstation_keys::current(&request).await?;
    rate_limit::attempt(&format!("workstation-lists:{}", workstation.id), Limit::per_minute(30)).await??;
    let Some(_open) = OpenList::take(&workstation) else {
        return Err(laravel::abort_with(
            429,
            "This Workstation holds two lists open already.",
        ));
    };

    let started = tokio::time::Instant::now();
    loop {
        let workstation = workstation_keys::current(&request).await?;
        let list = workstation_boxes::list(&workstation).await?;
        if after.after.as_deref() != list["version"].as_str() || started.elapsed() + EVERY > HOLD {
            return Ok(Json(list).into_response());
        }
        tokio::time::sleep(EVERY).await;
    }
}
