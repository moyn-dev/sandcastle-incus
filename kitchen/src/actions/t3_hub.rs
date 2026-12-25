//! The T3 hub (#445): one Box of a person's whose T3 links to their other Boxes with
//! `t3 environment link`, so the hub's agents can work on all of them. The Kitchen keeps only the
//! person's choice (`T3Hub`). The links are the hub's T3's own state: every function here reads
//! them from the hub (`t3 environment list --json`) and changes only the difference, so running one
//! twice changes nothing the second time.
//!
//! A link starts from a pairing code minted on the Box being linked, the way `pairing::invite`
//! mints one (`sc::pair`, `box.sh pair`). The code is a credential: it is handed to the hub on
//! stdin and is never logged, returned or put in an error.

use serde::{Deserialize, Serialize};

use crate::actions::boxes::{self, Audience};
use crate::actions::launch::LINK_KIND;
use crate::actions::membership::{self, Standing};
use crate::actions::pairing::PairingLinks;
use crate::actions::sc::{self, Machine, MachineState};
use crate::actions::t3;
use crate::models::{BoxRecord, HubAccess, T3Hub, User};

/// The person's hub, with its Box's record, when they chose one.
pub async fn hub_of(user: &User) -> laravel::Result<Option<(T3Hub, BoxRecord)>> {
    let Some(hub) = T3Hub::first_where(T3Hub::user_id.eq(user.id)).await? else {
        return Ok(None);
    };
    Ok(BoxRecord::find(hub.box_id).await?.map(|record| (hub, record)))
}

/// Whether `record` may be the hub of the person `owner`: their own Box that only they reach,
/// such as their personal jot. A hub's agents drive every Box linked into it, so anyone else
/// who reached the hub would drive the owner's Boxes through it.
pub fn may_be_hub(owner: u64, record: &BoxRecord) -> bool {
    // A Box for a link is its launcher's alone and still no hub: a stranger's text drives it, and
    // a hub's agents drive every Box linked into it (#613).
    record.user_id == owner && record.audience() == Audience::LauncherAlone && record.kind != LINK_KIND
}

/// The sentence for a hub that is not its owner's alone, on the page and in the sweep's log.
pub fn not_private(machine: &str) -> String {
    format!(
        "{machine} is not yours alone, so your T3 hub links nothing. Choose a Box only you can reach, such as your personal jot."
    )
}

/// How long T3 accepts the code a link is made with: long enough for one `t3 environment link`.
const LINK_TTL: &str = "2m";

/// What T3's `lastError` says of a link the other end revoked (T3 0.1.13).
const REVOKED: &str = "no longer accepts this link";

/// The label T3 gives a hub's session on a linked Box: `T3 Code · <the hub's hostname>`.
const HUB_SESSION: &str = "T3 Code · ";

/// One environment the hub's T3 links to, as `t3 environment list --json` lists it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerLink {
    pub environment_id: String,
    #[serde(default)]
    pub urls: Vec<String>,
    pub status: PeerStatus,
    #[serde(default)]
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PeerStatus {
    Reachable,
    Unreachable,
    #[serde(other)]
    Other,
}

impl PeerLink {
    fn leads_to(&self, origin: &str) -> bool {
        self.urls.iter().any(|url| same_origin(url, origin))
    }

    /// Whether one of the link's URLs is on a hostname whose first label is `machine`: the
    /// hostname the Kitchen links a Box at is `<machine>.<Project Domain>`.
    fn names(&self, machine: &str) -> bool {
        self.urls.iter().any(|url| first_label(url) == Some(machine))
    }
}

/// Where a Box stands in a hub, derived from the hub's list each time and never stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum HubLink {
    NotLinked,
    Linked {
        environment_id: String,
    },
    /// Linked, and the Box did not answer the hub's last probe: stopped, most likely. The link
    /// heals when it runs again.
    Waiting {
        environment_id: String,
    },
    /// The Box no longer accepts the link: it was revoked there. Linking again replaces it.
    Broken {
        environment_id: String,
        error: String,
    },
}

/// Why a Box was not linked into a hub.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkRefusal {
    SpokeIsHub,
    /// The hub is not its owner's alone (`may_be_hub`).
    HubNotPrivate(String),
    /// Only the hub's owner's own Boxes link into it.
    NotYours(String),
    /// A Box for a link (#613) is never linked: the hub's agents would read its output.
    LinkBox(String),
    /// The Box, or the hub, is not running.
    NotRunning(String),
    /// The Box has no HTTPS address, and T3 refuses plain http off loopback.
    NoHttpsOrigin(String),
    /// `sc ls` failed, so neither end was asked.
    SandcastleSilent,
    /// `box.sh pair` failed or printed no code.
    NoPairingCode(String),
    /// T3's linked environments are off on the Box or the hub and could not be turned on.
    LinksOff {
        machine: String,
        why: String,
    },
    /// T3 on the hub did not link, in its own last words (without the code).
    Refused(String),
}

impl LinkRefusal {
    pub fn message(&self) -> String {
        match self {
            Self::SpokeIsHub => "The hub is not linked into itself.".to_owned(),
            Self::HubNotPrivate(machine) => not_private(machine),
            Self::LinkBox(machine) => format!(
                "{machine} is a Box for a link, which a stranger's text drives, so it is never linked into a T3 hub."
            ),
            Self::NotYours(machine) => format!("{machine} is not your Box. Only your own Boxes link into your T3 hub."),
            Self::NotRunning(machine) => format!("{machine} is not running. Launch it again to start it."),
            Self::NoHttpsOrigin(machine) => format!(
                "{machine} has no HTTPS address, and T3 links only over HTTPS: the Launch Project needs a Project Domain."
            ),
            Self::SandcastleSilent => "Sandcastle did not answer, so nothing was linked. Try again.".to_owned(),
            Self::NoPairingCode(machine) => format!("{machine} gave no pairing code. Try again."),
            Self::LinksOff { machine, why } => {
                format!("T3's linked environments are off on {machine} and could not be turned on: {why}")
            }
            Self::Refused(words) => format!("T3 on the hub did not link: {words}"),
        }
    }

    /// Whether the Box was passed over rather than failed: it is stopped or has no HTTPS address.
    pub fn passes_over(&self, spoke: &str) -> bool {
        matches!(self, Self::NotRunning(machine) | Self::NoHttpsOrigin(machine) if machine == spoke)
    }
}

/// The links of the hub's T3. An error when the hub did not answer or printed no list.
pub async fn links(hub: &BoxRecord) -> laravel::Result<Vec<PeerLink>> {
    let result = sc::environment_list(&hub.name()?)?.run().await?;
    if !result.successful() {
        return Err(laravel::Error::msg(format!(
            "{} did not list the environments its T3 links to",
            hub.machine
        )));
    }

    parse_links(&result.output()).ok_or_else(|| {
        laravel::Error::msg(format!(
            "{} printed no list of the environments its T3 links to",
            hub.machine
        ))
    })
}

/// The JSON list `t3 environment list --json` prints. Anything else is `None`.
pub fn parse_links(output: &str) -> Option<Vec<PeerLink>> {
    let start = output.find('[')?;
    serde_json::from_str(output[start..].trim()).ok()
}

/// Where the Box at `spoke_origin` stands among `links`.
pub fn state_of(links: &[PeerLink], spoke_origin: &str) -> HubLink {
    let Some(link) = links.iter().find(|link| link.leads_to(spoke_origin)) else {
        return HubLink::NotLinked;
    };
    let environment_id = link.environment_id.clone();
    match (&link.last_error, link.status) {
        (Some(error), _) if error.contains(REVOKED) => HubLink::Broken {
            environment_id,
            error: error.clone(),
        },
        (_, PeerStatus::Unreachable) => HubLink::Waiting { environment_id },
        _ => HubLink::Linked { environment_id },
    }
}

/// The Box's T3 at its HTTPS address, the only address a hub links to: T3 refuses plain http off
/// loopback.
pub fn https_origin(machine: &Machine) -> Option<String> {
    boxes::t3_origin(machine).filter(|origin| origin.starts_with("https://"))
}

/// Links `spoke` into `hub` at `access`, and answers the environment id the hub gave it. A broken
/// link to the same address is replaced, and a working one is renewed.
pub async fn link(
    hub: &BoxRecord,
    spoke: &BoxRecord,
    access: HubAccess,
) -> laravel::Result<Result<String, LinkRefusal>> {
    if hub.id == spoke.id {
        return Ok(Err(LinkRefusal::SpokeIsHub));
    }
    if !may_be_hub(hub.user_id, hub) {
        return Ok(Err(LinkRefusal::HubNotPrivate(hub.machine.clone())));
    }
    if spoke.user_id != hub.user_id {
        return Ok(Err(LinkRefusal::NotYours(spoke.machine.clone())));
    }
    if spoke.kind == LINK_KIND {
        return Ok(Err(LinkRefusal::LinkBox(spoke.machine.clone())));
    }
    let Ok(machines) = sc::machines().await else {
        return Ok(Err(LinkRefusal::SandcastleSilent));
    };
    let running = |name: &str| {
        machines
            .iter()
            .find(|machine| machine.name == name && machine.state == MachineState::Running)
    };
    if running(&hub.machine).is_none() {
        return Ok(Err(LinkRefusal::NotRunning(hub.machine.clone())));
    }
    let Some(listed) = running(&spoke.machine) else {
        return Ok(Err(LinkRefusal::NotRunning(spoke.machine.clone())));
    };
    let Some(origin) = https_origin(listed) else {
        return Ok(Err(LinkRefusal::NoHttpsOrigin(spoke.machine.clone())));
    };
    // A Box launched before #446 has them off, and T3 refuses a link unless both ends have them on.
    for end in [hub, spoke] {
        if let Err(why) = allow_links(end).await? {
            return Ok(Err(LinkRefusal::LinksOff {
                machine: end.machine.clone(),
                why,
            }));
        }
    }
    let Some(code) = pairing_code(spoke, &origin, &hub.machine).await? else {
        return Ok(Err(LinkRefusal::NoPairingCode(spoke.machine.clone())));
    };

    let result = sc::environment_link(&hub.name()?, &origin, access.as_flag())?
        .input(format!("{code}\n"))
        .run()
        .await;
    let output = match result {
        Ok(result) if result.successful() => result.output().to_string(),
        Ok(result) => return Ok(Err(LinkRefusal::Refused(last_words(&result.output(), Some(&code))))),
        Err(_) => return Ok(Err(LinkRefusal::Refused("the hub did not answer in time".to_owned()))),
    };

    Ok(parse_linked(&output).ok_or_else(|| LinkRefusal::Refused(last_words(&output, Some(&code)))))
}

/// Turns on T3's linked environments on the running `record`, or finds them on (#447). Answers
/// why when they stay off.
pub async fn allow_links(record: &BoxRecord) -> laravel::Result<Result<(), String>> {
    let result = sc::allow_linked_environments(&record.name()?)?.run().await;
    Ok(match result {
        Ok(result) if result.successful() => Ok(()),
        Ok(result) => Err(last_words(&result.output(), None)),
        Err(_) => Err("the Box did not answer in time".to_owned()),
    })
}

/// A new pairing code from the running `spoke`, labelled for the hub, on `origin`. The code is the
/// token of the pairing link.
async fn pairing_code(spoke: &BoxRecord, origin: &str, hub_machine: &str) -> laravel::Result<Option<String>> {
    // Neither the output nor an error of the command leaves this function: both may hold the code.
    let links = match sc::pair(&spoke.name()?, LINK_TTL, &format!("T3 hub {hub_machine}"))?
        .run()
        .await
    {
        Ok(result) if result.successful() => PairingLinks::find(None, result.output().lines(), Some(origin)),
        _ => None,
    };
    t3::forget(&spoke.machine).await?;

    Ok(links.and_then(|links| code_of(&links.pairing_url)))
}

fn code_of(pairing_url: &str) -> Option<String> {
    let (_, code) = pairing_url.split_once("#token=")?;
    let code = code.split('&').next().unwrap_or_default();
    (!code.is_empty()).then(|| code.to_owned())
}

/// The environment id in T3's `Linked <label> (<id>) with <access> access, until <date>.`
pub fn parse_linked(output: &str) -> Option<String> {
    output.lines().find_map(|line| {
        let rest = line.trim().strip_prefix("Linked ")?;
        let end = rest.find(") with ")?;
        let start = rest[..end].rfind(" (")? + 2;
        let id = &rest[start..end];
        t3::valid_id(id).then(|| id.to_owned())
    })
}

/// T3's last line, for a person, with the code taken out should T3 have echoed it.
fn last_words(output: &str, code: Option<&str>) -> String {
    let line = output
        .lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty())
        .unwrap_or("it printed nothing");
    let line = match code {
        Some(code) => line.replace(code, "[code]"),
        None => line.to_owned(),
    };

    line.chars().take(300).collect()
}

/// Ends the hub's link to the Box at `spoke_origin`. Nothing to do when there is none. Answers
/// whether it unlinked.
pub async fn unlink(hub: &BoxRecord, spoke_origin: &str) -> laravel::Result<bool> {
    let links = links(hub).await?;
    let Some(link) = links.iter().find(|link| link.leads_to(spoke_origin)) else {
        return Ok(false);
    };
    forget(hub, &link.environment_id).await?;

    Ok(true)
}

/// `t3 environment unlink` of one environment the hub's T3 links to.
pub async fn forget(hub: &BoxRecord, environment_id: &str) -> laravel::Result<()> {
    if !t3::valid_id(environment_id) {
        return Err(laravel::Error::msg(format!(
            "{} listed an environment id that is not one word",
            hub.machine
        )));
    }
    let result = sc::environment_unlink(&hub.name()?, environment_id)?.run().await?;
    if !result.successful() {
        return Err(laravel::Error::msg(format!(
            "{} did not unlink {environment_id}: {}",
            hub.machine,
            last_words(&result.output(), None)
        )));
    }

    Ok(())
}

/// Revokes the sessions the hub `hub_machine` holds on the running `spoke`, so the link ends on
/// the Box itself, whatever the hub does. Answers how many it revoked: none when there were none.
pub async fn revoke_on_box(spoke: &BoxRecord, hub_machine: &str) -> laravel::Result<usize> {
    let Some(state) = t3::read(&spoke.machine, true).await? else {
        return Err(laravel::Error::msg(format!(
            "{} did not list its T3 sessions",
            spoke.machine
        )));
    };
    let mut revoked = 0;
    for device in state
        .devices
        .iter()
        .filter(|device| is_hub_session(&device.label, hub_machine))
    {
        if t3::revoke(&spoke.machine, t3::Kind::Session, &device.id).await? {
            revoked += 1;
        }
    }

    Ok(revoked)
}

/// Ends every link of the hub's T3 to a Box named in `machines`, and answers how many it ended.
/// A link it cannot end is logged and the rest are still ended. An error only when the hub's
/// links could not be read.
pub async fn forget_links_to(hub: &BoxRecord, machines: &[&str]) -> laravel::Result<usize> {
    let mut forgotten = 0;
    for link in links(hub).await? {
        if !machines.iter().any(|machine| link.names(machine)) {
            continue;
        }
        match forget(hub, &link.environment_id).await {
            Ok(()) => forgotten += 1,
            Err(error) => {
                tracing::warn!(hub = %hub.machine, environment = %link.environment_id, %error, "a T3 hub did not unlink a Box");
            }
        }
    }

    Ok(forgotten)
}

/// The Boxes of `owner` other than `hub`, by machine: the only Boxes the Kitchen links into it.
pub async fn spokes_of(owner: u64, hub: &BoxRecord) -> laravel::Result<Vec<String>> {
    Ok(BoxRecord::query()
        .filter(BoxRecord::user_id.eq(owner) & BoxRecord::id.ne(hub.id) & BoxRecord::kind.ne(LINK_KIND))
        .get()
        .await?
        .into_iter()
        .map(|record| record.machine)
        .collect())
}

/// Ends the link of the launcher's hub to `spoke` while the Box still answers, so its session
/// there ends too: the delete of a Box (#445). Only the launcher's hub can hold one, because the
/// Kitchen links only a person's own Boxes into their hub. A hub that is not running is not
/// started. Answers the line for the delete's log, if there is one.
pub async fn unlink_from_hub(spoke: &BoxRecord) -> laravel::Result<Option<String>> {
    let Some(hub) = T3Hub::first_where(T3Hub::user_id.eq(spoke.user_id)).await? else {
        return Ok(None);
    };
    if hub.box_id == spoke.id {
        return Ok(None);
    }
    let Some(hub_box) = BoxRecord::find(hub.box_id).await? else {
        return Ok(None);
    };
    let Ok(machines) = sc::machines().await else {
        return Ok(Some(format!(
            "!! Sandcastle did not answer, so the T3 hub {} was not asked to unlink the Box",
            hub_box.machine
        )));
    };
    if !running(&machines, &hub_box.machine) {
        return Ok(None);
    }

    Ok(match forget_links_to(&hub_box, &[&spoke.machine]).await? {
        0 => None,
        _ => Some(format!("unlinked from the T3 hub {}", hub_box.machine)),
    })
}

/// The sweep (#445): for each running hub, a link to a Box of the hub's owner whose Machine
/// Sandcastle no longer lists is unlinked, and when the owner left the organization every link
/// to their Boxes is revoked on the Box and unlinked. A link to anything else is the owner's own
/// doing and is left alone. A hub that is not its owner's alone links nothing and is reported.
/// When the membership cannot be decided, nothing changes for it. A failed `sc ls` ends the
/// sweep before anything changes.
pub async fn sweep() -> laravel::Result<()> {
    let hubs = T3Hub::query().get().await?;
    if hubs.is_empty() {
        return Ok(());
    }
    let machines = sc::machines().await?;
    let records = BoxRecord::query().get().await?;
    for hub in hubs {
        if let Err(error) = sweep_hub(&hub, &records, &machines).await {
            tracing::warn!(hub = hub.box_id, %error, "the T3 hub sweep could not read or change a hub");
        }
    }

    Ok(())
}

async fn sweep_hub(hub: &T3Hub, records: &[BoxRecord], machines: &[Machine]) -> laravel::Result<()> {
    let Some(hub_box) = records.iter().find(|record| record.id == hub.box_id) else {
        return Ok(());
    };
    if !may_be_hub(hub.user_id, hub_box) {
        tracing::warn!(hub = %hub_box.machine, "{}", not_private(&hub_box.machine));
        return Ok(());
    }
    if !running(machines, &hub_box.machine) {
        return Ok(());
    }
    let Some(owner) = User::find(hub.user_id).await? else {
        return Ok(());
    };
    let spokes: Vec<(PeerLink, &BoxRecord)> = links(hub_box)
        .await?
        .into_iter()
        .filter_map(|link| {
            let spoke = records
                .iter()
                .filter(|record| record.user_id == owner.id && record.id != hub_box.id)
                .find(|record| link.names(&record.machine))?;
            Some((link, spoke))
        })
        .collect();
    if spokes.is_empty() {
        return Ok(());
    }
    // The spokes are the owner's own Boxes, and the launcher reaches their own Box while they
    // are a member, so reach is the membership: asked without a token, as a Box's renewal asks.
    let left = match membership::standing(&owner).await {
        Ok(Standing::Left) => true,
        Ok(Standing::Served) => false,
        Ok(Standing::Refused(error)) | Err(error) => {
            tracing::info!(hub = %hub_box.machine, %error, "the T3 hub sweep could not decide its owner's membership");
            false
        }
    };

    for (link, spoke) in spokes {
        let listed = machines.iter().any(|machine| machine.name == spoke.machine);
        if listed && !left {
            continue;
        }
        if left && running(machines, &spoke.machine) {
            match revoke_on_box(spoke, &hub_box.machine).await {
                Ok(revoked) => {
                    tracing::info!(hub = %hub_box.machine, spoke = %spoke.machine, revoked, "revoked a hub's sessions on a Box of an owner who left");
                }
                Err(error) => {
                    tracing::warn!(hub = %hub_box.machine, spoke = %spoke.machine, %error, "could not revoke a hub's sessions on a Box");
                }
            }
        }
        match forget(hub_box, &link.environment_id).await {
            Ok(()) => {
                tracing::info!(hub = %hub_box.machine, spoke = %spoke.machine, left, "unlinked a Box from its owner's T3 hub");
            }
            Err(error) => {
                tracing::warn!(hub = %hub_box.machine, spoke = %spoke.machine, %error, "the T3 hub sweep could not unlink a Box");
            }
        }
    }

    Ok(())
}

fn running(machines: &[Machine], name: &str) -> bool {
    machines
        .iter()
        .any(|machine| machine.name == name && machine.state == MachineState::Running)
}

/// Whether a session's client label is the hub's. The hub's T3 names itself by its own hostname,
/// which is the Box's name, alone or with a domain.
pub fn is_hub_session(label: &str, hub_machine: &str) -> bool {
    label.strip_prefix(HUB_SESSION).is_some_and(|host| {
        host == hub_machine || host.strip_prefix(hub_machine).is_some_and(|rest| rest.starts_with('.'))
    })
}

fn first_label(url: &str) -> Option<&str> {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let host = rest.split(['/', ':', '?', '#']).next()?;
    host.split('.').next().filter(|label| !label.is_empty())
}

fn same_origin(url: &str, origin: &str) -> bool {
    url.trim_end_matches('/')
        .eq_ignore_ascii_case(origin.trim_end_matches('/'))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = r#"[
        {"environmentId":"env-a","label":"a.boxes.example","urls":["https://bob-kitchen-1.boxes.example.dev/"],"access":"auto-accept-edits","linkedAt":"2026-12-17T10:00:00Z","expiresAt":"2027-01-16T10:00:00Z","lastReachedAt":null,"lastError":null,"status":"reachable"},
        {"environmentId":"env-b","label":"b","urls":["https://bob-kitchen-2.boxes.example.dev"],"status":"unreachable","lastError":"did not answer at http://127.0.0.1:4804"},
        {"environmentId":"env-c","label":"c","urls":["https://bob-kitchen-3.boxes.example.dev"],"status":"reachable","lastError":"The linked environment no longer accepts this link. It may have been revoked there; link it again."},
        {"environmentId":"env-d","label":"d","urls":["https://bob-kitchen-4.boxes.example.dev"],"status":"probing"}
    ]"#;

    #[test]
    fn reads_t3s_list_and_nothing_else() {
        let links = parse_links(LIST).unwrap();
        assert_eq!(links.len(), 4);
        assert_eq!(links[0].environment_id, "env-a");
        assert_eq!(links[0].status, PeerStatus::Reachable);
        assert_eq!(links[0].last_error, None);
        assert_eq!(links[3].status, PeerStatus::Other);

        assert_eq!(parse_links("[]"), Some(vec![]));
        assert_eq!(parse_links("some banner\n[]\n"), Some(vec![]));
        assert_eq!(parse_links("No linked environments."), None);
        assert_eq!(parse_links("[{\"label\":\"no id\"}]"), None);
    }

    #[test]
    fn a_box_stands_where_its_address_is_in_the_list() {
        let links = parse_links(LIST).unwrap();
        let at = |n: u8| state_of(&links, &format!("https://bob-kitchen-{n}.boxes.example.dev"));

        assert_eq!(
            at(1),
            HubLink::Linked {
                environment_id: "env-a".into()
            }
        );
        assert_eq!(
            at(2),
            HubLink::Waiting {
                environment_id: "env-b".into()
            }
        );
        assert!(matches!(at(3), HubLink::Broken { ref environment_id, .. } if environment_id == "env-c"));
        assert_eq!(
            at(4),
            HubLink::Linked {
                environment_id: "env-d".into()
            }
        );
        assert_eq!(at(5), HubLink::NotLinked);
        assert_eq!(
            state_of(&links, "HTTPS://BOB-KITCHEN-1.boxes.example.dev/"),
            HubLink::Linked {
                environment_id: "env-a".into()
            }
        );
        assert_eq!(
            state_of(&[], "https://bob-kitchen-1.boxes.example.dev"),
            HubLink::NotLinked
        );
    }

    #[test]
    fn reads_the_environment_id_t3_linked_under() {
        assert_eq!(
            parse_linked(
                "Linked bob-kitchen-2.boxes.example.dev (f8c35c1e-77aa-4b1e-9d1c-0d3c2a1b9e10) with auto-accept-edits access, until 2027-01-16.\n"
            )
            .as_deref(),
            Some("f8c35c1e-77aa-4b1e-9d1c-0d3c2a1b9e10")
        );
        assert_eq!(
            parse_linked("note\nLinked a (b) c (env_9) with read-only access, until 2027-01-16.").as_deref(),
            Some("env_9")
        );
        for output in [
            "",
            "Linked environments is off on this machine. Turn it on in Settings → Labs.",
            "Linked x ($(id)) with full-access access",
            "Linked x () with full-access access",
        ] {
            assert_eq!(parse_linked(output), None, "{output}");
        }
    }

    #[test]
    fn the_code_is_the_links_token_and_never_in_t3s_words() {
        assert_eq!(
            code_of("https://box.example.dev/pair#token=abc123").as_deref(),
            Some("abc123")
        );
        assert_eq!(code_of("https://box.example.dev/pair#token="), None);
        assert_eq!(code_of("https://box.example.dev/pair"), None);

        let words = last_words("checking\nThe pairing code abc123 is spent.\n\n", Some("abc123"));
        assert_eq!(words, "The pairing code [code] is spent.");
        assert!(!words.contains("abc123"));
        assert_eq!(last_words("", Some("abc123")), "it printed nothing");
    }

    #[test]
    fn a_link_names_a_box_by_its_hostnames_first_label() {
        let links = parse_links(LIST).unwrap();
        assert!(links[0].names("bob-kitchen-1"));
        assert!(!links[0].names("bob-kitchen"));
        assert!(!links[0].names("boxes"));
        assert_eq!(first_label("https://bob-1.example.dev:8443/x"), Some("bob-1"));
        assert_eq!(first_label("https:///"), None);
    }

    #[test]
    fn a_hubs_session_is_known_by_its_hostname() {
        assert!(is_hub_session("T3 Code · bob-hub-1", "bob-hub-1"));
        assert!(is_hub_session("T3 Code · bob-hub-1.boxes.moyn", "bob-hub-1"));
        assert!(!is_hub_session("T3 Code · bob-hub-10.boxes.moyn", "bob-hub-1"));
        assert!(!is_hub_session("Chrome on Linux", "bob-hub-1"));
        assert!(!is_hub_session("T3 Code · other", "bob-hub-1"));
    }

    #[test]
    fn a_refusal_says_why_without_a_code() {
        assert_eq!(
            LinkRefusal::NoHttpsOrigin("bob-kitchen-2".into()).message(),
            "bob-kitchen-2 has no HTTPS address, and T3 links only over HTTPS: the Launch Project needs a Project Domain."
        );
        assert_eq!(
            LinkRefusal::Refused("is plain http".into()).message(),
            "T3 on the hub did not link: is plain http"
        );
    }
}
