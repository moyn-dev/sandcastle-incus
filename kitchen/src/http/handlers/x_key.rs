//! X's app-only key, set by a Kitchen admin (#613, `docs/adr/0010-x-key-page.md`). The page
//! shows whether a key is set, where it comes from, who saved it and when; never the key.

use laravel::auth::Authenticated;
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;
use laravel::validation::invalid;
use serde_json::json;

use crate::actions::links::{self, XKey, key};
use crate::models::{KitchenPolicy, User};

pub async fn show(Authenticated(user): Authenticated<User>) -> laravel::Result<Page> {
    user.authorize(KitchenPolicy::administer, ()).await?;
    let saved = key::saved().await?;
    let unreadable = saved.is_some() && !key::readable().await?;

    Ok(inertia::render(
        "Admin/XKey",
        props! {
            source => links::x_source().await?,
            saved => saved.map(|saved| json!({
                "set_by_login": saved.set_by_login,
                "set_at": saved.set_at.to_string(),
                "checked_at": saved.checked_at.to_string(),
            })),
            unreadable => unreadable,
            deploy_setting => key::deploy_setting_set(),
        },
    ))
}

#[laravel::input]
#[validate(authenticated)]
pub struct Pasted {
    bearer_token: Option<XKey>,
}

/// Asks X with the key and stores it when X accepts it.
pub async fn update(Authenticated(user): Authenticated<User>, Valid(form): Valid<Pasted>) -> laravel::Result<Redirect> {
    user.authorize(KitchenPolicy::administer, ()).await?;
    let pasted = form.bearer_token.as_ref().map_or("", XKey::expose);
    let key = match XKey::parse(pasted) {
        Ok(key) => key,
        Err(message) => invalid!(bearer_token => message),
    };

    let checked = key::save(&user, &key).await?;
    if !checked.stores() {
        invalid!(bearer_token => checked.sentence());
    }

    Ok(Redirect::to("/admin/x-key").with("status", checked.sentence()))
}

/// Removes the saved key, also one that cannot be decrypted.
pub async fn destroy(Authenticated(user): Authenticated<User>) -> laravel::Result<Redirect> {
    user.authorize(KitchenPolicy::administer, ()).await?;
    key::remove(&user).await?;
    let status = if key::deploy_setting_set() {
        "The saved X key is deleted. The key from the deploy setting KITCHEN_X_BEARER_TOKEN applies now."
    } else {
        "The saved X key is deleted. The Kitchen has no X key now."
    };

    Ok(Redirect::to("/admin/x-key").with("status", status))
}
