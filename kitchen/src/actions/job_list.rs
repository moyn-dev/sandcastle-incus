//! The rows of the job list, for the page and for `sc kitchen job list` (#302): both render the
//! same [`JobList`].

use laravel::time::Timestamp;
use serde::Serialize;

use crate::actions::github::GitHubSource;
use crate::actions::others_counts::{self, Others};
use crate::actions::visibility::Viewer;
use crate::models::{Job, JobKind, JobState, User};

/// How many of the newest jobs the list looks at.
const NEWEST: u64 = 500;

/// One job as the list shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct JobRow {
    pub id: u64,
    pub kind: JobKind,
    pub state: JobState,
    pub machine: String,
    /// `owner/repo`.
    pub repository: String,
    /// The login of the person who started the job.
    pub login: Option<String>,
    pub started_at: Option<String>,
    /// How long the job ran, or has run so far.
    pub seconds: Option<i64>,
}

/// The jobs a person sees: running first, then the rest, each newest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct JobList {
    pub running: Vec<JobRow>,
    pub past: Vec<JobRow>,
    /// Set when GitHub failed to answer and rows of other people's jobs are left out.
    pub github_error: Option<&'static str>,
}

/// The jobs the person sees among the newest: their own, and those of repositories they can read.
pub async fn seen(source: GitHubSource<'_>, user: &User) -> laravel::Result<JobList> {
    let mut viewer = Viewer::new(source, user);
    let jobs = Job::query().order_by(Job::id.desc()).limit(NEWEST).get().await?;
    let mut seen = Vec::new();
    for job in jobs {
        if viewer
            .lists(job.user_id, job.audience(), &job.repository()?)
            .await?
            .can_see()
        {
            seen.push(job);
        }
    }
    let starter_ids: Vec<u64> = seen.iter().map(|job| job.user_id).collect();
    let starters = User::query().filter(User::id.is_in(starter_ids)).get().await?;

    let now = Timestamp::from(laravel::now()).as_second();
    let row = |job: Job| JobRow {
        login: starters
            .iter()
            .find(|user| user.id == job.user_id)
            .map(|user| user.login.clone()),
        started_at: job.started_at.map(|at| at.to_string()),
        seconds: job
            .started_at
            .map(|started| job.ended_at.map_or(now, |ended| ended.as_second()) - started.as_second()),
        repository: format!("{}/{}", job.owner, job.repo),
        id: job.id,
        kind: job.kind,
        state: job.state,
        machine: job.machine,
    };
    let (running, past): (Vec<Job>, Vec<Job>) = seen.into_iter().partition(|job| job.state.is_unfinished());

    Ok(JobList {
        running: running.into_iter().map(row).collect(),
        past: past.into_iter().map(row).collect(),
        github_error: viewer.github_error(),
    })
}

/// How many unfinished jobs the person sees: the length of [`JobList::running`]. It is on every
/// page, so it never sends the person through GitHub and waits for none. Their own are counted
/// live; others' are the number a count behind the page stored ([`others_counts`]), and while
/// none younger than five minutes is stored the count is `None`, never a guess. Without a token
/// it is the person's own alone.
pub async fn running(source: GitHubSource<'_>, user: &User) -> laravel::Result<Option<usize>> {
    let own = Job::query()
        .filter(Job::state.is_in(JobState::UNFINISHED) & Job::user_id.eq(user.id))
        .count()
        .await? as usize;

    Ok(match others_counts::of(source, user).await? {
        Others::NoToken => Some(own),
        Others::NotKnown => None,
        Others::Known(others) => Some(own + others.running),
    })
}

/// How many of other people's newest unfinished jobs the viewer sees, asked live. A GitHub that
/// fails to answer leaves jobs out, which [`Viewer::github_error`] says.
pub async fn others_running(viewer: &mut Viewer<'_>) -> laravel::Result<usize> {
    let jobs = Job::query()
        .filter(Job::state.is_in(JobState::UNFINISHED) & Job::user_id.ne(viewer.user.id))
        .order_by(Job::id.desc())
        .limit(NEWEST)
        .get()
        .await?;
    let mut count = 0;
    for job in jobs {
        if viewer
            .lists(job.user_id, job.audience(), &job.repository()?)
            .await?
            .can_see()
        {
            count += 1;
        }
    }

    Ok(count)
}
