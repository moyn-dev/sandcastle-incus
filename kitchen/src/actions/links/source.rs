//! An X post from a pasted link (ADR-0008, decision 2). Parsed once at the boundary; the rest of
//! the Kitchen takes a [`PostId`].

use std::fmt;
use std::str::FromStr;

/// X's id of a post: 1 to 19 digits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct PostId(u64);

impl PostId {
    pub fn number(self) -> u64 {
        self.0
    }

    /// The canonical link: no user part, no query, no fragment. One post, one link.
    pub fn url(self) -> String {
        format!("https://x.com/i/status/{}", self.0)
    }
}

impl fmt::Display for PostId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl FromStr for PostId {
    type Err = NotAnXPost;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        if text.is_empty() || text.len() > 19 || !text.bytes().all(|b| b.is_ascii_digit()) {
            return Err(NotAnXPost::Unrecognized);
        }
        text.parse().map(PostId).map_err(|_| NotAnXPost::Unrecognized)
    }
}

impl TryFrom<String> for PostId {
    type Error = NotAnXPost;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        text.parse()
    }
}

impl From<PostId> for String {
    fn from(id: PostId) -> Self {
        id.to_string()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum NotAnXPost {
    #[error("Paste the link of an X post, such as https://x.com/someone/status/1234567890.")]
    Unrecognized,
    #[error("X Articles cannot be previewed yet. Paste the link of the post that shares the article.")]
    Article,
}

const X_HOSTS: [&str; 2] = ["x.com", "twitter.com"];

/// The post `text` links to: `https://x.com/<user>/status/<id>`, `x.com/i/web/status/<id>` or
/// `x.com/i/status/<id>`, on `x.com` or `twitter.com` with `www.` or `mobile.`, with any query,
/// fragment, trailing slash or `/photo/<n>` and `/video/<n>`. Anything else is refused,
/// `x.com/i/article/<id>` with its own sentence: step 1 of #613 decides how an X Article is read.
pub fn x_post(text: &str) -> Result<PostId, NotAnXPost> {
    let text = text.trim();
    let rest = ["https://", "http://"]
        .iter()
        .find_map(|scheme| strip_prefix_ignore_case(text, scheme))
        .unwrap_or(text);
    let (authority, path) = rest.split_once('/').ok_or(NotAnXPost::Unrecognized)?;
    if authority.contains(['@', ':']) {
        return Err(NotAnXPost::Unrecognized);
    }
    let host = authority.to_ascii_lowercase();
    let host = host.strip_suffix('.').unwrap_or(&host);
    let host = host
        .strip_prefix("www.")
        .or_else(|| host.strip_prefix("mobile."))
        .unwrap_or(host);
    if !X_HOSTS.contains(&host) {
        return Err(NotAnXPost::Unrecognized);
    }

    let path = path.split(['?', '#']).next().unwrap_or("");
    let segments: Vec<&str> = path.split('/').filter(|segment| !segment.is_empty()).collect();
    let id = match segments.as_slice() {
        ["i", "article", ..] => return Err(NotAnXPost::Article),
        ["i", "web", "status", id, tail @ ..] | ["i", "status", id, tail @ ..] | [_, "status", id, tail @ ..]
            if media_tail(tail) =>
        {
            id
        }
        _ => return Err(NotAnXPost::Unrecognized),
    };

    id.parse()
}

fn media_tail(tail: &[&str]) -> bool {
    match tail {
        [] => true,
        ["photo" | "video", n] => n.bytes().all(|b| b.is_ascii_digit()) && !n.is_empty(),
        _ => false,
    }
}

fn strip_prefix_ignore_case<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let head = text.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix).then(|| &text[prefix.len()..])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(text: &str) -> Result<String, NotAnXPost> {
        x_post(text).map(|id| id.to_string())
    }

    #[test]
    fn the_forms_of_a_post_link_name_the_post() {
        for text in [
            "https://x.com/someone/status/1234567890",
            "https://x.com/someone/status/1234567890?s=20&t=abc",
            "https://twitter.com/someone/status/1234567890/",
            "https://mobile.twitter.com/someone/status/1234567890#reply",
            "https://www.x.com/someone/status/1234567890/photo/1",
            "https://X.com/someone/status/1234567890/video/2",
            "https://x.com./someone/status/1234567890",
            "x.com/i/web/status/1234567890",
            "http://x.com/i/status/1234567890",
            "  https://x.com/someone/status/1234567890  ",
        ] {
            assert_eq!(id(text), Ok("1234567890".to_owned()), "{text}");
        }
    }

    #[test]
    fn the_canonical_link_has_no_user_and_no_query() {
        let post = x_post("https://twitter.com/someone/status/42?s=20").unwrap();
        assert_eq!(post.url(), "https://x.com/i/status/42");
    }

    #[test]
    fn other_links_are_refused() {
        for text in [
            "",
            "https://x.com/someone",
            "https://x.com/someone/status/",
            "https://x.com/someone/status/12a",
            "https://x.com/someone/status/12345678901234567890",
            "https://x.com/someone/status/1/likes",
            "https://x.com/someone/status/1/photo/x",
            "https://notx.com/someone/status/1",
            "https://x.com.evil.example/someone/status/1",
            "https://user@x.com/someone/status/1",
            "https://x.com:8443/someone/status/1",
            "ftp://x.com/someone/status/1",
            "https://github.com/moyn-dev/sandcastle-incus",
        ] {
            assert_eq!(id(text), Err(NotAnXPost::Unrecognized), "{text}");
        }
    }

    #[test]
    fn an_x_article_says_it_cannot_be_previewed_yet() {
        assert_eq!(id("https://x.com/i/article/1234567890"), Err(NotAnXPost::Article));
    }
}
