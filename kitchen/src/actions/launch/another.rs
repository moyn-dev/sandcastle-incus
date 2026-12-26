//! Another Box for a Launch Target a person has a Box for (#547): its number, its name and the
//! request key that makes a retry find it.

use laravel::db;

use super::BoxName;
use super::start::{Checked, Refusal, create_record};
use crate::actions::jobs;
use crate::actions::workstations::LinkChoice;
use crate::models::{BoxRecord, User};

/// A key a client chose for one request for another Box. The same person, target and key find
/// the Box that request made, so a retry starts no second one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestKey(String);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("A request ID is 1 to 128 letters, digits, dots, dashes, underscores or colons.")]
pub struct InvalidRequestKey;

impl std::str::FromStr for RequestKey {
    type Err = InvalidRequestKey;

    fn from_str(key: &str) -> Result<Self, Self::Err> {
        let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':');
        if key.is_empty() || key.len() > 128 || !key.chars().all(allowed) {
            return Err(InvalidRequestKey);
        }

        Ok(Self(key.to_owned()))
    }
}

impl RequestKey {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The lowest Box number from `from` on whose name has no Box and no unfinished job, with the name.
/// The names grow with the number, so a number whose name does not fit ends the search.
pub(super) async fn free(first: &BoxName, from: u32) -> laravel::Result<Result<(BoxName, u32), String>> {
    let mut instance = from;
    loop {
        let Ok(name) = first.instance(instance) else {
            return Ok(Err(format!("{first}-i{instance}")));
        };
        let recorded = BoxRecord::query()
            .filter(BoxRecord::machine.eq(name.as_str()))
            .exists()
            .await?;
        if !recorded && jobs::unfinished(name.as_str()).await?.is_none() {
            return Ok(Ok((name, instance)));
        }
        instance += 1;
    }
}

/// Who made the record of another Box that [`claim`] answers.
pub(super) enum Claimed {
    /// This request made it.
    Made(BoxRecord),
    /// A request with the same key made it meanwhile.
    ByRequest(BoxRecord),
}

/// Records another Box under the free number `check` found, or the next free one when another
/// launch took it meanwhile. The record comes before the job: the unique machine name and
/// `(user_id, launch_request)` decide a race, so two requests at once never come to one Box.
pub(super) async fn claim(
    user: &User,
    checked: &Checked,
    first: &BoxName,
    mut instance: u32,
    request: Option<&RequestKey>,
    choice: LinkChoice,
) -> laravel::Result<Result<Claimed, Refusal>> {
    let target = &checked.target;
    let mut name = checked.name.clone();
    for _ in 0..5 {
        match create_record(user, checked, &name, Some(instance), request, choice).await {
            Ok(record) => return Ok(Ok(Claimed::Made(record))),
            Err(error) if db::is_unique_violation(&error) => {
                if let Some(key) = request
                    && let Some(record) = BoxRecord::by_request(user, key).await?
                {
                    if !record.is_for(&target.clone().into())? {
                        return Ok(Err(Refusal::RequestElsewhere(target.clone())));
                    }
                    return Ok(Ok(Claimed::ByRequest(record)));
                }
                (name, instance) = match free(first, instance + 1).await? {
                    Ok(found) => found,
                    Err(name) => {
                        return Ok(Err(Refusal::NoRoomForAnother {
                            target: target.clone(),
                            name,
                        }));
                    }
                };
            }
            Err(error) => return Err(error),
        }
    }

    Err(laravel::abort_with(
        409,
        "Other launches took each free Box name meanwhile. Try again.",
    ))
}
