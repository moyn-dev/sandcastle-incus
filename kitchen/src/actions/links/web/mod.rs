//! The only code that fetches a web page (ADR-0008, decisions 16 and 17): the preview of an
//! article, fetched by the Kitchen behind its guard. A Link Box fetches pages itself.

pub mod extract;
pub mod guard;

use std::sync::Arc;
use std::time::Duration;

use laravel::cache;
use laravel::http::client::reqwest;
use laravel::http::client::{Client, StreamedResponse};
use laravel::prelude::*;
use laravel::stream::StreamExt;
use url::Url;

use self::extract::Extracted;
#[cfg(feature = "testing")]
use self::guard::Lookup;
use self::guard::{Blocked, Denied, Guard, Resolver, system_lookup};
use super::budget;
use super::material::{Content, Page, Unread};
use crate::actions::sc;
use crate::config::links::Links;

const MAX_REDIRECTS: usize = 5;
/// The most of a body read, as it comes over the wire.
pub const MAX_BODY: usize = 2 * 1024 * 1024;
/// The most time a whole fetch takes, DNS and redirects included.
const DEADLINE: Duration = Duration::from_secs(15);
const USER_AGENT: &str = concat!("Sandcastle-Kitchen/", env!("CARGO_PKG_VERSION"), " (link preview)");
/// How long a page that was read is kept.
const CACHED_HOURS: i64 = 1;

/// Why the Kitchen did not read a page. [`Failure::sentence`] is what a person is told: it says
/// the same of an address that is refused and of one that does not answer, so a preview tells
/// nobody what a name resolves to inside.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// The URL of a hop is not one the Kitchen asks.
    NotAllowed,
    /// The name resolves to an address the Kitchen does not connect to.
    Blocked,
    Unreachable,
    Status(u16),
    Encoding,
    Type,
    Slow,
    Redirects,
    Unreadable,
}

impl Failure {
    pub fn sentence(self) -> String {
        match self {
            Self::NotAllowed | Self::Blocked | Self::Unreachable => {
                "The Kitchen could not reach a public web page at this address.".to_owned()
            }
            Self::Status(status) => format!("The page answered HTTP {status}."),
            Self::Encoding => "The page came compressed, though the Kitchen asked for it as it is.".to_owned(),
            Self::Type => "The page is not HTML or text.".to_owned(),
            Self::Slow => "The page took too long.".to_owned(),
            Self::Redirects => "The page redirects too often.".to_owned(),
            Self::Unreadable => "The Kitchen could not read the page in the time it has.".to_owned(),
        }
    }
}

/// What a test puts in the place of the network. A release build has no way to set one.
#[cfg(feature = "testing")]
#[derive(Clone)]
pub struct TestNetwork {
    pub lookup: Lookup,
    pub also_allowed: Vec<std::net::IpAddr>,
    pub deadline: Duration,
}

#[cfg(feature = "testing")]
static TEST_NETWORK: std::sync::Mutex<Option<TestNetwork>> = std::sync::Mutex::new(None);

#[cfg(feature = "testing")]
pub fn set_test_network(network: Option<TestNetwork>) {
    *TEST_NETWORK.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = network;
}

#[cfg(feature = "testing")]
fn test_network() -> Option<TestNetwork> {
    TEST_NETWORK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

/// The guard for one resolution.
fn guard(denied: &Denied) -> Guard {
    let guard = Guard {
        lookup: system_lookup(),
        denied: denied.clone(),
        also_allowed: Vec::new(),
    };
    #[cfg(feature = "testing")]
    if let Some(test) = test_network() {
        return Guard {
            lookup: test.lookup,
            also_allowed: test.also_allowed,
            ..guard
        };
    }

    guard
}

fn deadline() -> Duration {
    #[cfg(feature = "testing")]
    if let Some(test) = test_network() {
        return test.deadline;
    }

    DEADLINE
}

/// The Kitchen's client for pages, one for the application: registered in `app.rs`.
pub struct Fetcher {
    client: Client,
    /// The list did not parse: nothing is fetched rather than something it meant to refuse.
    broken: bool,
}

impl Fetcher {
    pub fn new(links: &Links) -> Self {
        let (denied, broken) = match Denied::parse(links.fetch_deny.as_deref().unwrap_or_default()) {
            Ok(denied) => {
                tracing::info!(addresses = ?denied.addresses(), "page fetches refuse KITCHEN_FETCH_DENY");
                (denied, false)
            }
            Err(entry) => {
                tracing::error!(%entry, "KITCHEN_FETCH_DENY holds what is no IP address: the Kitchen fetches no page");
                (Denied::default(), true)
            }
        };
        let resolver: Arc<Resolver> = Arc::new(Resolver(Arc::new(move || Arc::new(guard(&denied)))));
        let client = Client::new()
            .user_agent(USER_AGENT)
            .timeout(10.seconds())
            .configure_transport(move |transport| {
                transport
                    .dns_resolver(resolver.clone())
                    .no_proxy()
                    .redirect(reqwest::redirect::Policy::none())
                    .retry(reqwest::retry::never())
                    .no_gzip()
                    .no_brotli()
                    .no_zstd()
                    .no_deflate()
                    // Each fetch resolves and checks anew.
                    .pool_max_idle_per_host(0)
            });

        Self { client, broken }
    }

    /// Whether `url` is one the Kitchen asks at all, before anything is spent on it.
    async fn asks(&self, url: &Url) -> bool {
        !self.broken && guard::check_url(&mut url.clone(), &refused_domains().await)
    }

    /// The page at `url`, its redirects followed here, each hop checked from the start.
    pub async fn fetch(&self, url: &Url) -> Result<Extracted, Failure> {
        if self.broken {
            return Err(Failure::NotAllowed);
        }
        let refused = refused_domains().await;
        let (base, html, body) = tokio::time::timeout(deadline(), self.follow(url.clone(), &refused))
            .await
            .map_err(|_| Failure::Slow)??;
        // Off the async threads: it is CPU alone, with its own limits.
        let extracted = tokio::task::spawn_blocking(move || {
            let (text, cut) = body;
            let mut found = if html {
                extract::html(&text, &base, extract::DEADLINE).map_err(|_| Failure::Unreadable)?
            } else {
                extract::plain(&text)
            };
            found.cut |= cut;
            Ok::<_, Failure>(found)
        })
        .await
        .map_err(|_| Failure::Unreadable)??;

        Ok(extracted)
    }

    /// The final URL, whether it is HTML, and the decoded body with whether it was cut.
    async fn follow(&self, mut url: Url, refused: &[String]) -> Result<(Url, bool, (String, bool)), Failure> {
        for _ in 0..=MAX_REDIRECTS {
            if !guard::check_url(&mut url, refused) {
                return Err(Failure::NotAllowed);
            }
            // The framework expands `{name}` in a URL, so no brace reaches it.
            let sent = url.as_str().replace('{', "%7B").replace('}', "%7D");
            let response = self
                .client
                .get(sent)
                .header("accept", "text/html, text/markdown, text/plain")
                .header("accept-encoding", "identity")
                .stream()
                .await
                .map_err(|error| failure_of(&error))?;
            let status = response.status().as_u16();
            if matches!(status, 301 | 302 | 303 | 307 | 308) {
                url = response
                    .header("location")
                    .and_then(|location| url.join(location).ok())
                    .ok_or(Failure::Status(status))?;
                continue;
            }
            if !(200..300).contains(&status) {
                return Err(Failure::Status(status));
            }
            let (html, body) = read(response).await?;

            return Ok((url, html, body));
        }

        Err(Failure::Redirects)
    }
}

fn failure_of(error: &(dyn std::error::Error + 'static)) -> Failure {
    let mut cause = Some(error);
    while let Some(error) = cause {
        if error.is::<Blocked>() {
            return Failure::Blocked;
        }
        cause = error.source();
    }

    Failure::Unreachable
}

/// The body of a page of text, at most [`MAX_BODY`] of it, decoded by its charset.
async fn read(response: StreamedResponse) -> Result<(bool, (String, bool)), Failure> {
    let encoded = response
        .headers()
        .get_all("content-encoding")
        .iter()
        .any(|value| !value.as_bytes().eq_ignore_ascii_case(b"identity"));
    if encoded {
        return Err(Failure::Encoding);
    }
    let content_type = response.header("content-type").unwrap_or_default().to_ascii_lowercase();
    let mut parts = content_type.split(';').map(str::trim);
    let html = match parts.next() {
        Some("text/html") => true,
        Some("text/plain" | "text/markdown") => false,
        _ => return Err(Failure::Type),
    };
    let charset = parts
        .find_map(|part| part.strip_prefix("charset="))
        .and_then(|label| encoding_rs::Encoding::for_label(label.trim_matches('"').as_bytes()))
        .unwrap_or(encoding_rs::UTF_8);

    let mut chunks = response.chunks();
    let mut body = Vec::new();
    let mut cut = false;
    while let Some(chunk) = chunks.next().await {
        let chunk = chunk.map_err(|error| failure_of(&error))?;
        let room = MAX_BODY - body.len();
        body.extend_from_slice(&chunk[..chunk.len().min(room)]);
        if chunk.len() > room {
            cut = true;
            break;
        }
    }
    let text = charset.decode(&body).0.into_owned();

    Ok((html, (text, cut)))
}

/// The Kitchen's own host and the Project Domains of the Launch Project's Boxes, as the kept `sc
/// ls` names them.
async fn refused_domains() -> Vec<String> {
    let mut domains: Vec<String> = Url::parse(&laravel::config().app.url)
        .ok()
        .and_then(|url| url.host_str().map(|host| host.trim_end_matches('.').to_owned()))
        .into_iter()
        .collect();
    let kept = sc::kept().await.unwrap_or_default();
    for machine in kept.machines.iter().flatten() {
        for hostname in &machine.public_hostnames {
            // `<box>.<project domain>` names the domain; another hostname names itself alone.
            let domain = hostname
                .strip_prefix(machine.name.as_str())
                .and_then(|rest| rest.strip_prefix('.'))
                .filter(|rest| rest.contains('.'))
                .unwrap_or(hostname);
            if !domains.iter().any(|known| known == domain) {
                domains.push(domain.to_owned());
            }
        }
    }

    domains
}

fn cache_key(url: &str) -> String {
    format!("links:page:{url}")
}

/// What a preview of the article at `url` (canonical) reads for `user_id`: the page from the last
/// hour's cache or fetched now, else why there is none. Every preview counts against the person's
/// day, only a fetch against the Kitchen's. `Err` is the person's own limit.
pub async fn page(user_id: u64, url: &Url) -> laravel::Result<Result<Content, &'static str>> {
    if let Err(over) = budget::charge_page(user_id).await? {
        return Ok(Err(over));
    }
    let store = cache::store("database")?;
    if let Some(kept) = store.get::<Page>(&cache_key(url.as_str())).await? {
        return Ok(Ok(Content::Page(kept)));
    }
    let links = laravel::config();
    let links = links.section::<Links>();
    let fetcher = laravel::resolve::<Fetcher>().await?;
    // A URL that is never asked costs the Kitchen's day nothing.
    if !fetcher.asks(url).await {
        return Ok(Ok(Content::Unread(Unread {
            unread: Failure::NotAllowed.sentence(),
        })));
    }
    if let Err(over) = budget::spend_page_fetch(links).await? {
        return Ok(Ok(Content::Unread(Unread {
            unread: over.to_owned(),
        })));
    }

    Ok(Ok(match fetcher.fetch(url).await {
        Ok(found) => {
            let page = Page {
                title: found.title,
                text: found.text,
                links: found.links,
                cut: found.cut,
            };
            store.put(&cache_key(url.as_str()), &page, CACHED_HOURS.hours()).await?;
            Content::Page(page)
        }
        Err(failure) => {
            tracing::info!(?failure, "a link preview's page was not read");
            Content::Unread(Unread {
                unread: failure.sentence(),
            })
        }
    }))
}
