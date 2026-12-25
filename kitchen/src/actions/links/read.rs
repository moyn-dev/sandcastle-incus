//! What a Link Box reads through `kitchen-read` (ADR-0008, decisions 11 to 13): a public X post
//! with its thread (a web page it fetches itself), framed as untrusted material. The read secret names the Box, and the answer
//! depends on the link alone: no other record of the Kitchen is read but the Box's launcher.

use laravel::time::Timestamp;

use super::budget::Caller;
use super::material::{self, Framed};
use super::source::{self, Link, NotALink, NotAnXPost};
use super::x::{self, XRefused};
use crate::actions::launch::{Target, read_secret_hash};
use crate::actions::membership::{self, Standing};
use crate::models::{BoxRecord, User};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ReadRefused {
    #[error("This read secret is no Link Box's. Launch the link again.")]
    Unknown,
    #[error("The Box's launcher is no longer admitted to this Kitchen.")]
    Left,
    #[error("The Kitchen cannot confirm the Box's launcher now. Try again later.")]
    Unconfirmed,
    #[error("kitchen-read reads X links only: fetch this page on the Box.")]
    WebPage,
    #[error("Give the link of an X post, such as https://x.com/someone/status/1234567890.")]
    NotALink,
    #[error(transparent)]
    Article(NotAnXPost),
    #[error(transparent)]
    X(#[from] XRefused),
}

/// The framed source of `url` for the Box that holds `secret`.
pub async fn read(secret: &str, url: &str) -> laravel::Result<Result<Framed, ReadRefused>> {
    if secret.is_empty() {
        return Ok(Err(ReadRefused::Unknown));
    }
    let Some(record) = BoxRecord::first_where(BoxRecord::read_secret_hash.eq(read_secret_hash(secret))).await? else {
        return Ok(Err(ReadRefused::Unknown));
    };
    if !matches!(record.target()?, Target::Link(_)) {
        return Ok(Err(ReadRefused::Unknown));
    }
    let Some(launcher) = User::find(record.user_id).await? else {
        return Ok(Err(ReadRefused::Unknown));
    };
    match membership::standing(&launcher).await? {
        Standing::Served => {}
        Standing::Left => return Ok(Err(ReadRefused::Left)),
        Standing::Refused(_) => return Ok(Err(ReadRefused::Unconfirmed)),
    }
    let id = match source::link(url) {
        Ok(Link::X(id)) => id,
        Ok(Link::Web(_)) => return Ok(Err(ReadRefused::WebPage)),
        // A post's link without its scheme is read; any other text on X's hosts is not.
        Err(NotALink::X(article @ NotAnXPost::Article)) => return Ok(Err(ReadRefused::Article(article))),
        Err(_) => return Ok(Err(ReadRefused::NotALink)),
    };
    let caller = Caller {
        user_id: launcher.id,
        box_id: Some(record.id),
    };
    let thread = match x::thread(caller, id).await? {
        Ok(thread) => thread,
        Err(refused) => return Ok(Err(refused.into())),
    };
    let at = Timestamp::from(laravel::now()).to_string();

    Ok(Ok(material::frame(&id.url(), &at, &material::of_thread(&thread))))
}
