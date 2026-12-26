//! X's API with the Kitchen's app-only key (ADR-0008 decision 15, ADR-0010). Every read goes
//! through `key::request`, which follows no redirect and does not retry. A post is
//! `GET /2/tweets/{id}`; its thread is the author's own posts in the conversation, from recent
//! search, which covers seven days. A post that carries an X Article has it in `article`
//! (`tweet.fields=article`): its `title` and `plain_text`. Step 1 of #613 (2026-12-26) recorded X's
//! answers for a short post, a long reply and a post with an Article, and for an Article's id
//! asked as a post; the unit tests below pin the last two, and the feature tests' answers follow
//! the recorded shape.

use laravel::cache;
use laravel::prelude::*;
use laravel::time::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::budget::{self, Caller, Spent};
use super::key::{self, XKey, XKeyUnreadable};
use super::source::PostId;
use crate::config::links::Links;

const TWEET_FIELDS: &str = "created_at,conversation_id,author_id,entities,note_tweet,referenced_tweets,article";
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
    /// The X Article the post carries. A thread cached or drafted before articles has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub article: Option<Article>,
}

/// An X Article as its post carries it. Every field is a stranger's text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Article {
    pub title: Option<String>,
    /// The whole text, or X's preview when it gave no whole text.
    pub text: String,
    /// `text` is X's preview alone.
    #[serde(default)]
    pub preview: bool,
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
    #[error("{0}")]
    Unreadable(XKeyUnreadable),
    #[error("X has no public post with this link. It may be deleted, or its author's posts may be protected.")]
    NotFound,
    #[error("{0}")]
    OverBudget(&'static str),
    #[error("X did not answer ({0}). Try again in a minute.")]
    Failed(String),
}

/// A thread as the cache keeps it, with the posts X billed for it.
#[derive(Serialize, Deserialize)]
struct Kept {
    thread: Thread,
    billed: u64,
}

/// One post's thread in the cache, shared by previews and Boxes: a post is public and reads the
/// same for everyone.
fn cache_key(id: PostId) -> String {
    format!("links:x-thread:{}", id.url())
}

/// Until midnight UTC, when X's charge for reading a post again resets.
fn until_midnight() -> laravel::time::Span {
    let now = Timestamp::from(laravel::now()).as_second();
    (86_400 - now.rem_euclid(86_400)).seconds()
}

/// The post `id` and its thread, read with the Kitchen's key or from the day's cache. Every read
/// counts against `caller`'s daily posts; only one X answered counts against the Kitchen's.
pub async fn thread(caller: Caller, id: PostId) -> laravel::Result<Result<Thread, XRefused>> {
    let key = match super::x_key().await {
        Ok(Some(key)) => key,
        Ok(None) => return Ok(Err(XRefused::NoKey)),
        Err(error) if error.is::<XKeyUnreadable>() => return Ok(Err(XRefused::Unreadable(XKeyUnreadable))),
        Err(error) => return Err(error),
    };
    let config = laravel::config();
    let links = config.section::<Links>();
    let store = cache::store("database")?;
    if let Some(kept) = store.get::<Kept>(&cache_key(id)).await? {
        let room = match budget::room_for_caller(caller).await? {
            Ok(room) => room,
            Err(over) => return Ok(Err(XRefused::OverBudget(over))),
        };
        let (thread, charged) = served(kept, room);
        budget::charge(caller, Spent::posts(charged)).await?;
        return Ok(Ok(thread));
    }
    if let Err(over) = budget::room_for_posts(caller, links).await? {
        return Ok(Err(XRefused::OverBudget(over)));
    }
    let mut billed = 0;
    // A thread cut by a budget or a failure is the caller's alone: the next read asks again.
    let mut whole = true;
    let api = links.x_api_url.trim_end_matches('/');

    let answer = match get(&key, &format!("{api}/2/tweets/{id}"), &[]).await {
        Ok(answer) => answer,
        Err(refused) => return Ok(Err(refused)),
    };
    let Some(pasted) = post_of(&answer["data"], &answer["includes"]) else {
        return Ok(Err(XRefused::NotFound));
    };
    budget::spend(caller, Spent::posts(1)).await?;
    billed += 1;

    let conversation = answer["data"]["conversation_id"]
        .as_str()
        .and_then(|id| id.parse::<PostId>().ok())
        .map_or_else(|| pasted.id.clone(), |id| id.to_string());
    let mut posts = vec![pasted.clone()];
    let mut cut = None;

    if conversation != pasted.id {
        match budget::room_for_posts(caller, links).await? {
            Err(over) => {
                whole = false;
                cut = Some(format!("{over} The rest of the thread was not read."));
            }
            Ok(_) => match get(&key, &format!("{api}/2/tweets/{conversation}"), &[]).await {
                Ok(root) => match post_of(&root["data"], &root["includes"]) {
                    Some(first) => {
                        budget::spend(caller, Spent::posts(1)).await?;
                        billed += 1;
                        posts.push(first);
                    }
                    None => cut = Some("The thread's first post is not public.".to_owned()),
                },
                Err(refused) => return Ok(Err(refused)),
            },
        }
    }

    if is_recent(posts.iter().filter_map(|post| post.created_at.as_deref()).min()) {
        match budget::room_for_posts(caller, links).await? {
            Err(over) => {
                whole = false;
                cut = Some(format!("{over} The rest of the thread was not read."));
            }
            // X returns 10 to 100 posts a search, and the search counts as one more: with less room
            // than that the thread stops here.
            Ok(room) if room < 11 => {
                whole = false;
                cut = Some("Today's X budget leaves too little to read the rest of the thread.".to_owned());
            }
            Ok(room) => {
                let most = (room - 1).min(THREAD_LIMIT as u64).to_string();
                let query = format!("conversation_id:{conversation} from:{}", pasted.author_username);
                let search = get(
                    &key,
                    &format!("{api}/2/tweets/search/recent"),
                    &[("query", query.as_str()), ("max_results", most.as_str())],
                )
                .await;
                match search {
                    Ok(found) => {
                        let data = found["data"].as_array().cloned().unwrap_or_default();
                        // X bills every post it returns, also one the Kitchen cannot read.
                        let returned = found["meta"]["result_count"].as_u64().unwrap_or(data.len() as u64);
                        let replies = data.iter().filter_map(|data| post_of(data, &found["includes"]));
                        posts.extend(replies);
                        budget::spend(caller, Spent::posts(returned + 1)).await?;
                        billed += returned + 1;
                        // Asked for fewer than the limit, and X had more.
                        if (room - 1) < THREAD_LIMIT as u64 && !found["meta"]["next_token"].is_null() {
                            whole = false;
                            cut = Some("Today's X budget left part of the thread unread.".to_owned());
                        }
                    }
                    Err(XRefused::Failed(why)) => {
                        whole = false;
                        cut = Some(format!("The rest of the thread was not read: X said {why}."));
                    }
                    Err(other) => return Ok(Err(other)),
                }
            }
        }
    } else if whole {
        cut = Some(
            "The thread is older than seven days, and the Kitchen reads only the post and its first post for now."
                .to_owned(),
        );
    }

    posts.sort_by_key(|post| (post.id.len(), post.id.clone()));
    posts.dedup_by(|a, b| a.id == b.id);
    let (posts, trimmed) = kept_of(posts, &conversation, &pasted.id, THREAD_LIMIT);
    if trimmed {
        cut = Some(format!("Only {THREAD_LIMIT} posts of the thread were read."));
    }

    let thread = Thread {
        pasted: pasted.id,
        posts,
        cut,
    };
    if whole {
        let kept = Kept { thread, billed };
        store.put(&cache_key(id), &kept, until_midnight()).await?;
        return Ok(Ok(kept.thread));
    }

    Ok(Ok(thread))
}

/// A cached thread for a caller who may read `room` more posts, at least one, and what to charge
/// them: the whole thread and all X billed for it when that fits, else the posts that fit.
fn served(kept: Kept, room: u64) -> (Thread, u64) {
    let Kept { mut thread, billed } = kept;
    if room >= billed {
        return (thread, billed);
    }
    // The oldest post is the conversation's first, when X showed it.
    let first = thread.posts.first().map_or_else(String::new, |post| post.id.clone());
    let most = usize::try_from(room).unwrap_or(usize::MAX);
    let (posts, trimmed) = kept_of(thread.posts, &first, &thread.pasted, most);
    thread.posts = posts;
    if trimmed {
        thread.cut = Some("Today's X budget left part of the thread unread.".to_owned());
    }
    let charged = thread.posts.len() as u64;

    (thread, charged)
}

/// At most `most` posts (one or more), oldest first: the pasted one always, the thread's first
/// post when there is room for both, the others in order. `true` when some were left out.
fn kept_of(posts: Vec<Post>, first: &str, pasted: &str, most: usize) -> (Vec<Post>, bool) {
    if posts.len() <= most {
        return (posts, false);
    }
    let must = |post: &Post| post.id == pasted || (most > 1 && post.id == first);
    let mut room = most.saturating_sub(posts.iter().filter(|post| must(post)).count());
    let kept = posts
        .into_iter()
        .filter(|post| {
            if must(post) {
                return true;
            }
            let fits = room > 0;
            room = room.saturating_sub(1);
            fits
        })
        .collect();

    (kept, true)
}

async fn get(key: &XKey, url: &str, query: &[(&str, &str)]) -> Result<Value, XRefused> {
    let response = key::request(url, key)
        .query(query)
        .query([
            ("tweet.fields", TWEET_FIELDS),
            ("expansions", "author_id"),
            ("user.fields", "name,username"),
        ])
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
        article: article_of(&data["article"]),
    })
}

/// The Article in a post's `article`, or `None` when it holds no text.
fn article_of(article: &Value) -> Option<Article> {
    let given = |field: &str| {
        article[field]
            .as_str()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    };
    let (text, preview) = match given("plain_text") {
        Some(text) => (text, false),
        None => (given("preview_text")?, true),
    };

    Some(Article {
        title: given("title"),
        text,
        preview,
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
    fn a_long_thread_keeps_its_first_post_and_the_pasted_one() {
        let posts: Vec<Post> = (1..=60)
            .map(|n| Post {
                id: n.to_string(),
                author_name: String::new(),
                author_username: String::new(),
                created_at: None,
                text: String::new(),
                links: Vec::new(),
                article: None,
            })
            .collect();
        let (kept, trimmed) = kept_of(posts, "1", "60", THREAD_LIMIT);
        assert!(trimmed);
        assert_eq!(kept.len(), THREAD_LIMIT);
        assert_eq!(kept.first().unwrap().id, "1");
        assert_eq!(kept.last().unwrap().id, "60");
    }

    #[test]
    fn a_post_carries_its_article_or_at_least_its_preview() {
        let includes = json!({ "users": [] });
        let post = |article: Value| post_of(&json!({ "id": "20", "text": "x", "article": article }), &includes);

        let whole = post(json!({ "title": "Widgets", "plain_text": "All of it.", "preview_text": "All" }));
        assert_eq!(
            whole.unwrap().article,
            Some(Article {
                title: Some("Widgets".to_owned()),
                text: "All of it.".to_owned(),
                preview: false,
            })
        );
        let preview = post(json!({ "title": "Widgets", "preview_text": "All" }))
            .unwrap()
            .article
            .unwrap();
        assert!(preview.preview && preview.text == "All");
        assert_eq!(post(json!({ "title": "Widgets" })).unwrap().article, None);
        assert_eq!(post(Value::Null).unwrap().article, None);
    }

    /// X's answer to step 1's request 4 (2026-12-26): a post whose only text is the Article's link,
    /// and the Article with fields the Kitchen does not read. Texts are shortened, and
    /// `article.entities.mentions` and all but one `media_entities` are left out.
    #[test]
    fn x_s_recorded_answer_for_a_post_with_an_article_reads() {
        let answer = json!({
            "data": {
                "article": {
                    "cover_media": "3_2103525904291086336",
                    "entities": { "urls": [{ "text": "https://x.com/leomeethewoo/status/2098032450731720823?s=20" }] },
                    "media_entities": ["13_2103527016561848320"],
                    "plain_text": "You've probably seen those videos from Apple.\n \nHi, I'm leo.",
                    "preview_text": "You've probably seen those videos from Apple.",
                    "title": "Make your product videos look expensive (Apple Framework)",
                },
                "author_id": "1718685816300478464",
                "conversation_id": "2103529310208606701",
                "created_at": "2026-09-25T16:57:23.000Z",
                "edit_history_tweet_ids": ["2103529310208606701"],
                "entities": { "urls": [{
                    "display_url": "x.com/i/article/2103…", "end": 23,
                    "expanded_url": "https://x.com/i/article/2103118352554344448", "start": 0, "status": 404,
                    "unwound_url": "https://x.com/i/article/2103118352554344448", "url": "https://t.co/V5ASL8Yn39",
                }]},
                "id": "2103529310208606701",
                "text": "https://t.co/V5ASL8Yn39",
            },
            "includes": { "users": [{ "id": "1718685816300478464", "name": "leo", "username": "leomeethewoo" }] },
        });

        let post = post_of(&answer["data"], &answer["includes"]).unwrap();
        assert_eq!(post.author_username, "leomeethewoo");
        assert_eq!(post.links, vec!["https://x.com/i/article/2103118352554344448"]);
        let article = post.article.unwrap();
        assert_eq!(
            article.title.as_deref(),
            Some("Make your product videos look expensive (Apple Framework)")
        );
        assert!(article.text.ends_with("Hi, I'm leo.") && !article.preview);
    }

    /// X's answer to step 1's request 5: an Article's id is no post id. The error's other keys
    /// (`parameter`, `resource_id`, `resource_type`, `title`, `value`) are left out.
    #[test]
    fn x_s_recorded_answer_for_an_article_id_is_no_post() {
        let answer = json!({ "errors": [{
            "detail": "Could not find post with id: [2103118352554344448].",
            "type": "https://api.x.com/2/problems/resource-not-found",
        }]});
        assert_eq!(post_of(&answer["data"], &answer["includes"]), None);
    }

    #[test]
    fn an_answer_with_errors_alone_is_no_post() {
        assert_eq!(post_of(&Value::Null, &Value::Null), None);
    }
}
