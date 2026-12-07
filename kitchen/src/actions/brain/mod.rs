//! A deleted Box's page in the brain: what the agent did, written by a model from the Claude Code
//! sessions in the Box's archive, and a page per repository that lists the runs of its Boxes.
//!
//! Off when the brain or the model is not configured: then no `Summary` is made, no job is
//! queued, and no page shows a trace of it.

mod mcp;
mod model;
mod page;
mod redact;

use laravel::db;
use laravel::model::{create, update};
use laravel::time::Timestamp;
use serde_json::{Value, json};

pub use self::redact::redact;
use crate::actions::archives;
use crate::actions::given_secrets;
use crate::actions::repository_secrets;
use crate::actions::transcript::{Entry, EntryKind};
use crate::config::brain::Brain;
use crate::config::launch::Launch;
use crate::jobs::SummarizeArchive;
use crate::models::{Archive, Summary, SummaryState, User};

/// The brain and the model, when both are configured.
#[derive(Debug, Clone)]
pub struct Settings {
    pub brain_url: String,
    pub brain_token: String,
    pub page_url: Option<String>,
    pub model_url: String,
    pub model_key: String,
    pub model: String,
    /// What the Box was given and the values of the repository's secrets now, for the attempt at
    /// hand: removed by value from everything the attempt sends or stores, as the Kitchen's own
    /// secrets are.
    given: Vec<String>,
}

pub fn settings() -> Option<Settings> {
    let config = laravel::config();
    let brain = config.section::<Brain>();
    let set = |value: &Option<String>| {
        value
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    };

    Some(Settings {
        brain_url: set(&brain.url)?,
        brain_token: set(&brain.token)?,
        page_url: set(&brain.page_url),
        model_url: set(&brain.model_url)?,
        model_key: set(&brain.model_key)?,
        model: brain.model.trim().to_owned(),
        given: Vec::new(),
    })
}

impl Settings {
    /// The values that must never appear in what the Kitchen stores or sends of an attempt.
    fn secrets(&self) -> Vec<String> {
        let mut secrets = vec![self.brain_token.clone(), self.model_key.clone()];
        secrets.extend(
            laravel::config()
                .section::<Launch>()
                .proxy_api_key
                .clone()
                .filter(|key| !key.is_empty()),
        );
        secrets.extend(self.given.iter().cloned());
        secrets
    }

    /// `text` without the Kitchen's own secrets, what the Box was given, the repository's secrets
    /// and token shapes.
    pub(super) fn scrub(&self, text: &str) -> String {
        let mut text = text.to_owned();
        for secret in self.secrets() {
            text = text.replace(&secret, "[secret]");
        }
        redact(&text)
    }

    /// Where a person reads the page `slug`, when the operator said where pages are read.
    pub fn page_link(&self, slug: &str) -> Option<String> {
        self.page_url.as_ref().map(|url| format!("{url}{slug}"))
    }
}

/// What the archive page shows of its page in the brain: nothing while the brain is not
/// configured or the archive has no page; else its state, the slug and link once written, and
/// the last error while it is not.
pub async fn shown(archive: &Archive) -> laravel::Result<Option<Value>> {
    let Some(settings) = settings() else {
        return Ok(None);
    };
    let Some(summary) = Summary::first_where(Summary::archive_id.eq(archive.id)).await? else {
        return Ok(None);
    };
    let written = summary.state == SummaryState::Written;

    Ok(Some(json!({
        "state": summary.state,
        "slug": summary.slug.as_ref().filter(|_| written),
        "url": summary.slug.as_deref().filter(|_| written).and_then(|slug| settings.page_link(slug)),
        "error": summary.error.as_ref().filter(|_| !written),
        "tries": summary.tries,
    })))
}

/// Queues the page of a deleted Box's archive, when the brain is configured, and hands what the
/// Box was given to the archive while a page is pending, else drops it. `since` is when the Box
/// came to exist. A second call for the same archive queues nothing.
///
/// All of it is one transaction, and the delete calls it inside the one that shows the archive
/// as a deleted Box's. So a write that fails leaves nothing half done: no rows under the name
/// of a Box that is gone, and no archive shown without its page's row. The job is pushed after
/// the commit. The caller hands an error to [`settle`].
pub async fn queue(archive: &Archive, since: Timestamp) -> laravel::Result<()> {
    db::transaction(async |_tx| {
        // Before the job is queued: it must find what the Box was given.
        given_secrets::keep_for(&archive.machine, since, archive.id).await?;
        if settings().is_some() {
            queue_once(archive).await?;
        }
        let pending = Summary::query()
            .filter(Summary::archive_id.eq(archive.id) & Summary::state.eq(SummaryState::Pending))
            .exists()
            .await?;
        if !pending {
            given_secrets::forget_archive(archive.id).await?;
        }

        Ok(())
    })
    .await
}

/// What an error of the transaction around [`queue`] means for the delete. A write that failed
/// rolled everything back: the error is returned, the delete's attempt fails and runs again.
/// An error from after the commit is one of two. The job was never pushed: the page's row goes,
/// so the next attempt queues it again, and the error is returned. Or the queue ran the job
/// where it was pushed and the page itself failed: that is on its `Summary`, and never fails a
/// delete.
pub async fn settle(archive: &Archive, error: laravel::Error) -> laravel::Result<()> {
    if !error.is::<db::AfterCommitError>() {
        return Err(error);
    }
    let summary = Summary::first_where(Summary::archive_id.eq(archive.id)).await?;
    match summary {
        Some(summary) if summary.state == SummaryState::Pending && summary.tries == 0 => {
            summary.delete().await?;
            Err(error)
        }
        Some(_) => {
            tracing::warn!(archive = archive.id, %error, "the brain page failed where it was queued");
            Ok(())
        }
        None => Err(error),
    }
}

async fn queue_once(archive: &Archive) -> laravel::Result<()> {
    if Summary::first_where(Summary::archive_id.eq(archive.id))
        .await?
        .is_some()
    {
        return Ok(());
    }
    let Some(deleted_at) = archive.deleted_at else {
        return Ok(());
    };
    let login = User::find(archive.user_id)
        .await?
        .map_or_else(|| "unknown".to_owned(), |user| user.login);
    // The job is pushed once the row is committed. `settle` removes a row whose push failed: a
    // row without a job would stay pending for good.
    db::transaction(async |_tx| {
        let summary = create!(Summary {
            archive_id: archive.id,
            machine: &archive.machine,
            owner: &archive.owner,
            repo: &archive.repo,
            kind: &archive.kind,
            number: archive.number,
            login: login,
            title: archive.title.clone(),
            deleted_at: deleted_at,
            state: SummaryState::Pending,
            tries: 0_u32,
        })
        .await?;
        SummarizeArchive { summary }.dispatch().await?;

        Ok(())
    })
    .await
}

/// One attempt at a pending page. An error is recorded on the `Summary` without secrets and
/// returned, so the queue tries again after its wait.
pub async fn attempt(summary: &Summary, number: u32) -> laravel::Result<()> {
    let Some(mut summary) = Summary::find(summary.id).await? else {
        return Ok(());
    };
    if summary.state != SummaryState::Pending {
        return Ok(());
    }
    let Some(mut settings) = settings() else {
        update!(summary {
            state: SummaryState::Failed,
            error: Some("the brain was turned off before the page was written".to_owned()),
        })
        .await?;
        given_secrets::forget_archive(summary.archive_id).await?;
        return Ok(());
    };
    // Counted before the work, so an attempt the queue stops at its timeout still counts.
    update!(summary { tries: number }).await?;

    // Without the values to remove nothing is read or sent: a value that cannot be read cannot
    // be removed.
    let written = match given_values(&summary).await {
        Ok(values) => {
            settings.given = values;
            write(&settings, &mut summary).await
        }
        Err(error) => Err(error),
    };
    match written {
        Ok(slug) => {
            update!(summary {
                state: SummaryState::Written,
                error: None::<String>,
                tries: number,
            })
            .await?;
            tracing::info!(summary = summary.id, slug, "brain page written");
            given_secrets::forget_archive(summary.archive_id).await?;
            if let Err(error) = write_rollup(&settings, &summary).await {
                let error = settings.scrub(&error.to_string());
                tracing::warn!(repo = %format!("{}/{}", summary.owner, summary.repo), error, "the repository's brain page was not written; the next run writes it");
            }
            Ok(())
        }
        Err(error) => {
            let error = page::one_line(&settings.scrub(&error.to_string()), page::ERROR_CHARS);
            update!(summary {
                error: Some(error.clone())
            })
            .await?;
            Err(laravel::Error::msg(error))
        }
    }
}

/// Every value to remove from the summary of this Box, as the text may hold it: what the Box was
/// given at its Launches, and what the repository's secrets hold now. The first are there because
/// a secret replaced or removed after a Launch is still in the Box's transcripts; the second
/// because a Box may have been launched before the Kitchen kept what it gave.
///
/// Each line of a value by itself, as the launch log hides it, and as a JSON string spells it,
/// which is how a raw transcript line holds it. Longest first, because a value may hold a shorter
/// one. The errors name no value.
async fn given_values(summary: &Summary) -> laravel::Result<Vec<String>> {
    let unreadable = |what: &str, error: laravel::Error| {
        laravel::Error::msg(format!("{what} could not be read, so nothing was sent: {error}"))
    };
    let repository = format!("{}/{}", summary.owner, summary.repo).parse()?;
    let given = given_secrets::of_archive(summary.archive_id)
        .await
        .map_err(|error| unreadable("what the Box was given", error))?;
    let stored = repository_secrets::stored(&repository)
        .await
        .map_err(|error| unreadable("the repository's secrets", error))?;

    let mut values = Vec::new();
    let texts = given.into_iter().map(|value| (value, 1)).chain(
        stored
            .into_iter()
            .map(|secret| (secret.value.into_inner(), repository_secrets::MIN_LINE_CHARS)),
    );
    for (text, shortest) in texts {
        for line in text.lines().map(str::trim) {
            if line.len() < shortest {
                continue;
            }
            let spelled = serde_json::to_string(line)?;
            values.push(spelled[1..spelled.len() - 1].to_owned());
            values.push(line.to_owned());
        }
    }
    values.sort_by_key(|value| std::cmp::Reverse(value.len()));
    values.dedup();

    Ok(values)
}

/// The last attempt failed: the page is given up, and the archive says so.
pub async fn give_up(summary: &Summary) -> laravel::Result<()> {
    let Some(mut summary) = Summary::find(summary.id).await? else {
        return Ok(());
    };
    if summary.state == SummaryState::Pending {
        let error = summary
            .error
            .clone()
            .unwrap_or_else(|| "the last attempt ran out of time".to_owned());
        update!(summary {
            state: SummaryState::Failed,
            error: Some(error),
        })
        .await?;
        tracing::warn!(summary = summary.id, "brain page given up");
        given_secrets::forget_archive(summary.archive_id).await?;
    }

    Ok(())
}

/// The slug of the summary's page, decided at its first attempt and kept from then on, so a later
/// attempt replaces what an earlier one may have written. A Box's name is used again, so the
/// first summary of a name and day takes `page::run_slug` and each later one the next free of
/// `-2`, `-3`. The table's unique index refuses a slug two summaries would take at once: that
/// attempt fails, and the next one finds the slug taken.
async fn slug_of(summary: &mut Summary) -> laravel::Result<String> {
    if let Some(slug) = &summary.slug {
        return Ok(slug.clone());
    }
    let first = page::run_slug(summary);
    let mut slug = first.clone();
    let mut nth = 1;
    while Summary::query()
        .filter(Summary::slug.eq(slug.as_str()))
        .exists()
        .await?
    {
        nth += 1;
        slug = format!("{first}-{nth}");
    }
    update!(summary {
        slug: Some(slug.clone())
    })
    .await?;

    Ok(slug)
}

/// Writes the Box's page and answers its slug.
async fn write(settings: &Settings, summary: &mut Summary) -> laravel::Result<String> {
    let slug = slug_of(summary).await?;
    let archive = Archive::find(summary.archive_id)
        .await?
        .ok_or_else(|| laravel::Error::msg("the archive is gone"))?;
    let mut worked = Vec::new();
    for session in archives::sessions(&archive).await? {
        // Scrubbed before the digest clips anything, so a cut cannot leave half a secret.
        let entries: Vec<Entry> = archives::transcript_through(&archive, &session, |line| settings.scrub(line))
            .await?
            .into_iter()
            .map(|entry| Entry {
                text: settings.scrub(&entry.text),
                name: settings.scrub(&entry.name),
                ..entry
            })
            .collect();
        if entries
            .iter()
            .any(|entry| matches!(entry.kind, EntryKind::Prompt | EntryKind::Reply))
        {
            worked.push((session, entries));
        }
    }

    let body = if worked.is_empty() {
        page::NO_SESSION.to_owned()
    } else {
        let prompt = page::prompt(summary, &page::digest(worked, page::DIGEST_LIMIT))?;
        settings.scrub(&model::ask(settings, &prompt).await?)
    };
    let content = page::page(summary, &archive, &body)?;
    mcp::put_page(settings, &slug, &content).await?;

    Ok(slug)
}

async fn write_rollup(settings: &Settings, summary: &Summary) -> laravel::Result<()> {
    let runs = Summary::query()
        .filter(
            Summary::owner.eq(summary.owner.as_str())
                & Summary::repo.eq(summary.repo.as_str())
                & Summary::state.eq(SummaryState::Written),
        )
        .order_by(Summary::deleted_at.desc())
        .get()
        .await?;
    let (slug, content) = page::rollup(&summary.owner, &summary.repo, &runs)?;
    mcp::put_page(settings, &slug, &content).await
}
