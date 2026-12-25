//! X's API with the Kitchen's app-only key (ADR-0008, decision 15). A post is
//! `GET /2/tweets/{id}`; its thread is the author's own posts in the conversation, from recent
//! search, which covers seven days. Which fields hold what, and how an older thread is read, is
//! step 1 of #613: until it runs against the real API, the tests use invented answers in X's
//! documented shape.

use laravel::http::client;
use laravel::prelude::*;
use laravel::time::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::budget::{self, Spent};
use super::source::PostId;
use crate::config::links::Links;
use crate::models::User;

const TWEET_FIELDS: &str = "created_at,conversation_id,author_id,entities,note_tweet,referenced_tweets";
/// The most posts of a thread the Kitchen reads, the pasted post and its conversation's first
/// post included.
pub const THREAD_LIMIT: usize = 50;
/// Recent search reaches this far back.
const RECENT_DAYS: i64 = 7;

/// One post, as the preview shows it and the material holds it. Every field is a stranger's text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Post {
    pub id: String,
    pub author_name: String,
    pub author_username: String,
    pub created_at: Option<String>,
    /// The whole text, the long text of a post over 280 characters when X gives it.
    pub text: String,
    /// The links in the post, expanded, `http` and `https` only.
    pub links: Vec<String>,
}

/// A post with its thread, oldest first. `pasted` is the post the link named.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Thread {
    pub pasted: String,
    pub posts: Vec<Post>,
    /// Why the thread may be incomplete, a sentence for the page, or `None`.
    pub cut: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum XRefused {
    #[error("This Kitchen has no X API key, so it cannot read X posts.")]
    NoKey,
    #[error("X has no public post with this link. It may be deleted, or its author's posts may be protected.")]
    NotFound,
    #[error("{0}")]
    OverBudget(&'static str),
    #[error("X did not answer ({0}). Try again in a minute.")]
    Failed(String),
}

/// The post `id` and its thread, read with the Kitchen's key and counted against `user`'s daily
/// posts and the Kitchen's.
pub async fn thread(user: &User, id: PostId) -> laravel::Result<Result<Thread, XRefused>> {
    let config = laravel::config();
    let links = config.section::<Links>();
    let Some(key) = links.x_key() else {
        return Ok(Err(XRefused::NoKey));
    };
    if let Err(over) = budget::room_for_posts(user, links).await? {
        return Ok(Err(XRefused::OverBudget(over)));
    }
    let api = links.x_api_url.trim_end_matches('/');

    let answer = match get(key, &format!("{api}/2/tweets/{id}"), &[]).await {
        Ok(answer) => answer,
        Err(refused) => return Ok(Err(refused)),
    };
    let Some(pasted) = post_of(&answer["data"], &answer["includes"]) else {
        return Ok(Err(XRefused::NotFound));
    };
    budget::spend(user, Spent::posts(1)).await?;

    let conversation = answer["data"]["conversation_id"]
        .as_str()
        .unwrap_or(&pasted.id)
        .to_owned();
    let mut posts = vec![pasted.clone()];
    let mut cut = None;

    if conversation != pasted.id {
        match get(key, &format!("{api}/2/tweets/{conversation}"), &[]).await {
            Ok(root) => match post_of(&root["data"], &root["includes"]) {
                Some(first) => {
                    budget::spend(user, Spent::posts(1)).await?;
                    posts.push(first);
                }
                None => cut = Some("The thread's first post is not public.".to_owned()),
            },
            Err(refused) => return Ok(Err(refused)),
        }
    }

    if is_recent(posts.iter().filter_map(|post| post.created_at.as_deref()).min()) {
        if let Err(over) = budget::room_for_posts(user, links).await? {
            cut = Some(format!("{over} The rest of the thread was not read."));
        } else {
            let query = format!("conversation_id:{conversation} from:{}", pasted.author_username);
            let search = get(
                key,
                &format!("{api}/2/tweets/search/recent"),
                &[("query", query.as_str()), ("max_results", "50")],
            )
            .await;
            match search {
                Ok(found) => {
                    let replies: Vec<Post> = found["data"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|data| post_of(data, &found["includes"]))
                        .collect();
                    budget::spend(user, Spent::posts(replies.len() as u64 + 1)).await?;
                    posts.extend(replies);
                }
                Err(XRefused::Failed(why)) => cut = Some(format!("The rest of the thread was not read: X said {why}.")),
                Err(other) => return Ok(Err(other)),
            }
        }
    } else {
        cut = Some(
            "The thread is older than seven days, and the Kitchen reads only the post and its first post for now."
                .to_owned(),
        );
    }

    posts.sort_by_key(|post| (post.id.len(), post.id.clone()));
    posts.dedup_by(|a, b| a.id == b.id);
    if posts.len() > THREAD_LIMIT {
        posts.truncate(THREAD_LIMIT);
        cut = Some(format!("Only the first {THREAD_LIMIT} posts of the thread were read."));
    }

    Ok(Ok(Thread {
        pasted: pasted.id,
        posts,
        cut,
    }))
}

async fn get(key: &str, url: &str, query: &[(&str, &str)]) -> Result<Value, XRefused> {
    let response = client::get(url)
        .token(key)
        .query(query)
        .query([
            ("tweet.fields", TWEET_FIELDS),
            ("expansions", "author_id"),
            ("user.fields", "name,username"),
        ])
        .timeout(10.seconds())
        .await
        .map_err(|_| XRefused::Failed("no answer".to_owned()))?;
    match response.status().as_u16() {
        200 => response
            .json()
            .map_err(|_| XRefused::Failed("an answer that is not JSON".to_owned())),
        404 => Err(XRefused::NotFound),
        402 | 429 => Err(XRefused::OverBudget(
            "X refused the Kitchen's key for now (its limit or credit is used up). Try again later.",
        )),
        status => Err(XRefused::Failed(format!("HTTP {status}"))),
    }
}

/// A post from X's `data` and its `includes`, or `None` when X answered with errors alone (a
/// deleted or protected post answers `200` with `errors`).
fn post_of(data: &Value, includes: &Value) -> Option<Post> {
    let id = data["id"].as_str()?.parse::<PostId>().ok()?.to_string();
    let author_id = data["author_id"].as_str().unwrap_or_default();
    let author = includes["users"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|user| user["id"].as_str() == Some(author_id));
    let long = data["note_tweet"]["text"]
        .as_str()
        .or(data["note_post"]["text"].as_str());
    let text = long.or(data["text"].as_str())?.to_owned();
    let links = data["entities"]["urls"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|url| url["unwound_url"].as_str().or(url["expanded_url"].as_str()))
        .filter(|url| is_web_link(url))
        .map(str::to_owned)
        .collect();

    Some(Post {
        id,
        author_name: author
            .and_then(|user| user["name"].as_str())
            .unwrap_or_default()
            .to_owned(),
        author_username: author
            .and_then(|user| user["username"].as_str())
            .unwrap_or_default()
            .to_owned(),
        created_at: data["created_at"].as_str().map(str::to_owned),
        text,
        links,
    })
}

/// Only these are ever shown as links: never `javascript:` or `data:`.
pub fn is_web_link(url: &str) -> bool {
    let lower = url.trim_start().to_ascii_lowercase();
    (lower.starts_with("https://") || lower.starts_with("http://")) && !url.contains(char::is_whitespace)
}

fn is_recent(oldest: Option<&str>) -> bool {
    let Some(created) = oldest.and_then(|at| at.parse::<Timestamp>().ok()) else {
        return false;
    };
    Timestamp::from(laravel::now()).duration_since(created) < SignedDuration::from_hours(24 * RECENT_DAYS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_post_takes_its_long_text_its_author_and_its_web_links() {
        let data = json!({
            "id": "20", "author_id": "7", "text": "short…", "created_at": "2026-12-24T10:00:00.000Z",
            "note_tweet": { "text": "the whole long text" },
            "entities": { "urls": [
                { "expanded_url": "https://github.com/acme/widgets" },
                { "expanded_url": "javascript:alert(1)" },
            ]},
        });
        let includes = json!({ "users": [{ "id": "7", "name": "Ada", "username": "ada" }] });

        let post = post_of(&data, &includes).unwrap();
        assert_eq!(post.text, "the whole long text");
        assert_eq!(post.author_username, "ada");
        assert_eq!(post.links, vec!["https://github.com/acme/widgets"]);
    }

    #[test]
    fn an_answer_with_errors_alone_is_no_post() {
        assert_eq!(post_of(&Value::Null, &Value::Null), None);
    }
}
