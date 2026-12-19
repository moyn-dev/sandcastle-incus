//! The web terminal's socket: `sc connect <box>` on a pty, relayed over a WebSocket.
//!
//! This is the one module that steps outside the framework (ADR-0001, decision 3): the
//! framework has no WebSocket and no pty, so the upgrade is axum's and the pty is run here.
//! Everything before the upgrade is the framework's: the session guard says who asks, and
//! `BoxPolicy::reach` says whether they may, with the rule of `actions::reach`. A refusal is
//! plain HTTP and starts nothing. While the terminal is open, `actions::reach` asks the same
//! again every [`RECHECK_AFTER`].
//! No terminal content is logged.

use std::os::unix::process::ExitStatusExt;
use std::process::ExitStatus;
use std::time::Duration;

use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::http::header::ORIGIN;
use axum::http::{HeaderMap, StatusCode};
use laravel::auth::Auth;
use laravel::auth::social::Token;
use laravel::prelude::*;
use laravel::task;
use pty_process::{Pty, Size};
use rustix::process::{Pid, Signal, kill_process_group};
use serde::Deserialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Child;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::oneshot;
use tokio::time::{Instant, sleep_until, timeout};

use crate::actions::github;
use crate::actions::reach::{self, Lost, Reach};
use crate::actions::sc::{self, MachineState, Shell};
use crate::models::{BoxPolicy, BoxRecord, User};

/// A ping when nothing was sent for this long, so a proxy on the way keeps a quiet socket open.
const PING_AFTER: Duration = Duration::from_secs(30);
/// How long after one answer an open terminal asks again whether its person still reaches the
/// Box. A person who lost that loses the shell within this time (#324).
pub const RECHECK_AFTER: Duration = Duration::from_secs(60);
/// How long a terminal stays open after the last yes while GitHub cannot be asked. An error is
/// neither a yes nor a no.
pub const GITHUB_TOLERANCE: Duration = Duration::from_secs(5 * 60);

/// The two times of the recheck, as a terminal reads them when it opens.
#[derive(Debug, Clone, Copy)]
pub struct Pace {
    pub recheck_after: Duration,
    pub github_tolerance: Duration,
}

impl Pace {
    pub const PRODUCTION: Self = Self {
        recheck_after: RECHECK_AFTER,
        github_tolerance: GITHUB_TOLERANCE,
    };
}

#[cfg(feature = "testing")]
static PACE: std::sync::Mutex<Pace> = std::sync::Mutex::new(Pace::PRODUCTION);

/// Sets the pace of the terminals that open from now on, so a test sees a recheck without a
/// minute of waiting. It exists only with the `testing` feature, which `tests/` turn on: a
/// release build has no such function and always runs [`Pace::PRODUCTION`].
#[cfg(feature = "testing")]
pub fn set_pace(pace: Pace) {
    *PACE.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = pace;
}

#[cfg(feature = "testing")]
fn pace() -> Pace {
    *PACE.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(not(feature = "testing"))]
fn pace() -> Pace {
    Pace::PRODUCTION
}

/// The most one message from the browser may hold: typing, a paste, a resize.
const MESSAGE_LIMIT: usize = 1 << 20;
/// The pty's size until the browser says its own: rows, columns.
const FIRST_SIZE: (u16, u16) = (24, 80);
/// The largest side a resize may ask for.
const LARGEST_SIDE: u16 = 1000;
/// How long one frame may take to leave. A browser that vanished without a goodbye stops
/// taking bytes, and a relay that waited on it would hear of nothing else.
const SEND_LIMIT: Duration = Duration::from_secs(10);
/// How long the last output of a shell that exited is still carried.
const LAST_OUTPUT: Duration = Duration::from_millis(500);
/// A shell that ends within this long of a stop signal was stopped with the Kitchen: systemd
/// signals every process of the unit at once.
const STOP_GRACE: Duration = Duration::from_millis(100);

/// Opens a terminal on a running Box for a signed-in person who reaches it, its launcher or
/// someone who can write to its repository, asked from the Kitchen's own pages. Another site's page would carry the cookie too, so the
/// `Origin` must be the Kitchen's.
pub async fn show(
    auth: Auth<User>,
    session: Session,
    Params(machine): Params<String>,
    headers: HeaderMap,
    upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        return Ok(refuse(StatusCode::FORBIDDEN, "Sign in first.\n"));
    };
    if !from_own_page(&headers) {
        return Ok(refuse(StatusCode::FORBIDDEN, "Only from the Kitchen's own pages.\n"));
    }
    // A socket cannot be sent through GitHub and back. The terminal page can: it renews the token.
    let Ok(token) = github::token(&session, &user) else {
        return Ok(refuse(
            StatusCode::UNAUTHORIZED,
            "Sign in with GitHub again: reload the terminal page.\n",
        ));
    };
    let Some(record) = BoxRecord::first_where(BoxRecord::machine.eq(&machine)).await? else {
        return Ok(refuse(StatusCode::NOT_FOUND, "No such Box.\n"));
    };
    if !user.can(BoxPolicy::reach, (&record, &token)).await? {
        return Ok(refuse(StatusCode::NOT_FOUND, "No such Box.\n"));
    }
    let Ok(upgrade) = upgrade else {
        return Ok(refuse(StatusCode::BAD_REQUEST, "A WebSocket, version 13.\n"));
    };
    let Ok(machines) = sc::machines().await else {
        return Ok(refuse(StatusCode::BAD_GATEWAY, "Sandcastle did not answer.\n"));
    };
    let running = machines
        .iter()
        .any(|listed| listed.name == record.machine && listed.state == MachineState::Running);
    if !running {
        return Ok(refuse(StatusCode::CONFLICT, "The Box is not running.\n"));
    }
    let shell = sc::shell(&record.name()?)?;

    // The relay is background work of the framework's, so a stopping server waits for open
    // terminals to say goodbye. axum hands the socket over once the upgrade is done.
    let (hand_over, upgraded) = oneshot::channel();
    // The session is gone once the upgrade is answered, so the rechecks keep the token: its
    // access half only, since GitHub accepts a refresh token once and that one is the session's.
    let asker = Asker {
        user_id: user.id,
        record,
        token: Token { refresh: None, ..token },
    };
    task::background(async move {
        if let Ok(socket) = upgraded.await {
            relay(socket, &shell, &asker, &user.login).await;
        }

        Ok(())
    })?;

    Ok(upgrade
        .max_frame_size(MESSAGE_LIMIT)
        .max_message_size(MESSAGE_LIMIT)
        .on_upgrade(move |socket| async move {
            let _ = hand_over.send(socket);
        })
        .into_response())
}

fn refuse(status: StatusCode, why: &'static str) -> Response {
    (status, why).into_response()
}

fn from_own_page(headers: &HeaderMap) -> bool {
    let own = laravel::config().app.url.trim_end_matches('/').to_owned();

    headers
        .get(ORIGIN)
        .and_then(|origin| origin.to_str().ok())
        .is_some_and(|origin| origin.eq_ignore_ascii_case(&own))
}

/// Why a terminal ended, which decides what the browser is told.
enum Ending {
    /// The shell exited, or let go of the pty. The status is absent when it was not learned.
    ShellEnded(Option<ExitStatus>),
    ShellNotStarted,
    BrowserLeft,
    /// A frame the socket does not take: malformed, or over `MESSAGE_LIMIT`.
    BadFrame,
    /// The Kitchen is stopping, as on a deploy.
    Restarting,
    /// A recheck found that the person reaches the Box no more.
    ReachLost(Lost),
    /// GitHub could not be asked about the repository for [`GITHUB_TOLERANCE`] since the last
    /// yes, or about the membership for its own ceiling (`membership::Outside::held`).
    GitHubUnknown,
}

/// The close code when the person reaches the Box no more. The reason says what they lost.
const CLOSE_REACH_LOST: u16 = 4403;
/// The close code when GitHub could not say for too long whether the person still reaches the Box.
const CLOSE_GITHUB_UNKNOWN: u16 = 4503;

impl Ending {
    /// The close frame for the browser: `1000` with the shell's status as its reason, `1001`
    /// on a restart, `1002` for a bad frame, `1011` when the shell did not start, and the two
    /// codes of the recheck with a sentence the terminal page shows.
    fn close(&self) -> Option<Message> {
        let (code, reason) = match self {
            Self::ShellEnded(Some(status)) => (1000, status_words(*status)),
            Self::ShellEnded(None) => (1000, "ended".to_owned()),
            Self::Restarting => (1001, "The Kitchen is restarting".to_owned()),
            Self::BadFrame => (1002, String::new()),
            Self::ShellNotStarted => (1011, "The shell did not start".to_owned()),
            Self::ReachLost(lost) => (CLOSE_REACH_LOST, lost.words().to_owned()),
            Self::GitHubUnknown => (
                CLOSE_GITHUB_UNKNOWN,
                "GitHub could not confirm that you still reach this Box.".to_owned(),
            ),
            // The browser's own close is answered where it is read.
            Self::BrowserLeft => return None,
        };

        Some(Message::Close(Some(CloseFrame {
            code,
            reason: reason.into(),
        })))
    }
}

fn status_words(status: ExitStatus) -> String {
    match (status.code(), status.signal()) {
        (Some(code), _) => format!("exit {code}"),
        (None, Some(signal)) => format!("signal {signal}"),
        (None, None) => "ended".to_owned(),
    }
}

/// What a terminal asks again with: who opened it, on which Box, and their GitHub token.
struct Asker {
    user_id: u64,
    record: BoxRecord,
    token: Token,
}

/// Resolves when the terminal must end because of its person: they reach the Box no more, GitHub
/// could not say so about the repository for [`GITHUB_TOLERANCE`] since the last yes, or the
/// membership is not confirmed inside its own ceiling. The yes at the upgrade is the first.
async fn reach_ends(asker: &Asker, pace: Pace) -> Ending {
    let mut last_yes = Instant::now();
    let mut unknown = false;

    loop {
        let mut next = Instant::now() + pace.recheck_after;
        if unknown {
            // The tolerance ends between two rechecks: ask once more exactly then.
            next = next.min(last_yes + pace.github_tolerance);
        }
        sleep_until(next).await;

        // A recheck runs to its end, also when the terminal ends meanwhile: it may be noting
        // GitHub's answer or cutting the person off, and a query dropped halfway is lost (#469).
        let (user_id, record, token) = (asker.user_id, asker.record.clone(), asker.token.clone());
        let answer = task::spawn(async move { reach::still(user_id, &record, &token).await })
            .await
            .unwrap_or_else(|failed| std::panic::resume_unwind(failed.into_panic()));
        match answer {
            Reach::Yes => {
                last_yes = Instant::now();
                unknown = false;
            }
            Reach::No(lost) => return Ending::ReachLost(lost),
            Reach::Unconfirmed => return Ending::GitHubUnknown,
            Reach::Unknown if last_yes.elapsed() >= pace.github_tolerance => return Ending::GitHubUnknown,
            Reach::Unknown => unknown = true,
        }
    }
}

async fn relay(mut socket: WebSocket, shell: &Shell, asker: &Asker, login: &str) {
    let machine = asker.record.machine.as_str();
    let pace = pace();
    let (pty, mut child, group) = match start(shell) {
        Ok(started) => started,
        Err(error) => {
            tracing::warn!("terminal {machine}: the shell did not start for {login}: {error}");
            if let Some(close) = Ending::ShellNotStarted.close() {
                send(&mut socket, close).await;
            }
            return;
        }
    };
    tracing::info!("terminal {machine}: opened by {login}");
    let began = Instant::now();

    let ending = pump(&mut socket, pty, &mut child, reach_ends(asker, pace)).await;
    if let Some(close) = ending.close() {
        send(&mut socket, close).await;
    }
    hang_up(&mut child, group).await;

    let why = match ending {
        Ending::ReachLost(lost) => format!(": {}", lost.words()),
        Ending::GitHubUnknown => ": GitHub could not be asked".to_owned(),
        _ => String::new(),
    };
    tracing::info!(
        "terminal {machine}: closed for {login} after {}s{why}",
        began.elapsed().as_secs()
    );
}

/// The shell on a pty of its own. It leads its session with the pty as its controlling
/// terminal, so a resize reaches it as `SIGWINCH` and a hang-up reaches all it started.
fn start(shell: &Shell) -> pty_process::Result<(Pty, Child, Option<Pid>)> {
    let (pty, pts) = pty_process::open()?;
    pty.resize(Size::new(FIRST_SIZE.0, FIRST_SIZE.1))?;
    let child = pty_process::Command::new(&shell.program)
        .args(&shell.arguments)
        .env_clear()
        .envs(shell.environment.iter().map(|(name, value)| (name, value)))
        // The net under `hang_up`, for a relay that is dropped before it gets there.
        .kill_on_drop(true)
        .spawn(pts)?;
    // The shell leads its session, so its process group has its ID, also after it is gone.
    let group = child.id().and_then(|id| Pid::from_raw(id.cast_signed()));

    Ok((pty, child, group))
}

/// Sends one frame. `false` when the browser is gone or does not take it in time.
async fn send(socket: &mut WebSocket, message: Message) -> bool {
    matches!(timeout(SEND_LIMIT, socket.send(message)).await, Ok(Ok(())))
}

/// Carries bytes both ways until one end goes, or `reach_ends` says that the person's time is up.
/// That future is a branch of the loop, not a call inside one: an ask of GitHub that takes long
/// must not hold the terminal's bytes.
async fn pump(socket: &mut WebSocket, pty: Pty, child: &mut Child, reach_ends: impl Future<Output = Ending>) -> Ending {
    let (mut from_pty, mut to_pty) = pty.into_split();
    let mut output = vec![0_u8; 64 * 1024];
    // What the browser sent and the pty has not taken yet. Writing it is one more branch of
    // the loop: a shell that echoes a long paste fills the pty's output, and a relay that
    // waited on the write would never read that output.
    let mut input: Vec<u8> = Vec::new();
    let mut ping_at = Instant::now() + PING_AFTER;
    // A browser answers a ping. One that has not by the next ping is gone without a goodbye.
    let mut ping_unanswered = false;
    let restarting = stop_signal();
    tokio::pin!(restarting);
    tokio::pin!(reach_ends);

    loop {
        tokio::select! {
            read = from_pty.read(&mut output) => match read {
                Ok(read @ 1..) => {
                    if !send(socket, Message::Binary(output[..read].to_vec().into())).await {
                        return Ending::BrowserLeft;
                    }
                    ping_at = Instant::now() + PING_AFTER;
                }
                // End of file, or EIO: nothing holds the pty's other end any more.
                _ => return shell_ended(status_soon(child).await, restarting.as_mut()).await,
            },
            status = child.wait() => {
                // What the shell wrote last, for a moment only: a program it left behind may
                // hold the pty and write for ever.
                let until = Instant::now() + LAST_OUTPUT;
                while let Ok(Ok(read @ 1..)) = tokio::time::timeout_at(until, from_pty.read(&mut output)).await {
                    if !send(socket, Message::Binary(output[..read].to_vec().into())).await {
                        return Ending::BrowserLeft;
                    }
                }
                return shell_ended(status.ok(), restarting.as_mut()).await;
            }
            written = to_pty.write(&input), if !input.is_empty() => match written {
                Ok(written) => {
                    input.drain(..written);
                }
                Err(_) => return shell_ended(status_soon(child).await, restarting.as_mut()).await,
            },
            // Not while a message's worth still waits for the pty: the browser waits its turn.
            message = socket.recv(), if input.len() < MESSAGE_LIMIT => match message.inspect(|_| ping_unanswered = false) {
                Some(Ok(Message::Binary(bytes))) => input.extend_from_slice(&bytes),
                Some(Ok(Message::Text(text))) => {
                    if let Some(size) = resize(&text) {
                        let _ = to_pty.resize(size);
                    }
                }
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                Some(Ok(Message::Close(_))) => {
                    send(socket, Message::Close(None)).await;
                    return Ending::BrowserLeft;
                }
                Some(Err(_)) => return Ending::BadFrame,
                None => return Ending::BrowserLeft,
            },
            () = sleep_until(ping_at) => {
                if ping_unanswered || !send(socket, Message::Ping(Default::default())).await {
                    return Ending::BrowserLeft;
                }
                ping_unanswered = true;
                ping_at = Instant::now() + PING_AFTER;
            }
            () = &mut restarting => return Ending::Restarting,
            ending = &mut reach_ends => return ending,
        }
    }
}

/// A resize from the browser, `{"cols": C, "rows": R}`, each from 1 to `LARGEST_SIDE`. Any
/// other text is ignored.
fn resize(text: &str) -> Option<Size> {
    #[derive(Deserialize)]
    struct Resize {
        cols: u16,
        rows: u16,
    }

    let Resize { cols, rows } = serde_json::from_str(text).ok()?;
    let sides = 1..=LARGEST_SIDE;

    (sides.contains(&cols) && sides.contains(&rows)).then(|| Size::new(rows, cols))
}

/// How a terminal ends whose shell ended: as a restart, when the Kitchen was told to stop.
async fn shell_ended(status: Option<ExitStatus>, restarting: std::pin::Pin<&mut impl Future<Output = ()>>) -> Ending {
    match timeout(STOP_GRACE, restarting).await {
        Ok(()) => Ending::Restarting,
        Err(_) => Ending::ShellEnded(status),
    }
}

/// The status of a shell that has let go of its pty, when it exits within a moment.
async fn status_soon(child: &mut Child) -> Option<ExitStatus> {
    timeout(Duration::from_secs(1), child.wait()).await.ok()?.ok()
}

/// Resolves when the Kitchen is told to stop. The framework has its own listener for the same
/// signals and offers handlers no way to hear of it, so the terminal listens too.
async fn stop_signal() {
    let (Ok(mut terminate), Ok(mut interrupt)) = (signal(SignalKind::terminate()), signal(SignalKind::interrupt()))
    else {
        return std::future::pending().await;
    };

    tokio::select! {
        _ = terminate.recv() => {}
        _ = interrupt.recv() => {}
    }
}

/// `SIGHUP` to the shell's process group, as a closed terminal sends, then `SIGKILL` for
/// whatever stayed: the shell, or a program it left behind that ignores the hang-up. The group
/// keeps the shell's ID after the shell is reaped, so both signals go out either way.
async fn hang_up(child: &mut Child, group: Option<Pid>) {
    let Some(group) = group else {
        return;
    };
    let _ = kill_process_group(group, Signal::HUP);
    let _ = timeout(Duration::from_secs(2), child.wait()).await;
    let _ = kill_process_group(group, Signal::KILL);
    let _ = timeout(Duration::from_secs(10), child.wait()).await;
}
