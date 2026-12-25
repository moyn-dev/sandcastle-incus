//! What X may bill the Kitchen for in a UTC day (ADR-0008, decision 14), counted in posts
//! returned, as X bills. Every read counts against its caller's limits, cached or not: a person's,
//! across their previews and Link Boxes, and a Link Box's own. The Kitchen's day counts only what
//! X billed. The counters live in the `database` cache store, which the server and the queue
//! worker share, and end with their day.

use laravel::cache;
use laravel::prelude::*;
use laravel::time::Timestamp;

use crate::config::links::Links;

const STORE: &str = "database";
/// The posts one person's previews and Link Boxes may read in a UTC day.
pub const PERSON_DAILY_POSTS: i64 = 400;
/// The posts one Link Box may read in a UTC day.
pub const BOX_DAILY_POSTS: i64 = 200;

/// Who a read counts against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caller {
    pub user_id: u64,
    /// The Link Box that reads, `None` for a preview.
    pub box_id: Option<u64>,
}

/// Posts X returned, which X bills.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Spent(i64);

impl Spent {
    pub fn posts(count: u64) -> Self {
        Self(i64::try_from(count).unwrap_or(i64::MAX))
    }
}

/// The article previews one person may make in a UTC day, cached pages counted.
pub const PERSON_DAILY_PAGES: i64 = 80;

/// Counts a preview of a page against the person's day, or says that the day is used up.
pub async fn charge_page(user_id: u64) -> laravel::Result<Result<(), &'static str>> {
    let count = cache::store(STORE)?
        .increment_or_add(&format!("links:pages:{}:user:{user_id}", day()), 1, 48.hours())
        .await?;

    Ok(if count > PERSON_DAILY_PAGES {
        Err("You previewed as many articles today as one person may. Try again after midnight UTC.")
    } else {
        Ok(())
    })
}

/// Counts a fetch against the Kitchen's day, or says that the day is spent.
pub async fn spend_page_fetch(links: &Links) -> laravel::Result<Result<(), &'static str>> {
    let count = cache::store(STORE)?
        .increment_or_add(&format!("links:pages:{}", day()), 1, 48.hours())
        .await?;

    Ok(if count > i64::try_from(links.daily_page_fetches).unwrap_or(i64::MAX) {
        Err("The Kitchen's page budget for today is spent. It can fetch this page again after midnight UTC.")
    } else {
        Ok(())
    })
}

fn day() -> String {
    Timestamp::from(laravel::now()).to_string()[..10].to_owned()
}

fn kitchen_key() -> String {
    format!("links:x-posts:{}", day())
}

fn person_key(user_id: u64) -> String {
    format!("links:x-posts:{}:user:{user_id}", day())
}

fn box_key(box_id: u64) -> String {
    format!("links:x-posts:{}:box:{box_id}", day())
}

/// How many more posts the caller may read today, at least one, or the sentence that says none.
/// What a cached read asks; the Kitchen's budget is not asked about.
pub async fn room_for_caller(caller: Caller) -> laravel::Result<Result<u64, &'static str>> {
    let store = cache::store(STORE)?;
    let person: i64 = store.get(&person_key(caller.user_id)).await?.unwrap_or(0);
    let mut left = PERSON_DAILY_POSTS - person;
    if left <= 0 {
        return Ok(Err(
            "You read as many X posts today as one person may. Try again after midnight UTC.",
        ));
    }
    if let Some(box_id) = caller.box_id {
        let read: i64 = store.get(&box_key(box_id)).await?.unwrap_or(0);
        if BOX_DAILY_POSTS - read <= 0 {
            return Ok(Err(
                "This Box read as many X posts today as one Box may. Try again after midnight UTC.",
            ));
        }
        left = left.min(BOX_DAILY_POSTS - read);
    }

    Ok(Ok(u64::try_from(left).unwrap_or(0)))
}

/// How many more posts X may return for the caller today: what [`room_for_caller`] allows, and no
/// more than the Kitchen's day has left.
pub async fn room_for_posts(caller: Caller, links: &Links) -> laravel::Result<Result<u64, &'static str>> {
    let store = cache::store(STORE)?;
    let kitchen: i64 = store.get(&kitchen_key()).await?.unwrap_or(0);
    let kitchen_left = i64::try_from(links.daily_post_reads).unwrap_or(i64::MAX) - kitchen;
    if kitchen_left <= 0 {
        return Ok(Err(
            "The Kitchen's X budget for today is spent. Try again after midnight UTC.",
        ));
    }

    Ok(room_for_caller(caller)
        .await?
        .map(|left| left.min(u64::try_from(kitchen_left).unwrap_or(0))))
}

/// Counts what a read gave the caller against their limits.
pub async fn charge(caller: Caller, spent: Spent) -> laravel::Result<()> {
    let store = cache::store(STORE)?;
    store
        .increment_or_add(&person_key(caller.user_id), spent.0, 48.hours())
        .await?;
    if let Some(box_id) = caller.box_id {
        store.increment_or_add(&box_key(box_id), spent.0, 48.hours()).await?;
    }

    Ok(())
}

/// Counts what X returned against today's budgets: the Kitchen's and the caller's.
pub async fn spend(caller: Caller, spent: Spent) -> laravel::Result<()> {
    cache::store(STORE)?
        .increment_or_add(&kitchen_key(), spent.0, 48.hours())
        .await?;

    charge(caller, spent).await
}
