//! The Link preview a person edits before a Launch (ADR-0008, decision 18). A draft is its
//! person's alone: every function takes the person and finds only their rows.

use laravel::auth::social::Token;
use laravel::model::{create, update};
use laravel::prelude::*;
use laravel::task;
use laravel::time::Timestamp;

use super::budget::Caller;
use super::material::{self, Content, Unread};
use super::prompt::{self, Action};
use super::repositories;
use super::source::{self, Link, NotALink};
use super::summary;
use super::web;
use super::x::{self, XRefused};
use crate::models::{LinkDraft, LinkSummaryState, Repositories, StoredContent, User};

/// A person keeps at most this many drafts; a new one removes the oldest.
pub const KEPT: usize = 50;
/// A draft untouched this long is removed by the daily sweep.
pub const KEPT_DAYS: i64 = 7;
/// The longest prompt a person may write.
pub const MAX_PROMPT: usize = 20_000;

/// Why no preview was made, a sentence for the page.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Refused {
    #[error(transparent)]
    NotALink(#[from] NotALink),
    #[error(transparent)]
    X(#[from] XRefused),
    /// The person's own day of article previews is used up.
    #[error("{0}")]
    TooMany(&'static str),
}

/// The person's preview of the post or article `text` links to: X's post and thread or the page
/// now, the summary behind the page (`summary_state` is `pending` until it is written). A link the
/// person previewed before keeps its draft, and the prompt they edited. A page that could not be
/// read leaves a draft with the link alone, and never replaces what a draft already holds.
pub async fn preview(user: &User, token: Token, text: &str) -> laravel::Result<Result<LinkDraft, Refused>> {
    let link = match source::link(text) {
        Ok(link) => link,
        Err(not) => return Ok(Err(not.into())),
    };
    let url = canonical(&link);
    let (source, content) = match link {
        Link::X(id) => {
            let caller = Caller {
                user_id: user.id,
                box_id: None,
            };
            match x::thread(caller, id).await? {
                Ok(thread) => ("x", Content::Thread(thread)),
                Err(refused) => return Ok(Err(refused.into())),
            }
        }
        Link::Web(url) => match web::page(user.id, &url).await? {
            Ok(content) => ("web", content),
            Err(over) => return Ok(Err(Refused::TooMany(over))),
        },
    };
    let (state, note) = match &content {
        Content::Unread(Unread { unread }) => (LinkSummaryState::None, Some(unread.clone())),
        _ => (LinkSummaryState::Pending, None),
    };

    let draft = match find_by_url(user, &url).await? {
        Some(draft) if state == LinkSummaryState::None && !matches!(draft.thread.0, Content::Unread(_)) => {
            return Ok(Ok(draft));
        }
        Some(draft) => {
            update!(LinkDraft::query().filter(LinkDraft::id.eq(draft.id)) {
                thread: StoredContent(content),
                summary_state: state,
                summary_note: note,
            })
            .await?;
            find(user, draft.id)
                .await?
                .ok_or_else(|| laravel::Error::msg("the draft went away"))?
        }
        None => {
            let action = Action::default();
            let created = create!(LinkDraft {
                user_id: user.id,
                url: &url,
                source: source,
                thread: StoredContent(content),
                summary_state: state,
                summary_note: note,
                title: None::<String>,
                summary: None::<String>,
                repositories: Repositories::default(),
                action: action,
                prompt: prompt::proposed(action, &url, &[]),
                edited: false,
            })
            .await;
            match created {
                Ok(draft) => {
                    keep_newest(user).await?;
                    draft
                }
                // A second request for the same link (a double click) made it first.
                Err(error) => find_by_url(user, &url).await?.ok_or(error)?,
            }
        }
    };
    if state != LinkSummaryState::Pending {
        return Ok(Ok(draft));
    }

    let (user_id, draft_id) = (user.id, draft.id);
    task::background(async move {
        if let Err(error) = summarize(user_id, draft_id, &token).await {
            tracing::warn!(%error, draft = draft_id, "a link preview's summary failed");
            give_up(draft_id).await?;
        }
        Ok(())
    })?;

    Ok(Ok(draft))
}

/// Writes the draft's summary and confirmed repositories, and the prompt again unless the person
/// edited it. Runs behind the page; a failed or slow summary still leaves the post and the prompt.
pub async fn summarize(user_id: u64, draft_id: u64, token: &Token) -> laravel::Result<()> {
    let Some(draft) = LinkDraft::first_where(LinkDraft::id.eq(draft_id) & LinkDraft::user_id.eq(user_id)).await? else {
        return Ok(());
    };
    let content = &draft.thread.0;
    let at = Timestamp::from(laravel::now()).to_string();
    let framed = material::frame(&draft.url, &at, &material::of_content(content));
    let kind = match content {
        Content::Thread(_) => "an X post and its thread",
        Content::Page(_) | Content::Unread(_) => "a web article",
    };

    let summary = summary::of(kind, &framed).await;
    let mut names = repositories::linked_in(content);
    if let Ok(summary) = &summary {
        names.extend(summary.repositories.iter().cloned());
    }
    let confirmed = repositories::confirmed(token, &names).await?;

    write(draft.id, summary, &confirmed).await
}

/// Writes what [`summarize`] found: the summary, the repositories and, for the action the draft
/// has now, the prompt unless the person edited it; `summary_state` last.
pub async fn write(
    draft_id: u64,
    summary: Result<summary::Summary, summary::NoSummary>,
    confirmed: &[String],
) -> laravel::Result<()> {
    let (state, note, title, text) = match summary {
        Ok(summary) => (LinkSummaryState::Done, None, Some(summary.title), Some(summary.summary)),
        Err(none) => (LinkSummaryState::None, Some(none.to_string()), None, None),
    };
    update!(LinkDraft::query().filter(LinkDraft::id.eq(draft_id)) {
        summary_note: note,
        title: title,
        summary: text,
        repositories: Repositories(confirmed.to_vec()),
    })
    .await?;
    // The person's own words win: only a prompt the Kitchen wrote is written again, for the action
    // the draft has now (the person may have picked another while the summary ran). An action
    // picked after this read takes them in `change`.
    if let Some(now) = LinkDraft::first_where(LinkDraft::id.eq(draft_id)).await? {
        update!(LinkDraft::query().filter(
            LinkDraft::id.eq(draft_id) & LinkDraft::edited.eq(false) & LinkDraft::action.eq(now.action)
        ) {
            prompt: prompt::proposed(now.action, &now.url, confirmed),
        })
        .await?;
    }
    // Last, so a page that stops polling at this state already has the prompt.
    update!(LinkDraft::query().filter(LinkDraft::id.eq(draft_id)) { summary_state: state }).await?;

    Ok(())
}

/// A summary that failed or was cut off by a restart: the page stops waiting and keeps the post
/// and the prompt.
pub async fn give_up(draft_id: u64) -> laravel::Result<()> {
    update!(LinkDraft::query().filter(LinkDraft::id.eq(draft_id) & LinkDraft::summary_state.eq(LinkSummaryState::Pending)) {
        summary_state: LinkSummaryState::None,
        summary_note: Some(GAVE_UP.to_owned()),
    })
    .await?;

    Ok(())
}

const GAVE_UP: &str = "The summary failed.";

/// A draft whose summary has been pending this long was cut off (a restart) and is given up.
pub const PENDING_FOR_MINUTES: i64 = 2;

/// What the person changes on the page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// Their own prompt.
    Prompt(String),
    /// Another action: the Kitchen writes its prompt, in place of an edited one too. The page asks
    /// the person before it sends this over an edited prompt.
    Action(Action),
}

/// Applies `change` to the person's draft. `None` when the draft is not theirs.
pub async fn change(user: &User, id: u64, change: Change) -> laravel::Result<Option<LinkDraft>> {
    let Some(draft) = find(user, id).await? else {
        return Ok(None);
    };
    match change {
        Change::Prompt(text) => {
            update!(LinkDraft::query().filter(LinkDraft::id.eq(draft.id)) {
                prompt: text,
                edited: true,
            })
            .await?;
        }
        Change::Action(action) => {
            update!(LinkDraft::query().filter(LinkDraft::id.eq(draft.id)) {
                action: action,
                prompt: prompt::proposed(action, &draft.url, &draft.repositories.0),
                edited: false,
            })
            .await?;
            // A summary may have written the repositories since the read: the prompt follows them.
            if let Some(now) = find(user, id).await?
                && now.repositories != draft.repositories
            {
                update!(LinkDraft::query().filter(
                    LinkDraft::id.eq(id) & LinkDraft::action.eq(action) & LinkDraft::edited.eq(false)
                ) {
                    prompt: prompt::proposed(action, &now.url, &now.repositories.0),
                })
                .await?;
            }
        }
    }

    find(user, id).await
}

/// The person's draft, or `None` for any other's. A summary pending for longer than
/// [`PENDING_FOR_MINUTES`] is given up first.
pub async fn find(user: &User, id: u64) -> laravel::Result<Option<LinkDraft>> {
    let draft = LinkDraft::first_where(LinkDraft::id.eq(id) & LinkDraft::user_id.eq(user.id)).await?;
    match draft {
        Some(draft)
            if draft.summary_state == LinkSummaryState::Pending
                && draft.updated_at < Timestamp::from(laravel::now()) - PENDING_FOR_MINUTES.minutes() =>
        {
            give_up(draft.id).await?;
            LinkDraft::first_where(LinkDraft::id.eq(id)).await
        }
        other => Ok(other),
    }
}

/// The URL a draft of `link` is kept under.
fn canonical(link: &Link) -> String {
    match link {
        Link::X(id) => id.url(),
        Link::Web(url) => url.to_string(),
    }
}

/// The canonical URL of the link `text` names, and the person's draft of it, without reading the
/// link again: `None` when they have not previewed it.
pub async fn of_link(user: &User, text: &str) -> laravel::Result<Result<(String, Option<LinkDraft>), NotALink>> {
    let link = match source::link(text) {
        Ok(link) => link,
        Err(not) => return Ok(Err(not)),
    };
    let url = canonical(&link);
    let draft = match find_by_url(user, &url).await? {
        Some(draft) => find(user, draft.id).await?,
        None => None,
    };

    Ok(Ok((url, draft)))
}

/// The person's draft once its summary is written, or as it is when `within` has passed.
pub async fn settled(user: &User, id: u64, within: std::time::Duration) -> laravel::Result<Option<LinkDraft>> {
    let until = std::time::Instant::now() + within;
    loop {
        let draft = find(user, id).await?;
        match &draft {
            Some(draft) if draft.summary_state == LinkSummaryState::Pending && std::time::Instant::now() < until => {
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            }
            _ => return Ok(draft),
        }
    }
}

async fn find_by_url(user: &User, url: &str) -> laravel::Result<Option<LinkDraft>> {
    LinkDraft::first_where(LinkDraft::url.eq(url) & LinkDraft::user_id.eq(user.id)).await
}

/// The person's drafts, newest first.
pub async fn of(user: &User) -> laravel::Result<Vec<LinkDraft>> {
    LinkDraft::query()
        .filter(LinkDraft::user_id.eq(user.id))
        .order_by(LinkDraft::updated_at.desc())
        .order_by(LinkDraft::id.desc())
        .get()
        .await
}

/// Removes the person's draft. `false` when it is not theirs.
pub async fn remove(user: &User, id: u64) -> laravel::Result<bool> {
    let removed = LinkDraft::query()
        .filter(LinkDraft::id.eq(id) & LinkDraft::user_id.eq(user.id))
        .delete()
        .await?;

    Ok(removed == 1)
}

/// Every draft of the person goes: a cut-off.
pub async fn forget(user_id: u64) -> laravel::Result<()> {
    LinkDraft::query()
        .filter(LinkDraft::user_id.eq(user_id))
        .delete()
        .await?;

    Ok(())
}

/// Removes every draft untouched for [`KEPT_DAYS`]. Daily, from the scheduler.
pub async fn sweep() -> laravel::Result<u64> {
    let before = Timestamp::from(laravel::now()) - (24 * KEPT_DAYS).hours();

    LinkDraft::query()
        .filter(LinkDraft::updated_at.lt(before))
        .delete()
        .await
}

async fn keep_newest(user: &User) -> laravel::Result<()> {
    let drafts = of(user).await?;
    for old in drafts.iter().skip(KEPT) {
        LinkDraft::query().filter(LinkDraft::id.eq(old.id)).delete().await?;
    }

    Ok(())
}
