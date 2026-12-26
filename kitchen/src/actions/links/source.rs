//! A pasted link (ADR-0008, decision 2): an X post, or a web page. Parsed once at the boundary;
//! the rest of the Kitchen takes a [`Link`].

use std::fmt;
use std::str::FromStr;

use url::{Host, Url};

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
    #[error("An X Article's own link cannot be read. Paste the link of the post that carries the Article.")]
    Article,
}

const X_HOSTS: [&str; 2] = ["x.com", "twitter.com"];

/// The post `text` links to: `https://x.com/<user>/status/<id>`, `x.com/i/web/status/<id>` or
/// `x.com/i/status/<id>`, on `x.com` or `twitter.com` with `www.` or `mobile.`, with any query,
/// fragment, trailing slash or `/photo/<n>` and `/video/<n>`. Anything else is refused,
/// `x.com/i/article/<id>` with its own sentence: X's API reads an Article only through the post that
/// carries it.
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

/// The longest web link the Kitchen takes.
const MAX_URL: usize = 2048;

/// What a pasted link is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Link {
    X(PostId),
    /// A web page's canonical URL.
    Web(Url),
}

/// Why a pasted text is no link the Kitchen takes, a sentence for the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum NotALink {
    #[error(transparent)]
    X(NotAnXPost),
    #[error("Paste the link of an X post or of an article, such as https://example.com/article.")]
    Unrecognized,
    #[error("Paste a link without a user name, a port of its own or an IP address.")]
    Refused,
}

/// The link `text` is. Any other path on X's hosts is refused; every other `http` or `https` URL
/// with a dotted host is a web page.
pub fn link(text: &str) -> Result<Link, NotALink> {
    let text = text.trim();
    match x_post(text) {
        Ok(id) => return Ok(Link::X(id)),
        Err(article @ NotAnXPost::Article) => return Err(NotALink::X(article)),
        Err(NotAnXPost::Unrecognized) => {}
    }
    let web = ["https://", "http://"]
        .iter()
        .any(|scheme| strip_prefix_ignore_case(text, scheme).is_some());
    if !web || text.len() > MAX_URL {
        return Err(NotALink::Unrecognized);
    }
    let mut url = Url::parse(text).map_err(|_| NotALink::Unrecognized)?;
    if !url.username().is_empty() || url.password().is_some() || url.port().is_some() {
        return Err(NotALink::Refused);
    }
    let host = match url.host() {
        Some(Host::Domain(host)) => host.trim_end_matches('.').to_owned(),
        _ => return Err(NotALink::Refused),
    };
    if !host.contains('.') {
        return Err(NotALink::Unrecognized);
    }
    if is_x_host(&host) {
        return Err(NotALink::X(NotAnXPost::Unrecognized));
    }
    url.set_host(Some(&host)).map_err(|_| NotALink::Unrecognized)?;
    url.set_fragment(None);
    without_tracking(&mut url);

    Ok(Link::Web(url))
}

/// Removes the `utm_*` parameters, and nothing else of the query.
fn without_tracking(url: &mut Url) {
    let Some(query) = url.query() else { return };
    let kept: Vec<&str> = query
        .split('&')
        .filter(|pair| !pair.is_empty() && !pair.to_ascii_lowercase().starts_with("utm_"))
        .collect();
    let kept = kept.join("&");
    url.set_query((!kept.is_empty()).then_some(kept.as_str()));
}

fn is_x_host(host: &str) -> bool {
    let host = host
        .strip_prefix("www.")
        .or_else(|| host.strip_prefix("mobile."))
        .unwrap_or(host);
    X_HOSTS.contains(&host)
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

    fn web(text: &str) -> Result<String, NotALink> {
        match link(text)? {
            Link::Web(url) => Ok(url.to_string()),
            Link::X(id) => Ok(id.url()),
        }
    }

    #[test]
    fn a_web_link_is_canonical() {
        for (text, canonical) in [
            (
                "HTTPS://Blog.Example.COM./a?utm_source=x&id=7&UTM_medium=y&s=1#top",
                "https://blog.example.com/a?id=7&s=1",
            ),
            ("http://example.com:80?utm_a=1", "http://example.com/"),
            ("https://bücher.example/ü", "https://xn--bcher-kva.example/%C3%BC"),
        ] {
            assert_eq!(web(text).as_deref(), Ok(canonical), "{text}");
            assert_eq!(web(canonical).as_deref(), Ok(canonical), "{canonical}");
        }
    }

    #[test]
    fn what_is_no_web_link_is_refused() {
        for text in ["example.com/a", "ftp://example.com/", "https://intranet/", "not a link"] {
            assert_eq!(web(text), Err(NotALink::Unrecognized), "{text}");
        }
        for text in [
            "https://user@example.com/",
            "https://example.com:8443/",
            "http://127.0.0.1/",
            "http://2130706433/",
            "http://[::1]/",
        ] {
            assert_eq!(web(text), Err(NotALink::Refused), "{text}");
        }
        for text in ["https://x.com/someone", "https://www.twitter.com/i/lists/1"] {
            assert_eq!(web(text), Err(NotALink::X(NotAnXPost::Unrecognized)), "{text}");
        }
        assert_eq!(web("https://x.com/i/article/1"), Err(NotALink::X(NotAnXPost::Article)));
    }

    #[test]
    fn an_x_article_says_it_cannot_be_previewed_yet() {
        assert_eq!(id("https://x.com/i/article/1234567890"), Err(NotAnXPost::Article));
    }
}
