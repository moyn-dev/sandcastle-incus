//! The ways into a Box's T3 that `box.sh pair` prints. A pairing link holds a token, so the links
//! are kept only in the cache, encrypted, for as long as T3 accepts them, and are shown only to
//! the launcher. The queue worker keeps them and the server shows them, so they go to the
//! `database` cache store whatever `CACHE_STORE` says: a memory store is one process's own.

use laravel::model::update;
use laravel::time::{Timestamp, ToSpan};
use laravel::{cache, crypt};
use serde::{Deserialize, Serialize};

use crate::actions::sc::{self, MachineState};
use crate::actions::{boxes, jobs};
use crate::models::{BoxRecord, JobKind, User};

/// T3 accepts a pairing link for 15 minutes (`images/box/README.md`, "`box.sh pair`").
const VALID_MINUTES: i64 = 15;

const STORE: &str = "database";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingLinks {
    /// The browser's pairing link, on the Box's own origin.
    pub pairing_url: String,
    /// The T3 page of the thread for the issue or pull request.
    pub thread_url: Option<String>,
    /// The `t3code://` link that adds the Box to the T3 desktop app. It carries `pairing_url`.
    pub app_link: String,
    pub until: Timestamp,
    /// The Box's own HTTPS hostname, which the links are on. Without one they are on its private
    /// address.
    #[serde(default)]
    pub hostname: Option<String>,
}

impl PairingLinks {
    /// Reads the links out of what the Box printed. `before` is the output up to the pairing,
    /// which may name the thread; `pairing` is what followed `== 5. pairing`. T3 prints its URLs
    /// with the address it listens on, so `origin`, where a browser reaches the Box's T3, replaces
    /// that. `box.sh pair` runs last, so the last link of each kind is its own: a repository's
    /// setup task that printed a link earlier does not get to choose where the launcher lands.
    pub fn find<'a>(
        thread_path: Option<&str>,
        pairing: impl IntoIterator<Item = &'a str>,
        origin: Option<&str>,
    ) -> Option<Self> {
        let mut pairing_url = None;
        let mut app_link = None;
        for line in pairing {
            if let Some(url) = first_word(line, "Pairing URL: ").filter(|url| is_http(url)) {
                pairing_url = Some(url);
            }
            if let Some(link) = first_word(line, "App link: ").filter(|link| link.starts_with("t3code://")) {
                app_link = Some(link);
            }
        }
        let pairing_url = match origin {
            Some(origin) => over(origin, pairing_url?),
            None => pairing_url?.to_owned(),
        };
        let app_link = with_pairing_url(app_link?, &pairing_url);
        let thread_url = thread_path
            .filter(|path| path.starts_with("/threads/"))
            .map(|path| over(&pairing_url, path));

        Some(Self {
            pairing_url,
            thread_url,
            app_link,
            until: Timestamp::from(laravel::now()) + VALID_MINUTES.minutes(),
            hostname: None,
        })
    }

    /// The links as the job page and `sc` show them.
    pub fn shown(&self) -> serde_json::Value {
        serde_json::json!({
            "pairing_url": self.pairing_url,
            "thread_url": self.thread_url,
            "app_link": self.app_link,
            "minutes_left": self.minutes_left(),
            "hostname": self.hostname,
        })
    }

    pub fn minutes_left(&self) -> i64 {
        let seconds = self.until.as_second() - Timestamp::from(laravel::now()).as_second();

        (seconds + 59) / 60
    }
}

/// The path of the thread's T3 page that the Box printed, if it printed one.
pub fn thread_path(line: &str) -> Option<&str> {
    first_word(line, "Thread path: ")
}

/// Keeps a job's links until the pairing link ends.
pub async fn keep(job_id: u64, links: &PairingLinks) -> laravel::Result<()> {
    keep_under(&format!("pairing-links:{job_id}"), links).await
}

pub async fn kept(job_id: u64) -> laravel::Result<Option<PairingLinks>> {
    kept_under(&format!("pairing-links:{job_id}")).await
}

/// Why a Box gave no new pairing link. The page shows [`Refusal::message`]; `sc` gets it with a
/// status of its own.
#[derive(Debug)]
pub enum Refusal {
    /// The Box has a job that has not ended.
    Unfinished {
        job: u64,
        kind: JobKind,
    },
    NotRunning,
    /// `sc ls` failed, so the Box was not asked.
    SandcastleSilent,
    /// `box.sh pair` failed or printed no link.
    NoLink,
}

impl Refusal {
    pub fn message(&self, machine: &str) -> String {
        match self {
            Self::Unfinished { kind, .. } => {
                let kind = match kind {
                    JobKind::Launch => "launch",
                    _ => "job",
                };
                format!("{machine} has an unfinished {kind}. Ask for a pairing link when it has ended.")
            }
            Self::NotRunning => format!("{machine} is not running. Launch it again to start it."),
            Self::SandcastleSilent => {
                "Sandcastle did not answer, so no pairing link was asked for. Try again.".to_owned()
            }
            Self::NoLink => {
                format!("{machine} gave no pairing link. Try again; if it fails again, launch the Box again.")
            }
        }
    }
}

/// Asks a running Box for a new pairing link for `user`, whom the caller found able to reach it.
/// The links are kept for that person alone and the Box notes when it was paired.
pub async fn ask(mut record: BoxRecord, user: &User) -> laravel::Result<Result<PairingLinks, Refusal>> {
    let name = record.name()?;
    if let Some(job) = jobs::unfinished(&record.machine).await? {
        return Ok(Err(Refusal::Unfinished {
            job: job.id,
            kind: job.kind,
        }));
    }
    let Ok(machines) = sc::machines().await else {
        return Ok(Err(Refusal::SandcastleSilent));
    };
    let Some(listed) = machines
        .into_iter()
        .find(|listed| listed.name == record.machine && listed.state == MachineState::Running)
    else {
        return Ok(Err(Refusal::NotRunning));
    };

    // Neither the output nor an error of the command leaves this function: both may hold the
    // link's token.
    let links = match sc::pair(&name)?.run().await {
        Ok(result) if result.successful() => {
            PairingLinks::find(None, result.output().lines(), boxes::t3_origin(&listed).as_deref())
        }
        _ => None,
    };
    let Some(links) = links else {
        return Ok(Err(Refusal::NoLink));
    };

    keep_asked(&record.machine, user.id, &links).await?;
    update!(record {
        paired_at: laravel::now()
    })
    .await?;

    Ok(Ok(links))
}

/// Keeps the links a person asked a running Box for, for them alone, until the pairing link ends.
pub async fn keep_asked(machine: &str, user_id: u64, links: &PairingLinks) -> laravel::Result<()> {
    keep_under(&asked_key(machine, user_id), links).await
}

pub async fn kept_asked(machine: &str, user_id: u64) -> laravel::Result<Option<PairingLinks>> {
    kept_under(&asked_key(machine, user_id)).await
}

fn asked_key(machine: &str, user_id: u64) -> String {
    format!("pairing-links:box:{machine}:{user_id}")
}

async fn keep_under(key: &str, links: &PairingLinks) -> laravel::Result<()> {
    cache::store(STORE)?
        .put(key, crypt::encrypt(links)?, VALID_MINUTES.minutes())
        .await
}

async fn kept_under(key: &str) -> laravel::Result<Option<PairingLinks>> {
    let Some(encrypted) = cache::store(STORE)?.get::<String>(key).await? else {
        return Ok(None);
    };
    let links: Option<PairingLinks> = crypt::decrypt(&encrypted).ok();

    Ok(links.filter(|links| links.minutes_left() > 0))
}

fn first_word<'a>(line: &'a str, prefix: &str) -> Option<&'a str> {
    line.strip_prefix(prefix)?.split_whitespace().next()
}

fn is_http(url: &str) -> bool {
    url.starts_with("http://") || url.starts_with("https://")
}

/// `link` with its `pairingUrl` set to `pairing_url`. T3 nests the browser's link, on the address it
/// listens on, in the app link (`t3code://pair?pairingUrl=…`, T3 v0.1.13).
fn with_pairing_url(link: &str, pairing_url: &str) -> String {
    let Some((head, query)) = link.split_once('?') else {
        return link.to_owned();
    };
    let query: Vec<String> = query
        .split('&')
        .map(|pair| match pair.split_once('=') {
            Some(("pairingUrl", _)) => format!("pairingUrl={}", encode_component(pairing_url)),
            _ => pair.to_owned(),
        })
        .collect();

    format!("{head}?{}", query.join("&"))
}

/// Percent-encodes all but the unreserved characters, as T3 encodes `pairingUrl`.
fn encode_component(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => char::from(byte).to_string(),
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

/// `url`'s path, query and fragment on the origin of `origin`. `url` may be a path alone.
fn over(origin: &str, url: &str) -> String {
    let scheme_end = origin.find("://").map_or(0, |at| at + 3);
    let origin_end = origin[scheme_end..]
        .find(['/', '?', '#'])
        .map_or(origin.len(), |at| scheme_end + at);
    let rest = match url.find("://") {
        Some(at) => url[at + 3..]
            .find(['/', '?', '#'])
            .map_or("", |from| &url[at + 3 + from..]),
        None => url,
    };

    format!("{}{rest}", &origin[..origin_end])
}

#[cfg(test)]
mod tests {
    use super::{over, with_pairing_url};

    #[test]
    fn a_link_moves_to_another_origin_and_keeps_its_token() {
        assert_eq!(
            over("http://10.1.2.3:3773", "http://0.0.0.0:3773/pair#token=abc"),
            "http://10.1.2.3:3773/pair#token=abc"
        );
        assert_eq!(
            over("https://box.example.dev/pair#token=abc", "/threads/42"),
            "https://box.example.dev/threads/42"
        );
        assert_eq!(
            over("http://10.1.2.3:3773", "http://0.0.0.0:3773"),
            "http://10.1.2.3:3773"
        );
    }

    #[test]
    fn the_app_link_carries_the_browsers_link_on_the_boxs_origin() {
        assert_eq!(
            with_pairing_url(
                "t3code://pair?pairingUrl=http%3A%2F%2F10.0.0.5%3A3773%2Fpair%23token%3Dabc",
                "https://box.example.dev/pair#token=abc"
            ),
            "t3code://pair?pairingUrl=https%3A%2F%2Fbox.example.dev%2Fpair%23token%3Dabc"
        );
        assert_eq!(
            with_pairing_url(
                "t3code://pair?token=abc&host=x",
                "https://box.example.dev/pair#token=abc"
            ),
            "t3code://pair?token=abc&host=x"
        );
    }
}
