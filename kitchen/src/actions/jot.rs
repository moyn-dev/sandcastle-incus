use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use laravel::cache;
use laravel::db::{self, col, values};
use laravel::http::client;
use laravel::model::row;
use laravel::time::ToSpan;
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::actions::repository_secrets::MIN_LINE_CHARS;
use crate::models::{JotIdentity, JotToken, User};

pub async fn for_launcher(user_id: u64) -> laravel::Result<Option<String>> {
    Ok(JotToken::first_where(JotToken::user_id.eq(user_id))
        .await?
        .map(|token| token.value.into_inner()))
}

pub async fn configured(user: &User) -> laravel::Result<bool> {
    JotToken::query().filter(JotToken::user_id.eq(user.id)).exists().await
}

pub async fn remove(user: &User) -> laravel::Result<()> {
    JotToken::query().filter(JotToken::user_id.eq(user.id)).delete().await?;
    Ok(())
}

pub async fn set(user: &User, value: &str) -> laravel::Result<Result<(), String>> {
    if value.len() > 4096 {
        return Ok(Err("A jot automation token may be at most 4096 characters.".to_owned()));
    }
    if value.len() < MIN_LINE_CHARS || !value.bytes().all(|c| c.is_ascii_graphic()) {
        return Ok(Err(format!(
            "Enter a jot automation token of at least {MIN_LINE_CHARS} printable ASCII characters without spaces."
        )));
    }

    let identity_id = match verify(value).await {
        Ok(id) => id,
        Err(error) => return Ok(Err(error.message().to_owned())),
    };

    db::transaction(async |_| {
        db::table("jot_identities")
            .insert_or_ignore(values! {
                user_id: user.id, identity_id: identity_id.as_str(), linked_at: laravel::now()
            })
            .await?;
        if !JotIdentity::query()
            .filter(JotIdentity::user_id.eq(user.id) & JotIdentity::identity_id.eq(identity_id))
            .exists()
            .await?
        {
            return Ok(Err(
                "This jot identity and Kitchen account cannot be linked because one already has another link."
                    .to_owned(),
            ));
        }
        db::table("jot_box_tokens")
            .insert_or_ignore(values! { token_hash: hash(value) })
            .await?;
        let rows = row!([JotToken {
            user_id: user.id,
            value: value
        }]);
        JotToken::upsert(rows, [JotToken::user_id], [JotToken::value]).await?;
        Ok(Ok(()))
    })
    .await
}

fn hash(token: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(token))
}

pub async fn caller(token: &str) -> laravel::Result<User> {
    let digest = hash(token);
    if db::table("jot_box_tokens")
        .filter(col("token_hash").eq(&digest))
        .exists()
        .await?
    {
        return Err(laravel::abort_with(
            403,
            "The Kitchen does not serve calls from a Box. Use a separate jot automation token for MCP.",
        ));
    }
    let key = format!("jot:identity:{digest}");
    let id = match cache::get::<String>(&key).await? {
        Some(id) => id,
        None => {
            let id = verify(token)
                .await
                .map_err(|error| laravel::abort_with(error.status(), error.message()))?;
            cache::put(&key, &id, 60.seconds()).await?;
            id
        }
    };
    let unlinked = || {
        laravel::abort_with(
            403,
            "Save a jot automation token on the Kitchen’s Jot page to link your identity first.",
        )
    };
    let link = JotIdentity::first_where(JotIdentity::identity_id.eq(id))
        .await?
        .ok_or_else(unlinked)?;
    User::find(link.user_id).await?.ok_or_else(unlinked)
}

enum Refusal {
    Invalid,
    Unavailable,
}

impl Refusal {
    fn status(&self) -> u16 {
        match self {
            Self::Invalid => 401,
            Self::Unavailable => 503,
        }
    }

    fn message(&self) -> &'static str {
        match self {
            Self::Invalid => "jot refused this automation token. Create a new token and try again.",
            Self::Unavailable => "The Kitchen could not verify the token with jot. Try again later.",
        }
    }
}

async fn verify(token: &str) -> Result<String, Refusal> {
    #[derive(Deserialize)]
    struct Exchange {
        access_token: String,
    }
    #[derive(Deserialize)]
    struct Identity {
        id: String,
    }

    fn checked(response: Result<client::Response, client::Error>) -> Result<client::Response, Refusal> {
        let response = response.map_err(|_| Refusal::Unavailable)?;
        match response.status().as_u16() {
            200 => Ok(response),
            400 | 401 | 403 => Err(Refusal::Invalid),
            _ => Err(Refusal::Unavailable),
        }
    }

    let config = laravel::config();
    let server = config.section::<crate::config::jot::Jot>().url.trim_end_matches('/');
    let response = client::post(format!("{server}/_api/auth/automation-token"))
        .json(json!({ "token": token }))
        .timeout(5.seconds())
        .await;
    let exchange: Exchange = checked(response)?.json().map_err(|_| Refusal::Unavailable)?;
    if exchange.access_token.trim().is_empty() {
        return Err(Refusal::Unavailable);
    }
    let response = client::get(format!("{server}/_api/whoami"))
        .token(exchange.access_token)
        .timeout(5.seconds())
        .await;
    let identity: Identity = checked(response)?.json().map_err(|_| Refusal::Unavailable)?;
    if identity.id.trim().is_empty() {
        return Err(Refusal::Unavailable);
    }
    Ok(identity.id)
}
