//! The warnings of a person's own Boxes (#551): looping and stalled threads, threads with a large
//! context and pull requests whose checks fail. The Warnings page lists them and the navigation
//! counts those not dismissed. Everything comes from what the background cached (the
//! `t3-attention` tick, the activity sampler, the capture index and the pull request status), so
//! no page, prop or poll reaches a Box or asks GitHub.
//!
//! A dismissal covers one occurrence, named by [`Warning::key`]. [`sweep`] removes it once the
//! Box was observed without the warning, so a condition that clears and comes back is new.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use laravel::db::{self, values};
use laravel::time::Timestamp;
use serde::Serialize;

use crate::actions::agent_sessions::context::Context;
use crate::actions::box_activity;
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

/// Every warning of the person's own Boxes, dismissed ones included.
pub async fn of(viewer: &mut Viewer<'_>) -> laravel::Result<Vec<Warning>> {
    let seen = box_list::seen(viewer, View::Mine).await?;
    read(seen.iter().map(|(record, access)| (record, access.can_reach()))).await
}

pub async fn shown(viewer: &mut Viewer<'_>) -> laravel::Result<Shown> {
    let dismissed = dismissed_keys(viewer.user).await?;
    let (gone, warnings): (Vec<_>, Vec<_>) = of(viewer)
        .await?
        .into_iter()
        .partition(|warning| dismissed.contains(&warning.key));

    Ok(Shown {
        warnings,
        dismissed: gone.len(),
    })
}

/// The number of warnings not dismissed, for the navigation.
pub async fn count(viewer: &mut Viewer<'_>) -> laravel::Result<usize> {
    Ok(shown(viewer).await?.warnings.len())
}

/// Dismisses those of `keys` that name one of the person's warnings now; any other key is left out.
pub async fn dismiss(viewer: &mut Viewer<'_>, keys: &[String]) -> laravel::Result<usize> {
    let user_id = viewer.user.id;
    let asked: BTreeSet<&str> = keys.iter().map(String::as_str).collect();
    let now = Timestamp::from(laravel::now());
    let mut dismissed = 0;
    for warning in of(viewer).await?.into_iter().filter(|w| asked.contains(w.key.as_str())) {
        db::table("warning_dismissals")
            .insert_or_ignore([values! {
                user_id: user_id,
                box_id: warning.box_id.0,
                key: warning.key.as_str(),
                dismissed_at: now,
            }])
            .await?;
        dismissed += 1;
    }

    Ok(dismissed)
}

/// Shows every dismissed warning again.
pub async fn restore(user: &User) -> laravel::Result<()> {
    WarningDismissal::query()
        .filter(WarningDismissal::user_id.eq(user.id))
        .delete()
        .await?;
    Ok(())
}

async fn dismissed_keys(user: &User) -> laravel::Result<BTreeSet<String>> {
    Ok(WarningDismissal::query()
        .filter(WarningDismissal::user_id.eq(user.id))
        .get()
        .await?
        .into_iter()
        .map(|dismissal| dismissal.key)
        .collect())
}

/// The background tick: removes each dismissal whose warning cleared, which is when its Box was
/// observed and the warning is not among the person's. Only a Box that answers counts as
/// observed, so one that does not for a while keeps its dismissals.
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
        let current: BTreeSet<String> = read(records.iter().map(|record| (record, false)))
            .await?
            .into_iter()
            .map(|warning| warning.key)
            .collect();
        for dismissal in dismissals {
            if current.contains(&dismissal.key) {
                continue;
            }
            let cleared = match records.iter().find(|record| record.id == dismissal.box_id) {
                None => true,
                Some(record) => observed(record, Kind::of_key(&dismissal.key)).await?,
            };
            if cleared {
                dismissal.delete().await?;
            }
        }
    }

    Ok(())
}

/// Whether the Box said lately what it would take to list a warning of this kind.
async fn observed(record: &BoxRecord, kind: Option<Kind>) -> laravel::Result<bool> {
    let t3_answers = || async {
        Ok::<_, laravel::Error>(
            dashboard::reading(record)
                .await?
                .is_some_and(|reading| reading.t3_answers),
        )
    };
    Ok(match kind {
        None => true,
        Some(Kind::LargeContext) => t3_answers().await?,
        Some(Kind::Looping | Kind::Stalled) => {
            let now = Timestamp::from(laravel::now());
            let sampled = box_activity::latest(record.id)
                .await?
                .is_some_and(|latest| !latest.stale(now));
            sampled && t3_answers().await?
        }
        Some(Kind::FailingPull) => pull_status::cached(record).await?.is_some_and(|status| !status.stale),
    })
}

async fn read(records: impl Iterator<Item = (&BoxRecord, bool)>) -> laravel::Result<Vec<Warning>> {
    let mut warnings = Vec::new();
    let mut pulls = BTreeSet::new();
    for (record, can_reach) in records {
        if let Some(reading) = dashboard::reading(record).await? {
            warnings.extend(of_threads(record, reading, can_reach));
        }
        let status = pull_status::cached(record).await?;
        for pull in status.map(|status| status.pulls).unwrap_or_default() {
            let failing = matches!(pull.state, PullState::Open | PullState::Draft) && pull.checks == Checks::Failing;
            let url = pull.url.to_ascii_lowercase();
            if !failing || !pulls.insert(url.clone()) {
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
    }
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

    Ok(warnings)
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
            let key = format!("context:{id}:{}", context.session);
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
