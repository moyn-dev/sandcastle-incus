//! How many of other people's Boxes, deleted Boxes' archives and unfinished jobs a person sees,
//! for counts on every page that wait for no GitHub (#567). The numbers are counted behind the
//! page with the person's token, every row asked live as a list asks it, and stored whole per
//! person with the time they were counted. A Box or job made after the person lost access to its
//! repository is therefore in no number they see: only a count made after it was made could hold
//! it, and that count asks GitHub again. Their own Boxes, archives and jobs are counted live,
//! with no GitHub.

use laravel::auth::social::Token;
use laravel::cache;
use laravel::task;
use laravel::time::{Timestamp, ToSpan};
use serde::{Deserialize, Serialize};

use crate::actions::archives;
use crate::actions::github::{GitHubSource, GitHubTokenNeeded};
use crate::actions::job_list;
use crate::actions::visibility::Viewer;
use crate::models::{Archive, BoxRecord, Job, JobState, User};

const STORE: &str = "database";
/// Numbers older than this are counted again behind the page.
const FRESH_SECONDS: i64 = 30;
/// Numbers older than this are not shown: the web terminal's `GITHUB_TOLERANCE`, as far behind
/// GitHub as the Kitchen lets anything be.
const USABLE_SECONDS: i64 = 5 * 60;
/// How long one count may take.
const DEADLINE_SECONDS: i64 = 60;
/// Longer than the deadline, so the lock never ends while its count runs.
const LEASE_SECONDS: i64 = 120;

/// What the person sees of what other people launched, as one count gave it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct OthersCounts {
    pub boxes: usize,
    pub deleted: usize,
    pub running: usize,
    /// When the count began.
    pub at: Timestamp,
}

/// What a page knows of the numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Others {
    /// No GitHub token at hand: nothing of others is counted.
    NoToken,
    /// No count younger than five minutes: one runs behind the page.
    NotKnown,
    Known(OthersCounts),
}

/// The person's numbers, from the cache alone. With a token at hand a count runs behind the page
/// when the stored one is missing or older than [`FRESH_SECONDS`]. With nothing of others to
/// count, the numbers are zeros and GitHub is never asked.
pub async fn of(source: GitHubSource<'_>, user: &User) -> laravel::Result<Others> {
    let token = match source.token(user).await {
        Ok(token) => token,
        Err(error) if error.is::<GitHubTokenNeeded>() => return Ok(Others::NoToken),
        Err(error) => return Err(error),
    };
    if !anything_of_others(user).await? {
        return Ok(Others::Known(OthersCounts {
            boxes: 0,
            deleted: 0,
            running: 0,
            at: now(),
        }));
    }
    let stored: Option<OthersCounts> = cache::store(STORE)?.get(&key(user)).await.unwrap_or(None);
    let age = stored.map(|stored| now().duration_since(stored.at).as_secs());
    if age.is_none_or(|age| age >= FRESH_SECONDS) {
        count_behind(token, user.clone())?;
    }

    Ok(match (stored, age) {
        (Some(stored), Some(age)) if age < USABLE_SECONDS => Others::Known(stored),
        _ => Others::NotKnown,
    })
}

fn key(user: &User) -> String {
    format!("others-counts:{}", user.id)
}

async fn anything_of_others(user: &User) -> laravel::Result<bool> {
    Ok(BoxRecord::query()
        .filter(BoxRecord::user_id.ne(user.id))
        .exists()
        .await?
        || archives::any_of_others(user).await?
        || Job::query()
            .filter(Job::state.is_in(JobState::UNFINISHED) & Job::user_id.ne(user.id))
            .exists()
            .await?)
}

/// Counts in the background and stores the numbers, unless GitHub failed to answer for a
/// repository: then the stored numbers stay as they were. One count per person runs at a time,
/// across the Kitchen's processes, and its numbers are stored only within its deadline and while
/// it still holds the lock.
fn count_behind(token: Token, user: User) -> laravel::Result<()> {
    task::background(async move {
        let lock = cache::store(STORE)?.lock(&format!("{}:counting", key(&user)), LEASE_SECONDS.seconds());
        lock.get(|| async {
            let counted = task::timeout(DEADLINE_SECONDS.seconds(), async {
                // Boxed: it is built on the request's stack, and counting every Box makes it large.
                let Some(counts) = Box::pin(counted(token, &user)).await? else {
                    tracing::info!(
                        user = user.id,
                        "GitHub did not answer, so others' Boxes were not counted"
                    );
                    return Ok(());
                };
                if lock.refresh().await? {
                    cache::store(STORE)?
                        .put(&key(&user), &counts, USABLE_SECONDS.seconds())
                        .await?;
                }
                Ok(())
            });
            if let Err(error) = counted.await.and_then(|counted| counted) {
                tracing::info!(user = user.id, %error, "others' Boxes were not counted");
            }
            Ok(())
        })
        .await?;
        Ok(())
    })
}

async fn counted(token: Token, user: &User) -> laravel::Result<Option<OthersCounts>> {
    let at = now();
    // Every Box, archive and job is read before GitHub is asked about any, so one made while the
    // count runs is not counted with an answer GitHub gave before it was made.
    let records = BoxRecord::query().filter(BoxRecord::user_id.ne(user.id)).get().await?;
    let archives: Vec<Archive> = archives::deleted()
        .await?
        .into_iter()
        .filter(|archive| archive.user_id != user.id)
        .collect();
    let jobs = job_list::others_unfinished(user).await?;

    let mut viewer = Viewer::with_token(token, user);
    let mut boxes = 0;
    for record in records {
        boxes += usize::from(
            viewer
                .lists(record.user_id, record.audience(), &record.target()?.repository)
                .await?
                .can_see(),
        );
    }
    let mut deleted = 0;
    for archive in archives {
        // An archive whose repository is no name any more is shown to its launcher alone.
        if let Ok(repository) = archive.repository() {
            deleted += usize::from(
                viewer
                    .lists(archive.user_id, archive.audience(), &repository)
                    .await?
                    .can_see(),
            );
        }
    }
    let mut running = 0;
    for job in jobs {
        running += usize::from(
            viewer
                .lists(job.user_id, job.audience(), &job.repository()?)
                .await?
                .can_see(),
        );
    }
    if viewer.github_error().is_some() {
        return Ok(None);
    }

    Ok(Some(OthersCounts {
        boxes,
        deleted,
        running,
        at,
    }))
}

fn now() -> Timestamp {
    Timestamp::from(laravel::now())
}
