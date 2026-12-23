//! The warnings of a person's own Boxes (#551): looping and stalled threads, threads with a large
//! context and pull requests whose checks fail. The Warnings page lists them and the navigation
//! counts those not dismissed. Everything comes from what the background cached (the
//! `t3-attention` tick, the activity sampler, the capture index and the pull request status), so
//! no page, prop or poll reaches a Box or asks GitHub.
//!
//! A dismissal covers one occurrence, named by [`Warning::key`]. [`sweep`] removes it once the
//! Box was observed without the warning, so a condition that clears and comes back is new. A
//! large context's key carries the turn since which it is large, so one that was compacted and
//! grew again between two sweeps is new too.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use laravel::cache;
use laravel::db::{self, values};
use laravel::time::{Timestamp, ToSpan};
use serde::Serialize;

use crate::actions::agent_sessions::context::Context;
use crate::actions::box_list::{self, View};
use crate::actions::dashboard::{self, Reading};
use crate::actions::health::Health;
use crate::actions::live::Live;
use crate::actions::pull_status::{self, Checks, PullState};
use crate::actions::visibility::Viewer;
use crate::models::{BoxId, BoxRecord, User, WarningDismissal};

/// In the order the page lists them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Looping,
    Stalled,
    FailingPull,
    LargeContext,
}

impl Kind {
    /// The first word of its occurrence's key.
    fn word(self) -> &'static str {
        match self {
            Self::Looping => "looping",
            Self::Stalled => "stalled",
            Self::FailingPull => "pull",
            Self::LargeContext => "context",
        }
    }

    fn of_key(key: &str) -> Option<Self> {
        let word = key.split(':').next()?;
        [Self::Looping, Self::Stalled, Self::FailingPull, Self::LargeContext]
            .into_iter()
            .find(|kind| kind.word() == word)
    }
}

#[derive(Debug, Serialize)]
pub struct Warning {
    /// Names this occurrence, the same across ticks while the condition holds.
    pub key: String,
    pub kind: Kind,
    pub box_id: BoxId,
    pub machine: String,
    /// The thread's title, redacted; `None` for a pull request.
    pub thread_title: Option<String>,
    pub agent: Option<String>,
    /// A session run without T3.
    pub direct: bool,
    /// A looping or stalled thread's live status, which says why.
    pub live: Option<Live>,
    /// A large context's numbers.
    pub context: Option<Context>,
    pub pull: Option<Pull>,
    /// Since when: the health's, the context's `as_of`, the pull request's last update.
    pub since: Option<Timestamp>,
    /// Whether the person may open the Box's T3 and its terminal.
    pub can_reach: bool,
}

#[derive(Debug, Serialize)]
pub struct Pull {
    pub number: u64,
    pub url: String,
    pub title: String,
}

/// What the Warnings page shows: the warnings not dismissed, and how many are.
#[derive(Debug, Serialize)]
pub struct Shown {
    pub warnings: Vec<Warning>,
    pub dismissed: usize,
}

/// Which of the person's warnings to dismiss.
pub enum Dismiss<'a> {
    Keys(&'a [String]),
    /// Every warning the person has now, however many.
    All,
}

/// The count is asked on every page and every 15 seconds; only the server reads and writes it.
const COUNT_STORE: &str = "memory";
const COUNT_SECONDS: i64 = 10;

/// The marker of a large context whose index does not say yet since which turn it is large: the
/// activity sample saw it before the next capture's index.
const TURN_UNKNOWN: &str = "-";

/// Every warning of the person's own Boxes, dismissed ones included.
pub async fn of(viewer: &mut Viewer<'_>) -> laravel::Result<Vec<Warning>> {
    let seen = box_list::seen(viewer, View::Mine).await?;
    let mut boxes = Vec::new();
    for (record, access) in &seen {
        boxes.push(of_box(record, access.can_reach()).await?);
    }

    Ok(listed(boxes))
}

/// The warnings not dismissed. Also keeps their number for [`count`], so a page that shows them
/// does not read them twice for its navigation.
pub async fn shown(viewer: &mut Viewer<'_>) -> laravel::Result<Shown> {
    let dismissed = dismissals(viewer.user).await?;
    let (gone, warnings): (Vec<_>, Vec<_>) = of(viewer)
        .await?
        .into_iter()
        .partition(|warning| dismissed.iter().any(|dismissal| covers(&dismissal.key, &warning.key)));
    cache::store(COUNT_STORE)?
        .put(&count_key(viewer.user), &warnings.len(), COUNT_SECONDS.seconds())
        .await?;

    Ok(Shown {
        warnings,
        dismissed: gone.len(),
    })
}

/// The number of warnings not dismissed, for the navigation: the one counted in the last ten
/// seconds, which a dismissal forgets.
pub async fn count(viewer: &mut Viewer<'_>) -> laravel::Result<usize> {
    if let Some(count) = cache::store(COUNT_STORE)?
        .get::<usize>(&count_key(viewer.user))
        .await
        .unwrap_or(None)
    {
        return Ok(count);
    }

    Ok(shown(viewer).await?.warnings.len())
}

fn count_key(user: &User) -> String {
    format!("warnings:count:{}", user.id)
}

async fn forget_count(user: &User) -> laravel::Result<()> {
    cache::store(COUNT_STORE)?.forget(&count_key(user)).await?;
    Ok(())
}

/// Dismisses those of the person's warnings now that are asked for; any other key is left out,
/// so nobody dismisses another person's warning.
pub async fn dismiss(viewer: &mut Viewer<'_>, which: Dismiss<'_>) -> laravel::Result<usize> {
    let user_id = viewer.user.id;
    let asked: BTreeSet<&str> = match which {
        Dismiss::Keys(keys) => keys.iter().map(String::as_str).collect(),
        Dismiss::All => BTreeSet::new(),
    };
    let now = Timestamp::from(laravel::now());
    let mut dismissed = 0;
    for warning in of(viewer)
        .await?
        .into_iter()
        .filter(|warning| matches!(which, Dismiss::All) || asked.contains(warning.key.as_str()))
    {
        // A pull request's warning is not one Box's: deleting one of its Boxes keeps it.
        let box_id = (warning.kind != Kind::FailingPull).then_some(warning.box_id.0);
        db::table("warning_dismissals")
            .insert_or_ignore([values! {
                user_id: user_id,
                box_id: box_id,
                key: warning.key.as_str(),
                dismissed_at: now,
            }])
            .await?;
        dismissed += 1;
    }
    forget_count(viewer.user).await?;

    Ok(dismissed)
}

/// Shows every dismissed warning again.
pub async fn restore(user: &User) -> laravel::Result<()> {
    WarningDismissal::query()
        .filter(WarningDismissal::user_id.eq(user.id))
        .delete()
        .await?;
    forget_count(user).await
}

async fn dismissals(user: &User) -> laravel::Result<Vec<WarningDismissal>> {
    WarningDismissal::query()
        .filter(WarningDismissal::user_id.eq(user.id))
        .get()
        .await
}

/// Whether a dismissal of `dismissed` covers the warning `key`: the same occurrence, or a large
/// context dismissed before the index said since which turn it is large, which the index now names.
fn covers(dismissed: &str, key: &str) -> bool {
    if dismissed == key {
        return true;
    }
    let Some(prefix) = dismissed.strip_suffix(TURN_UNKNOWN) else {
        return false;
    };
    Kind::of_key(dismissed) == Some(Kind::LargeContext)
        && key
            .strip_prefix(prefix)
            .is_some_and(|turn| !turn.is_empty() && turn.bytes().all(|b| b.is_ascii_digit()))
}

/// The background tick: removes each dismissal whose warning cleared, which is when the state of
/// the Box it was listed under was observed without it. Each Box's caches are read once, and
/// whether it was observed comes from the same read as its warnings, so a Box that starts to
/// answer between two reads clears nothing. A Box that does not answer keeps its dismissals.
pub async fn sweep() -> laravel::Result<()> {
    let mut by_user: BTreeMap<u64, Vec<WarningDismissal>> = BTreeMap::new();
    for dismissal in WarningDismissal::query().get().await? {
        by_user.entry(dismissal.user_id).or_default().push(dismissal);
    }
    for (user_id, dismissals) in by_user {
        let records = BoxRecord::query()
            .filter(BoxRecord::user_id.eq(user_id))
            .order_by(BoxRecord::launched_at.desc())
            .get()
            .await?;
        let mut boxes = Vec::new();
        for record in &records {
            boxes.push(of_box(record, false).await?);
        }
        let current: BTreeSet<&str> = boxes
            .iter()
            .flat_map(|of| &of.warnings)
            .map(|warning| warning.key.as_str())
            .collect();
        let dismissed: BTreeSet<&str> = dismissals.iter().map(|dismissal| dismissal.key.as_str()).collect();
        for dismissal in &dismissals {
            if current.contains(dismissal.key.as_str()) {
                continue;
            }
            // The index now says since which turn the dismissed context is large: the same
            // occurrence, under the key that names it from now on.
            if let Some(named) = current.iter().find(|key| covers(&dismissal.key, key)) {
                if dismissed.contains(named) {
                    WarningDismissal::query()
                        .filter(WarningDismissal::id.eq(dismissal.id))
                        .delete()
                        .await?;
                } else {
                    db::table("warning_dismissals")
                        .filter(db::col("id").eq(dismissal.id))
                        .update(values! { key: *named })
                        .await?;
                }
                continue;
            }
            if cleared(&dismissal.key, dismissal.box_id, &boxes) {
                WarningDismissal::query()
                    .filter(WarningDismissal::id.eq(dismissal.id))
                    .delete()
                    .await?;
            }
        }
    }

    Ok(())
}

/// Whether a dismissal whose warning is not listed now can go: the Boxes that could list it were
/// observed. A pull request's is cleared once every Box whose status names the pull request was
/// observed, or none names it.
fn cleared(key: &str, box_id: Option<u64>, boxes: &[OfBox]) -> bool {
    match Kind::of_key(key) {
        None => true,
        Some(Kind::FailingPull) => {
            let Some(url) = pull_url(key) else {
                return true;
            };
            boxes
                .iter()
                .filter(|of| of.pull_urls.contains(url))
                .all(|of| of.pulls_observed)
        }
        Some(kind) => {
            let Some(of) = boxes.iter().find(|of| Some(of.record_id) == box_id) else {
                return true;
            };
            match kind {
                Kind::LargeContext => of.t3_answers,
                _ => of.t3_answers && of.sampled,
            }
        }
    }
}

/// The url of `pull:<url>:<head sha>`.
fn pull_url(key: &str) -> Option<&str> {
    Some(key.strip_prefix("pull:")?.rsplit_once(':')?.0)
}

/// One Box's warnings and what its caches were observed for, each cache read once.
struct OfBox {
    record_id: u64,
    warnings: Vec<Warning>,
    /// T3 answered lately, so a thread or a large context it does not list is gone.
    t3_answers: bool,
    /// The activity sample is fresh, so a thread's health it does not show is gone.
    sampled: bool,
    /// Every pull request url the cached status names, lower-case.
    pull_urls: BTreeSet<String>,
    /// GitHub gave the status: it is not a stand-in marked stale.
    pulls_observed: bool,
}

async fn of_box(record: &BoxRecord, can_reach: bool) -> laravel::Result<OfBox> {
    let reading = dashboard::reading(record).await?;
    let (t3_answers, sampled) = reading
        .as_ref()
        .map_or((false, false), |reading| (reading.t3_answers, reading.sampled));
    let mut warnings = reading.map_or_else(Vec::new, |reading| of_threads(record, reading, can_reach));
    let status = pull_status::cached(record).await?;
    // The cache holds GitHub's answers alone, each replacing the last whole, so what a status does
    // not name is gone as of its `checked_at`, however old.
    let pulls_observed = status.as_ref().is_some_and(|status| !status.stale);
    let mut pull_urls = BTreeSet::new();
    for pull in status.map(|status| status.pulls).unwrap_or_default() {
        let url = pull.url.to_ascii_lowercase();
        pull_urls.insert(url.clone());
        let failing = matches!(pull.state, PullState::Open | PullState::Draft) && pull.checks == Checks::Failing;
        if !failing {
            continue;
        }
        warnings.push(Warning {
            key: format!("pull:{url}:{}", pull.head_sha),
            kind: Kind::FailingPull,
            box_id: record.box_id(),
            machine: record.machine.clone(),
            thread_title: None,
            agent: None,
            direct: false,
            live: None,
            context: None,
            since: pull.updated_at.parse().ok(),
            pull: Some(Pull {
                number: pull.number,
                url: pull.url,
                title: pull.title,
            }),
            can_reach,
        });
    }

    Ok(OfBox {
        record_id: record.id,
        warnings,
        t3_answers,
        sampled,
        pull_urls,
        pulls_observed,
    })
}

/// The Boxes' warnings in the page's order, one per pull request: the first Box's that lists it.
fn listed(boxes: Vec<OfBox>) -> Vec<Warning> {
    let mut pulls = BTreeSet::new();
    let mut warnings: Vec<Warning> = boxes
        .into_iter()
        .flat_map(|of| of.warnings)
        .filter(|warning| {
            warning
                .pull
                .as_ref()
                .is_none_or(|pull| pulls.insert(pull.url.to_ascii_lowercase()))
        })
        .collect();
    warnings.sort_by_key(|warning| {
        let tokens = warning.context.as_ref().map_or(0, |context| context.context_tokens);
        (
            warning.kind,
            Reverse(tokens),
            warning.since.is_none(),
            warning.since,
            warning.box_id.0,
        )
    });

    warnings
}

fn of_threads(record: &BoxRecord, reading: Reading, can_reach: bool) -> Vec<Warning> {
    let mut warnings = Vec::new();
    for thread in reading.threads {
        let agent = thread.detail.and_then(|detail| detail.agent);
        let warning = |kind, key: String| Warning {
            key,
            kind,
            box_id: record.box_id(),
            machine: record.machine.clone(),
            thread_title: Some(thread.title.clone()),
            agent: agent.clone(),
            direct: thread.direct,
            live: None,
            context: None,
            pull: None,
            since: None,
            can_reach,
        };
        let id = record.id;
        if let Some(context) = thread.context.clone().filter(Context::is_large) {
            let turn = context
                .large_since_turn
                .map_or_else(|| TURN_UNKNOWN.to_owned(), |turn| turn.to_string());
            let key = format!("context:{id}:{}:{turn}", context.session);
            warnings.push(Warning {
                since: Some(context.as_of),
                context: Some(context),
                ..warning(Kind::LargeContext, key)
            });
        }
        if !dashboard::needs(&thread.live) {
            continue;
        }
        let (kind, key, since) = match &thread.live.health {
            Some(Health::Looping { since, tool, .. }) => {
                let at = since.map_or_else(|| tool.clone(), |since| since.to_string());
                (Kind::Looping, format!("looping:{id}:{}:{at}", thread.key), *since)
            }
            Some(Health::Stalled { since }) => (
                Kind::Stalled,
                format!("stalled:{id}:{}:{since}", thread.key),
                Some(*since),
            ),
            _ => continue,
        };
        warnings.push(Warning {
            since,
            live: Some(thread.live.clone()),
            ..warning(kind, key)
        });
    }

    warnings
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(record_id: u64, t3_answers: bool, sampled: bool, pulls: Option<bool>) -> OfBox {
        OfBox {
            record_id,
            warnings: Vec::new(),
            t3_answers,
            sampled,
            pull_urls: pulls
                .map(|_| BTreeSet::from(["https://github.com/o/r/pull/5".to_owned()]))
                .unwrap_or_default(),
            pulls_observed: pulls.unwrap_or(false),
        }
    }

    #[test]
    fn a_dismissal_clears_only_when_the_read_that_lacks_its_warning_observed_the_box() {
        let looping = ("looping:7:t:2026-12-23T09:51:00Z", Some(7));
        assert!(
            !cleared(looping.0, looping.1, &[read(7, false, true, None)]),
            "T3 did not answer"
        );
        assert!(
            !cleared(looping.0, looping.1, &[read(7, true, false, None)]),
            "no fresh sample"
        );
        assert!(cleared(looping.0, looping.1, &[read(7, true, true, None)]));
        assert!(cleared(looping.0, looping.1, &[]), "the Box's record is gone");

        let context = ("context:7:s:4", Some(7));
        assert!(!cleared(context.0, context.1, &[read(7, false, true, None)]));
        assert!(cleared(context.0, context.1, &[read(7, true, false, None)]));
    }

    #[test]
    fn a_pull_requests_dismissal_clears_once_every_box_that_names_it_was_observed() {
        let pull = ("pull:https://github.com/o/r/pull/5:abc", None);
        assert!(!cleared(
            pull.0,
            pull.1,
            &[read(1, true, true, Some(true)), read(2, true, true, Some(false))]
        ));
        assert!(cleared(
            pull.0,
            pull.1,
            &[read(1, true, true, Some(true)), read(2, true, true, None)]
        ));
        assert!(cleared(pull.0, pull.1, &[]), "no Box names it");
        assert_eq!(pull_url(pull.0), Some("https://github.com/o/r/pull/5"));
    }

    #[test]
    fn a_context_dismissed_without_its_turn_covers_the_turn_the_index_names_and_nothing_else() {
        assert!(covers("context:7:s:-", "context:7:s:4"));
        assert!(covers("context:7:s:4", "context:7:s:4"));
        assert!(!covers("context:7:s:4", "context:7:s:9"));
        assert!(!covers("context:7:s:4", "context:7:s:-"), "compacted and large again");
        assert!(!covers("context:7:s:-", "context:7:s2:4"));
        assert!(!covers("context:7:s:-", "context:7:s:"));
    }
}
