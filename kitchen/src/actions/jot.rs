use laravel::model::row;

use crate::actions::repository_secrets::MIN_LINE_CHARS;
use crate::models::{JotToken, User};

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

    let rows = row!([JotToken {
        user_id: user.id,
        value: value
    }]);
    JotToken::upsert(rows, [JotToken::user_id], [JotToken::value]).await?;
    Ok(Ok(()))
}
