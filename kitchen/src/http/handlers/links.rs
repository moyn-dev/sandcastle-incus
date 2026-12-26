//! The Link preview (#613, ADR-0008): a person pastes the link of an X post or an article, reads
//! it, its
//! summary and the proposed prompt, and edits the prompt. Every draft is its person's alone;
//! another person's id is a `404`.

use laravel::auth::Authenticated;
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;
use serde_json::{Value, json};

use crate::actions::github;
use crate::actions::launch;
use crate::actions::links::drafts::{self, Change, MAX_PROMPT};
use crate::actions::links::material::{Content, Unread};
use crate::actions::links::prompt::Action;
use crate::actions::links::x::Thread;
use crate::actions::links::{self, XSource};
use crate::models::{LinkDraft, User};

#[laravel::input]
#[validate(authenticated)]
pub struct Pasted {
    url: Option<String>,
}

#[laravel::input]
#[validate(authenticated)]
pub struct Edited {
    #[serde(default)]
    prompt: Option<String>,
    #[serde(default)]
    action: Option<Action>,
}

/// The field and the person's drafts.
pub async fn index(Authenticated(user): Authenticated<User>) -> laravel::Result<Page> {
    let drafts: Vec<Value> = drafts::of(&user).await?.iter().map(listed).collect();

    Ok(inertia::render(
        "Links/Index",
        props! {
            drafts => drafts,
            x_ready => links::x_source().await? != XSource::None,
        },
    ))
}

pub async fn store(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Valid(form): Valid<Pasted>,
) -> laravel::Result<Response> {
    let token = github::token(&session, &user)?;
    match drafts::preview(&user, token, form.url.as_deref().unwrap_or_default()).await? {
        Ok(draft) => Ok(Redirect::to(format!("/links/{}", draft.id)).into_response()),
        Err(refused) => Ok(Redirect::to("/links")
            .with("status", refused.to_string())
            .into_response()),
    }
}

pub async fn show(Authenticated(user): Authenticated<User>, Params(id): Params<u64>) -> laravel::Result<Page> {
    let draft = drafts::find(&user, id).await?.ok_or_else(|| laravel::abort(404))?;

    Ok(inertia::render(
        "Links/Show",
        props! {
            draft => shown(&draft),
            actions => Action::ALL.iter().map(|a| json!({ "value": a, "label": a.label() })).collect::<Vec<_>>(),
            max_prompt => MAX_PROMPT,
        },
    ))
}

pub async fn update(
    Authenticated(user): Authenticated<User>,
    Params(id): Params<u64>,
    Valid(form): Valid<Edited>,
) -> laravel::Result<Redirect> {
    let change = match (form.action, form.prompt) {
        (Some(action), _) => Change::Action(action),
        (None, Some(prompt)) if prompt.trim().is_empty() => {
            return Err(laravel::abort_with(422, "Write a prompt, or pick an action."));
        }
        (None, Some(prompt)) if prompt.chars().count() > MAX_PROMPT => {
            return Err(laravel::abort_with(422, "The prompt is too long."));
        }
        (None, Some(prompt)) => Change::Prompt(prompt),
        (None, None) => return Err(laravel::abort_with(422, "Write a prompt, or pick an action.")),
    };
    drafts::change(&user, id, change)
        .await?
        .ok_or_else(|| laravel::abort(404))?;

    Ok(Redirect::to(format!("/links/{id}")))
}

/// Launches the Box of the person's draft and shows the launch's job page. A refusal stays on
/// the draft, with its sentence.
pub async fn launch(Authenticated(user): Authenticated<User>, Params(id): Params<u64>) -> laravel::Result<Redirect> {
    let draft = drafts::find(&user, id).await?.ok_or_else(|| laravel::abort(404))?;

    Ok(match launch::start_link(&user, &draft).await? {
        Ok(launched) => Redirect::to(format!("/jobs/{}", launched.job.id)),
        Err(refused) => Redirect::to(format!("/links/{id}")).with("status", refused.to_string()),
    })
}

pub async fn destroy(Authenticated(user): Authenticated<User>, Params(id): Params<u64>) -> laravel::Result<Redirect> {
    if !drafts::remove(&user, id).await? {
        return Err(laravel::abort(404));
    }

    Ok(Redirect::to("/links"))
}

/// How much of an article the page shows: the Box gets all that was read.
const SHOWN_TEXT: usize = 5_000;

fn listed(draft: &LinkDraft) -> Value {
    json!({
        "id": draft.id,
        "url": draft.url,
        "title": draft.title,
        "updated_at": draft.updated_at,
    })
}

/// The thread with the start of each post's X Article, as of an article's page.
fn shown_thread(thread: &Thread) -> Value {
    let mut shown = json!(thread);
    for (post, given) in shown["posts"].as_array_mut().into_iter().flatten().zip(&thread.posts) {
        if let Some(article) = &given.article {
            let start = &article.text[..article.text.floor_char_boundary(SHOWN_TEXT)];
            post["article"] = json!({
                "title": article.title,
                "text": start,
                "preview": article.preview,
                "cut": start.len() < article.text.len(),
            });
        }
    }

    shown
}

/// The draft as the page shows it. The post, title and summary are a stranger's or a model's
/// text: the page renders them as text, and links only when `http(s)`.
fn shown(draft: &LinkDraft) -> Value {
    let (thread, page) = match &draft.thread.0 {
        Content::Thread(thread) => (shown_thread(thread), Value::Null),
        Content::Page(page) => {
            let start = &page.text[..page.text.floor_char_boundary(SHOWN_TEXT)];
            let cut = page.cut || start.len() < page.text.len();
            (Value::Null, json!({ "title": page.title, "text": start, "cut": cut }))
        }
        Content::Unread(Unread { .. }) => (Value::Null, Value::Null),
    };

    json!({
        "id": draft.id,
        "url": draft.url,
        "source": draft.source,
        "thread": thread,
        "page": page,
        "summary_state": draft.summary_state,
        "summary_note": draft.summary_note,
        "title": draft.title,
        "summary": draft.summary,
        "repositories": draft.repositories.0,
        "action": draft.action,
        "prompt": draft.prompt,
        "edited": draft.edited,
    })
}
