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
    /// When a view that lists others' Boxes or archives last wrote the number it found
    /// ([`listed`]). A count that began before it is not stored.
    #[serde(default)]
    pub listed_at: Option<Timestamp>,
}

/// A number a view found, listing every row with live answers.
#[derive(Debug, Clone, Copy)]
pub enum Listed {
    /// Others' Boxes, as the Others view lists them.
    Boxes(usize),
    /// Others' archives, as the Deleted view lists them.
    Deleted(usize),
}

/// What a page knows of the numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Others {
    /// No GitHub token at hand: nothing of others is counted.
    NoToken,
    /// No count younger than five minutes: one runs behind the page.
    NotKnown,
    /// Nobody else launched anything: every number is zero, and no count ages.
    Nobody,
    Known(OthersCounts),
}

/// The person's numbers, from the cache alone. With a token at hand a count runs behind the page
/// when the stored one is missing or older than [`FRESH_SECONDS`]. With nothing of others to
/// count, it is [`Others::Nobody`] and GitHub is never asked.
pub async fn of(source: GitHubSource<'_>, user: &User) -> laravel::Result<Others> {
    match source.token(user).await {
        Ok(token) => with(Some(token), user).await,
        Err(error) if error.is::<GitHubTokenNeeded>() => Ok(Others::NoToken),
        Err(error) => Err(error),
    }
}

/// [`of`] with the token at hand, if any: the Dashboard's stream holds its session's (#567).
pub async fn with(token: Option<Token>, user: &User) -> laravel::Result<Others> {
    let Some(token) = token else {
        return Ok(Others::NoToken);
    };
    if !anything_of_others(user).await? {
        return Ok(Others::Nobody);
    }
    let stored = stored(user).await?;
    let age = stored.map(|stored| now().duration_since(stored.at).as_secs());
    if age.is_none_or(|age| age >= FRESH_SECONDS) {
        count_behind(token, user.clone())?;
    }

    Ok(match (stored, age) {
        (Some(stored), Some(age)) if age < USABLE_SECONDS => Others::Known(stored),
        _ => Others::NotKnown,
    })
}

/// The person's numbers as stored, without counting behind them: for each frame of the
/// Dashboard's stream, which counts behind at its rechecks (#567) and so applies the five-minute
/// bound by the time of each frame.
pub async fn kept(user: &User) -> laravel::Result<Others> {
    if let Some(stored) = stored(user).await?
        && now().duration_since(stored.at).as_secs() < USABLE_SECONDS
    {
        return Ok(Others::Known(stored));
    }
    if !anything_of_others(user).await? {
        return Ok(Others::Nobody);
    }

    Ok(Others::NotKnown)
}

/// The stored numbers with the views' live ones over them. Applied on every read, so a count that
/// began before a view found its number, and was stored after it, never shows its own.
async fn stored(user: &User) -> laravel::Result<Option<OthersCounts>> {
    let store = cache::store(STORE)?;
    let live: Found = store.get(&listed_key(user)).await.unwrap_or(None).unwrap_or_default();
    Ok(store
        .get::<OthersCounts>(&key(user))
        .await
        .unwrap_or(None)
        .map(|stored| live.over(stored)))
}

fn key(user: &User) -> String {
    format!("others-counts:{}", user.id)
}

/// The numbers views last found with live answers, each with when. They are kept apart from the
/// stored numbers, so they are written even before any count is stored, and a count that began
/// before one stores that view's number instead of its own.
fn listed_key(user: &User) -> String {
    format!("{}:listed", key(user))
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
struct Found {
    boxes: Option<(usize, Timestamp)>,
    deleted: Option<(usize, Timestamp)>,
}

impl Found {
    /// The count's numbers, with each number a view found after the count began in its place.
    fn over(self, mut counts: OthersCounts) -> OthersCounts {
        if let Some((boxes, at)) = self.boxes.filter(|(_, at)| *at > counts.at) {
            counts.boxes = boxes;
            counts.listed_at = counts.listed_at.max(Some(at));
        }
        if let Some((deleted, at)) = self.deleted.filter(|(_, at)| *at > counts.at) {
            counts.deleted = deleted;
            counts.listed_at = counts.listed_at.max(Some(at));
        }
        counts
    }
}

/// Keeps a number a view just found with live answers, with when. Every read of the stored numbers
/// takes it over a count that began before it, so a count stored before or after it, which may be
/// higher, is not shown again. The numbers keep the time their count began, since the others are as
/// old as that.
pub async fn listed(user: &User, found: Listed) -> laravel::Result<()> {
    let store = cache::store(STORE)?;
    let mut live: Found = store.get(&listed_key(user)).await.unwrap_or(None).unwrap_or_default();
    match found {
        Listed::Boxes(boxes) => live.boxes = Some((boxes, now())),
        Listed::Deleted(deleted) => live.deleted = Some((deleted, now())),
    }
    store.put(&listed_key(user), live, USABLE_SECONDS.seconds()).await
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
/// repository: then the stored numbers stay as they were. A number a view found after the count
/// began is taken over the count's own when read. One count per person runs at a time, across the Kitchen's processes, and its
/// numbers are stored only within its deadline and while it still holds the lock.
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
        listed_at: None,
    }))
}

fn now() -> Timestamp {
    Timestamp::from(laravel::now())
}

#[cfg(test)]
mod tests {
    use laravel::time::Timestamp;

    use super::{Found, OthersCounts};

    fn at(second: i64) -> Timestamp {
        Timestamp::from_second(second).unwrap()
    }

    fn counted_at(second: i64) -> OthersCounts {
        OthersCounts {
            boxes: 3,
            deleted: 2,
            running: 1,
            at: at(second),
            listed_at: None,
        }
    }

    #[test]
    fn a_number_a_view_found_after_the_count_began_wins() {
        let found = Found {
            boxes: Some((0, at(110))),
            deleted: Some((5, at(90))),
        };

        let counts = found.over(counted_at(100));

        assert_eq!((counts.boxes, counts.deleted, counts.running), (0, 2, 1));
        assert_eq!(counts.listed_at, Some(at(110)));
    }

    #[test]
    fn without_a_view_the_count_stands() {
        assert_eq!(Found::default().over(counted_at(100)), counted_at(100));
    }
}
