use laravel::auth::RequestGuard;
use laravel::container::singleton;
use laravel::prelude::*;

use crate::actions::membership::{self, Standing};
use crate::actions::{cli, workstation_keys, workstation_mcp};
use crate::models::{User, Workstation};

/// `sc`'s requests: the person whose CLI token is in `Authorization: Bearer`, while they are an
/// active member of the organization (`actions::membership`).
#[singleton]
pub struct CliTokens;

impl RequestGuard for CliTokens {
    type User = User;

    async fn user(&self, request: &Request) -> laravel::Result<Option<User>> {
        let Some(token) = cli::presented(request).await? else {
            return Ok(None);
        };
        let Some(user) = User::find(token.user_id).await? else {
            return Ok(None);
        };
        match membership::standing(&user).await? {
            Standing::Served => {}
            Standing::Left => return Ok(None),
            Standing::Refused(refusal) => return Err(refusal),
        }
        cli::used(token).await;

        Ok(Some(user))
    }
}

#[singleton]
pub struct JotTokens;

impl RequestGuard for JotTokens {
    type User = User;

    async fn user(&self, request: &Request) -> laravel::Result<Option<User>> {
        let Some(token) = request.bearer_token() else {
            return Ok(None);
        };
        // A Workstation's secret never leaves the Kitchen: `jot::caller` would send it to jot.
        if workstation_keys::is_workstation_secret(token) {
            return Ok(None);
        }
        if token.len() > 4096 || !token.bytes().all(|c| c.is_ascii_graphic()) {
            return Ok(None);
        }
        let user = crate::actions::jot::caller(token).await?;
        match membership::standing(&user).await? {
            Standing::Served => Ok(Some(user)),
            Standing::Left => Err(laravel::abort_with(
                403,
                "You are no longer a member of the Kitchen’s organization.",
            )),
            Standing::Refused(_) => Err(laravel::abort_with(
                403,
                "The Kitchen could not confirm your organization membership. Sign in with GitHub again.",
            )),
        }
    }
}

/// A Workstation's service (ADR-0009, decision 1): the person whose Workstation key is in
/// `Authorization: Bearer`, read from its row on every request with no cache, while they are
/// served (`actions::membership`; `Left` cuts them off). Only `/api/workstation/*` uses it.
#[singleton]
pub struct WorkstationKeys;

impl RequestGuard for WorkstationKeys {
    type User = User;

    async fn user(&self, request: &Request) -> laravel::Result<Option<User>> {
        let Some(workstation) = workstation_keys::presented(request).await? else {
            return Ok(None);
        };
        let Some(user) = User::find(workstation.user_id).await? else {
            return Ok(None);
        };
        match membership::standing(&user).await? {
            Standing::Served => {}
            Standing::Left => return Ok(None),
            Standing::Refused(refusal) => return Err(refusal),
        }
        workstation_keys::used(workstation).await;

        Ok(Some(user))
    }
}

/// A Workstation's agents on `POST /mcp` (ADR-0009, decision 18): the Workstation whose MCP token
/// is in `Authorization: Bearer` and its person, read from the row on every request with no
/// cache, while the person is served (`Left` cuts them off). It runs before `JotTokens`.
#[singleton]
pub struct WorkstationMcpTokens;

impl WorkstationMcpTokens {
    pub async fn caller(&self, request: &Request) -> laravel::Result<Option<(User, Workstation)>> {
        let Some(workstation) = workstation_mcp::presented(request).await? else {
            return Ok(None);
        };
        let Some(user) = User::find(workstation.user_id).await? else {
            return Ok(None);
        };
        match membership::standing(&user).await? {
            Standing::Served => {}
            Standing::Left => return Ok(None),
            Standing::Refused(refusal) => return Err(refusal),
        }
        workstation_mcp::used(&workstation).await;

        Ok(Some((user, workstation)))
    }
}
