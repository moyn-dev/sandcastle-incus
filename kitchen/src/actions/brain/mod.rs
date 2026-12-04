//! A deleted Box's page in the brain: what the agent did, written by a model from the Claude Code
//! sessions in the Box's archive, and a page per repository that lists the runs of its Boxes.
//!
//! Off when the brain or the model is not configured: then no `Summary` is made, no job is
//! queued, and no page shows a trace of it.

mod mcp;
mod model;
mod page;
mod redact;

use laravel::model::{create, update};
use serde_json::{Value, json};

pub use self::redact::redact;
use crate::actions::archives;
use crate::actions::transcript::EntryKind;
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
        secrets
    }

    /// `text` without the Kitchen's own secrets and without token shapes.
    fn scrub(&self, text: &str) -> String {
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

/// Queues the page of a deleted Box's archive, when the brain is configured. A second call for
/// the same archive queues nothing. A failure is logged, never returned: the Box is deleted
/// whatever becomes of its page.
pub async fn queue(archive: &Archive) {
    if settings().is_none() {
        return;
    }
    if let Err(error) = queue_once(archive).await {
        tracing::warn!(archive = archive.id, %error, "the brain page was not queued");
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
    let Some(settings) = settings() else {
        return Ok(());
    };

    match write(&settings, &summary).await {
        Ok(slug) => {
            update!(summary {
                state: SummaryState::Written,
                slug: Some(slug.clone()),
                error: None::<String>,
                tries: number,
            })
            .await?;
            tracing::info!(summary = summary.id, slug, "brain page written");
            if let Err(error) = write_rollup(&settings, &summary).await {
                let error = settings.scrub(&error.to_string());
                tracing::warn!(repo = %format!("{}/{}", summary.owner, summary.repo), error, "the repository's brain page was not written; the next run writes it");
            }
            Ok(())
        }
        Err(error) => {
            let error = page::one_line(&settings.scrub(&error.to_string()), page::ERROR_CHARS);
            update!(summary {
                error: Some(error.clone()),
                tries: number,
            })
            .await?;
            Err(laravel::Error::msg(error))
        }
    }
}

/// The last attempt failed: the page is given up, and the archive says so.
pub async fn give_up(summary: &Summary) -> laravel::Result<()> {
    let Some(mut summary) = Summary::find(summary.id).await? else {
        return Ok(());
    };
    if summary.state == SummaryState::Pending {
        update!(summary {
            state: SummaryState::Failed
        })
        .await?;
        tracing::warn!(summary = summary.id, "brain page given up");
    }

    Ok(())
}

/// Writes the Box's page and answers its slug. The same archive gives the same slug, so a second
/// attempt replaces what a first one may have written.
async fn write(settings: &Settings, summary: &Summary) -> laravel::Result<String> {
    let archive = Archive::find(summary.archive_id)
        .await?
        .ok_or_else(|| laravel::Error::msg("the archive is gone"))?;
    let mut sessions = Vec::new();
    for session in archives::sessions(&archive).await? {
        let entries = archives::transcript(&archive, &session).await?;
        sessions.push((session, entries));
    }
    let worked = sessions.iter().any(|(_, entries)| {
        entries
            .iter()
            .any(|entry| matches!(entry.kind, EntryKind::Prompt | EntryKind::Reply))
    });

    let body = if worked {
        let digest = page::digest(sessions, page::DIGEST_LIMIT);
        let prompt = page::prompt(summary, &settings.scrub(&digest))?;
        model::ask(settings, &prompt).await?
    } else {
        page::NO_SESSION.to_owned()
    };
    let (slug, content) = page::page(summary, &archive, &body)?;
    mcp::put_page(settings, &slug, &settings.scrub(&content)).await?;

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
    mcp::put_page(settings, &slug, &settings.scrub(&content)).await
}
