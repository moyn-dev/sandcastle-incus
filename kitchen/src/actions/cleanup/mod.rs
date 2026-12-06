//! Cleanup: the Kitchen's care for Boxes nobody uses. A running Box idle for long enough is
//! stopped, with a note of whether its work is all pushed. A stopped Box whose work is all pushed
//! is archived and deleted after a further wait, sooner when its issue or pull request is closed.
//!
//! Two things hold whatever else changes. A Box with work that was not pushed is never deleted:
//! the delete Cleanup starts asks the Box again right before its Machine goes. And a Box whose
//! activity cannot be read is kept: not knowing is not unused.

pub mod activity;
mod decide;
pub mod page;
pub mod readable;
mod run;

use laravel::auth::social::Token;
use laravel::model::{create, update};
use laravel::prelude::*;
use laravel::time::Timestamp;
use laravel::{crypt, db};

pub use self::decide::{Action, Facts, Outlook, Rules, Target, UNREADABLE_LIMIT, Used, decide, when};
pub use self::run::run;
use crate::config::cleanup::Cleanup;
use crate::jobs::RunCleanup;
use crate::models::{BoxRecord, BoxWatch, CleanupMode, CleanupRun, RunState, Setting, User};

const MODE_SETTING: &str = "cleanup";

/// A run that neither ended nor was heard of for this long was lost with its worker. Longer than
/// the queued run's own limit (`jobs::RunCleanup`).
const LOST_AFTER_MINUTES: i64 = 90;

/// The longest wait the Kitchen takes, in days: a hundred years. A longer one would not fit a
/// date, and the operator who wants "never" turns Cleanup off.
pub const LONGEST_WAIT_DAYS: f64 = 36_500.0;

impl Rules {
    /// The waits the deploy set. A value that is not a number above zero is an error, and a run
    /// that does not know its rules does nothing.
    pub fn from_config() -> laravel::Result<Self> {
        let config = laravel::config();
        let cleanup = config.section::<Cleanup>();
        let seconds = |name: &str, value: &str, unit: f64| -> laravel::Result<i64> {
            let longest = LONGEST_WAIT_DAYS * 86_400.0 / unit;
            match value.trim().parse::<f64>() {
                Ok(number) if number > 0.0 && number <= longest => Ok((number * unit).ceil() as i64),
                _ => Err(laravel::Error::msg(format!(
                    "{name} must be a number above 0 and at most {longest}, got {value:?}"
                ))),
            }
        };

        Ok(Self {
            idle: seconds("KITCHEN_CLEANUP_IDLE_DAYS", &cleanup.idle_days, 86_400.0)?,
            stopped: seconds("KITCHEN_CLEANUP_STOPPED_DAYS", &cleanup.stopped_days, 86_400.0)?,
            closed: seconds("KITCHEN_CLEANUP_CLOSED_DAYS", &cleanup.closed_days, 86_400.0)?,
            every: seconds("KITCHEN_CLEANUP_EVERY_HOURS", &cleanup.every_hours, 3_600.0)?,
        })
    }
}

/// The mode a Kitchen admin set in the page, with who set it.
pub async fn mode_setting() -> laravel::Result<Option<Setting>> {
    Setting::first_where(Setting::name.eq(MODE_SETTING)).await
}

/// Cleanup's mode: what a Kitchen admin set in the page, else what the deploy set. A word that is
/// none of the three modes is `off`, wherever it stands.
pub async fn mode() -> laravel::Result<CleanupMode> {
    Ok(match mode_setting().await? {
        Some(setting) => CleanupMode::parse(&setting.value).unwrap_or(CleanupMode::Off),
        None => deployed_mode(),
    })
}

fn deployed_mode() -> CleanupMode {
    CleanupMode::parse(&laravel::config().section::<Cleanup>().mode).unwrap_or(CleanupMode::Off)
}

fn word(mode: CleanupMode) -> &'static str {
    match mode {
        CleanupMode::Off => "off",
        CleanupMode::Report => "report",
        CleanupMode::Act => "act",
    }
}

/// Sets the mode for good: it wins over the deploy's value from now on. Whether `by` may is the
/// caller's question.
pub async fn set_mode(by: &User, mode: CleanupMode) -> laravel::Result<()> {
    let saved = Setting::update_or_create(
        Setting::name.eq(MODE_SETTING),
        create!(Setting {
            value: word(mode),
            user_id: by.id,
            ..
        }),
    )
    .await;
    match saved {
        Ok(_) => {}
        // Two Kitchen admins set the first mode at once: the row is there now.
        Err(error) if db::is_unique_violation(&error) => {
            update!(Setting::query().filter(Setting::name.eq(MODE_SETTING)) {
                value: word(mode),
                user_id: by.id,
            })
            .await?;
        }
        Err(error) => return Err(error),
    }
    tracing::info!(mode = word(mode), by = %by.login, "cleanup mode set");

    Ok(())
}

pub enum Started {
    Run(CleanupRun),
    /// Cleanup is off; nothing was started.
    Off,
    /// A run is going on; nothing was started.
    Busy(CleanupRun),
}

impl Started {
    /// The word `sc kitchen cleanup run` gets for it.
    pub fn word(&self) -> &'static str {
        match self {
            Self::Run(_) => "run",
            Self::Off => "off",
            Self::Busy(_) => "busy",
        }
    }
}

/// Starts a run in the current mode and queues it. `by` is the Kitchen admin who asked, with
/// their GitHub token if they have one; the scheduler passes neither.
pub async fn start(by: Option<&User>, token: Option<&Token>) -> laravel::Result<Started> {
    let mode = mode().await?;
    if mode == CleanupMode::Off {
        return Ok(Started::Off);
    }
    give_up_lost().await?;

    let created = create!(CleanupRun {
        mode: mode,
        user_id: by.map(|user| user.id),
        state: RunState::Running,
        started_at: laravel::now(),
    })
    .await;
    let run = match created {
        Ok(run) => run,
        Err(error) if db::is_unique_violation(&error) => {
            return match running().await? {
                Some(run) => Ok(Started::Busy(run)),
                None => Err(laravel::abort_with(409, "A run ended a moment ago. Try again.")),
            };
        }
        Err(error) => return Err(error),
    };

    // The run only reads with the token, so it gets no refresh token: GitHub takes one once, and
    // the person's session keeps theirs.
    let token = match token {
        Some(token) => Some(crypt::encrypt(Token {
            refresh: None,
            ..token.clone()
        })?),
        None => None,
    };
    if let Err(error) = (RunCleanup { run_id: run.id, token }).dispatch().await {
        fail(run.id, "The Kitchen could not queue the run.").await?;
        return Err(error);
    }

    Ok(Started::Run(run))
}

/// The run that is going on, if one is.
pub async fn running() -> laravel::Result<Option<CleanupRun>> {
    CleanupRun::first_where(CleanupRun::state.eq(RunState::Running)).await
}

/// Whether the scheduler should start a run now: Cleanup is on, none is going on, and the last
/// one ended `every` ago or longer. The time is in the database, so a restart neither skips nor
/// doubles a run.
pub async fn due() -> laravel::Result<bool> {
    if mode().await? == CleanupMode::Off {
        return Ok(false);
    }
    give_up_lost().await?;
    if running().await?.is_some() {
        return Ok(false);
    }
    let Some(last) = CleanupRun::query().order_by(CleanupRun::id.desc()).first().await? else {
        return Ok(true);
    };
    let rules = Rules::from_config()?;
    let ended = last.ended_at.unwrap_or(last.started_at);

    Ok(ended + rules.every.seconds() <= Timestamp::from(laravel::now()))
}

/// What the scheduler calls every minute: starts a run when one is due. The run itself is a
/// queued job.
pub async fn start_when_due() -> laravel::Result<()> {
    if due().await? {
        start(None, None).await?;
    }

    Ok(())
}

/// Ends a run that is still going on. One that has ended stays as it ended.
pub(crate) async fn end(run_id: u64, state: RunState, summary: impl Into<String>) -> laravel::Result<()> {
    update!(CleanupRun::query().filter(CleanupRun::id.eq(run_id) & CleanupRun::state.eq(RunState::Running)) {
        state: state,
        summary: summary.into(),
        ended_at: laravel::now(),
    })
    .await?;

    Ok(())
}

pub async fn fail(run_id: u64, why: impl Into<String>) -> laravel::Result<()> {
    end(run_id, RunState::Failed, why).await
}

async fn give_up_lost() -> laravel::Result<()> {
    let before = Timestamp::from(laravel::now()) - LOST_AFTER_MINUTES.minutes();
    update!(CleanupRun::query().filter(CleanupRun::state.eq(RunState::Running) & CleanupRun::started_at.lt(before)) {
        state: RunState::Failed,
        summary: "The Kitchen lost track of this run.",
        ended_at: laravel::now(),
    })
    .await?;

    Ok(())
}

/// Cleanup's delete started the Box and could not read its activity. Answers how often in a row
/// that has happened now, counted since the Box's last Launch.
pub async fn could_not_read(record: &BoxRecord, why: &str) -> laravel::Result<u32> {
    let Some(mut watch) = BoxWatch::first_where(BoxWatch::machine.eq(&record.machine)).await? else {
        return Ok(0);
    };
    let before = match watch.unreadable_at {
        Some(at) if at >= record.launched_at => watch.unreadable_count,
        _ => 0,
    };
    let count = before + 1;
    update!(watch {
        unreadable_count: count,
        unreadable_why: Some(why.to_owned()),
        unreadable_at: Some(Timestamp::from(laravel::now())),
    })
    .await?;

    Ok(count)
}

/// The Box's activity was read, or a Kitchen admin has Cleanup ask it again: the failed readings
/// before do not count any more.
pub async fn forget_failed_readings(machine: &str) -> laravel::Result<()> {
    update!(BoxWatch::query().filter(BoxWatch::machine.eq(machine) & BoxWatch::unreadable_count.gt(0_u32)) {
        unreadable_count: 0_u32,
        unreadable_why: None::<String>,
        unreadable_at: None::<Timestamp>,
    })
    .await?;

    Ok(())
}
