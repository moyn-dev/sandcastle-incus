//! A Workstation's sign-up (ADR-0009, decision 3). It follows the CLI sign-in's shape with its own
//! table, so a CLI token and a Workstation key never stand in for each other. Unlike the CLI's,
//! no link carries the code: the person types it, because the result drives their Boxes.

use laravel::model::{create, update};
use laravel::time::{Timestamp, ToSpan};
use laravel::{cache, db, str};

use crate::actions::cli::{hash, normalized, user_code};
use crate::actions::workstation_keys;
use crate::actions::workstations::Access;
use crate::models::{SecretHash, User, Workstation, WorkstationSignUp};

const STORE: &str = "database";

/// How long a person has to approve a sign-up.
const SIGN_UP_MINUTES: i64 = 10;

/// How long the machine has, after the approval, to collect its key.
const COLLECT_MINUTES: i64 = 2;

/// How many Workstations a person may have, counting approved sign-ups not collected yet.
pub const MAX_WORKSTATIONS: u64 = 10;

/// The longest hostname and T3 version a sign-up keeps: labels the machine chose.
const HOSTNAME_CHARS: usize = 63;
const VERSION_CHARS: usize = 32;

/// The longest name a person may give a Workstation.
pub const NAME_CHARS: usize = 63;

pub struct Begun {
    pub sign_up: WorkstationSignUp,
    /// The machine polls with it. Only its hash is stored.
    pub secret: String,
}

/// Starts a sign-up from `source_ip` with the machine's own labels, cut to their limits.
pub async fn begin(hostname: &str, t3_version: &str, source_ip: &str) -> laravel::Result<Begun> {
    let now = Timestamp::from(laravel::now());
    WorkstationSignUp::query()
        .filter(WorkstationSignUp::expires_at.lt(now))
        .delete()
        .await?;

    let secret = str::random(48);
    let mut tries = 0;
    loop {
        let created = create!(WorkstationSignUp {
            user_code: user_code(),
            secret_hash: SecretHash(hash(&secret)),
            hostname: label(hostname, HOSTNAME_CHARS),
            t3_version: label(t3_version, VERSION_CHARS),
            source_ip: source_ip,
            expires_at: now + SIGN_UP_MINUTES.minutes(),
            created_at: now,
        })
        .await;
        match created {
            Ok(sign_up) => return Ok(Begun { sign_up, secret }),
            Err(error) if db::is_unique_violation(&error) && tries < 3 => tries += 1,
            Err(error) => return Err(error),
        }
    }
}

/// The pending sign-up whose code a person typed, in any case, with or without the dash.
pub async fn pending_by_code(code: &str) -> laravel::Result<Option<WorkstationSignUp>> {
    let Some(code) = normalized(code) else {
        return Ok(None);
    };
    let now = Timestamp::from(laravel::now());

    WorkstationSignUp::first_where(
        WorkstationSignUp::user_code.eq(code)
            & WorkstationSignUp::approved_at.is_null()
            & WorkstationSignUp::expires_at.gt(now),
    )
    .await
}

pub enum Approval {
    Approved,
    /// The sign-up was approved, expired or withdrawn since it was read.
    Gone,
    /// The person has [`MAX_WORKSTATIONS`] already.
    TooMany,
}

/// Approves a sign-up as `user`, with the name and access they chose. The approval is one
/// conditional `UPDATE` (pending, not expired), in a write transaction that also counts the
/// person's Workstations, so two approvals at once cannot pass the limit. The caller has checked
/// the person's membership.
pub async fn approve(
    user: &User,
    sign_up: &WorkstationSignUp,
    name: &str,
    access: Access,
) -> laravel::Result<Approval> {
    let now = Timestamp::from(laravel::now());
    let name = named(sign_up, name);

    let approved = db::transaction(async |_| {
        let claimed = update!(WorkstationSignUp::query().filter(
            WorkstationSignUp::id.eq(sign_up.id)
                & WorkstationSignUp::approved_at.is_null()
                & WorkstationSignUp::expires_at.gt(now)
        ) {
            user_id: user.id,
            name: &name,
            access: access,
            approved_at: now,
            expires_at: now + COLLECT_MINUTES.minutes(),
        })
        .await?;
        if claimed == 0 {
            return Ok(Approval::Gone);
        }
        let held = Workstation::query()
            .filter(Workstation::user_id.eq(user.id))
            .count()
            .await?
            + WorkstationSignUp::query()
                .filter(
                    WorkstationSignUp::user_id.eq(user.id)
                        & WorkstationSignUp::approved_at.is_not_null()
                        & WorkstationSignUp::expires_at.gt(now),
                )
                .count()
                .await?;
        if held > MAX_WORKSTATIONS {
            return Err(TooMany.into());
        }

        Ok(Approval::Approved)
    })
    .await;

    match approved {
        Err(error) if error.is::<TooMany>() => Ok(Approval::TooMany),
        approved => approved,
    }
}

#[derive(Debug, thiserror::Error)]
#[error("the person has the most Workstations they may have")]
struct TooMany;

pub enum Poll {
    Unknown,
    Pending,
    /// Expired, or collected by another poll a moment ago.
    Gone,
    Approved {
        login: String,
        workstation: Box<Workstation>,
        /// The Workstation key, shown once, to the machine.
        key: String,
    },
}

/// What the machine learns when it polls with its secret. The key is made in one write
/// transaction whose first statement deletes the approved, uncollected sign-up: of two polls one
/// collects it, and a cut-off that deleted the sign-up first leaves nothing to collect.
pub async fn poll(secret: &str) -> laravel::Result<Poll> {
    let secret_hash = hash(secret);
    let collected_key = format!("workstation-sign-up:collected:{secret_hash}");
    let Some(sign_up) =
        WorkstationSignUp::first_where(WorkstationSignUp::secret_hash.eq(SecretHash(secret_hash))).await?
    else {
        let collected = cache::store(STORE)?.has(&collected_key).await?;
        return Ok(if collected { Poll::Gone } else { Poll::Unknown });
    };
    let now = Timestamp::from(laravel::now());
    if sign_up.expires_at <= now {
        WorkstationSignUp::query()
            .filter(WorkstationSignUp::id.eq(sign_up.id))
            .delete()
            .await?;
        return Ok(Poll::Gone);
    }
    let (Some(user_id), Some(_), Some(access)) = (sign_up.user_id, sign_up.approved_at, sign_up.access) else {
        return Ok(Poll::Pending);
    };
    let Some(user) = User::find(user_id).await? else {
        return Ok(Poll::Gone);
    };

    let key = workstation_keys::new_key();
    let made = db::transaction(async |_| {
        let collected = WorkstationSignUp::query()
            .filter(
                WorkstationSignUp::id.eq(sign_up.id)
                    & WorkstationSignUp::approved_at.is_not_null()
                    & WorkstationSignUp::expires_at.gt(now),
            )
            .delete()
            .await?;
        if collected == 0 {
            return Ok(None);
        }
        let workstation = create!(Workstation {
            user_id: user.id,
            name: sign_up.name.clone().unwrap_or_else(|| sign_up.hostname.clone()),
            key_hash: SecretHash(hash(&key)),
            access: access,
            hostname: &sign_up.hostname,
            t3_version: &sign_up.t3_version,
            source_ip: &sign_up.source_ip,
            created_at: now,
        })
        .await?;

        Ok(Some(workstation))
    })
    .await?;

    if made.is_some() {
        // A later poll of the same secret hears that it was collected (`410`), not "unknown".
        cache::store(STORE)?
            .put(&collected_key, true, SIGN_UP_MINUTES.minutes())
            .await?;
    }

    Ok(match made {
        Some(workstation) => Poll::Approved {
            login: user.login,
            workstation: Box::new(workstation),
            key,
        },
        None => Poll::Gone,
    })
}

/// Deletes every sign-up the person approved, collected or not: the first write of a cut-off.
pub async fn withdraw_all_of(user: &User) -> laravel::Result<u64> {
    WorkstationSignUp::query()
        .filter(WorkstationSignUp::user_id.eq(user.id))
        .delete()
        .await
}

/// The name a Workstation gets: the person's, cut to [`NAME_CHARS`], else the hostname.
pub fn named(sign_up: &WorkstationSignUp, name: &str) -> String {
    let name = label(name, NAME_CHARS);
    if name.is_empty() {
        sign_up.hostname.clone()
    } else {
        name
    }
}

/// A label the machine or the person chose: trimmed, without control characters, cut to `chars`.
fn label(text: &str, chars: usize) -> String {
    text.trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(chars)
        .collect::<String>()
        .trim()
        .to_owned()
}
