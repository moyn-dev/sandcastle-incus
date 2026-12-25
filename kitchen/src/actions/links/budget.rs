//! What X may bill the Kitchen for in a UTC day (ADR-0008, decision 14), counted in posts
//! returned, as X bills: per person and for the whole Kitchen. The counters live in the `database`
//! cache store, which the server and the queue worker share, and end with their day.

use laravel::cache;
use laravel::prelude::*;
use laravel::time::Timestamp;

use crate::config::links::Links;
use crate::models::User;

const STORE: &str = "database";
/// The posts one person's previews and Link Boxes may read in a UTC day.
pub const PERSON_DAILY_POSTS: i64 = 400;

/// Posts X returned, which X bills.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Spent(i64);

impl Spent {
    pub fn posts(count: u64) -> Self {
        Self(i64::try_from(count).unwrap_or(i64::MAX))
    }
}

fn day() -> String {
    Timestamp::from(laravel::now()).to_string()[..10].to_owned()
}

fn kitchen_key() -> String {
    format!("links:x-posts:{}", day())
}

fn person_key(user: &User) -> String {
    format!("links:x-posts:{}:user:{}", day(), user.id)
}

/// How many more posts fit today, at least one, or the sentence that says none does.
pub async fn room_for_posts(user: &User, links: &Links) -> laravel::Result<Result<u64, &'static str>> {
    let store = cache::store(STORE)?;
    let kitchen: i64 = store.get(&kitchen_key()).await?.unwrap_or(0);
    let kitchen_left = i64::try_from(links.daily_post_reads).unwrap_or(i64::MAX) - kitchen;
    if kitchen_left <= 0 {
        return Ok(Err(
            "The Kitchen's X budget for today is spent. Try again after midnight UTC.",
        ));
    }
    let person: i64 = store.get(&person_key(user)).await?.unwrap_or(0);
    let person_left = PERSON_DAILY_POSTS - person;
    if person_left <= 0 {
        return Ok(Err(
            "You read as many X posts today as one person may. Try again after midnight UTC.",
        ));
    }

    Ok(Ok(u64::try_from(kitchen_left.min(person_left)).unwrap_or(0)))
}

/// Counts what X returned against today's budgets.
pub async fn spend(user: &User, spent: Spent) -> laravel::Result<()> {
    let store = cache::store(STORE)?;
    store.increment_or_add(&kitchen_key(), spent.0, 48.hours()).await?;
    store.increment_or_add(&person_key(user), spent.0, 48.hours()).await?;

    Ok(())
}
