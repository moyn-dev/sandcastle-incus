//! What a Box has, as `box_state.py` reports it, and the last report of each Box, kept in
//! `box_states` so a stopped Box shows what it had and when.

use std::collections::BTreeMap;

use laravel::time::{SignedDuration, Timestamp, ToSpan};
use serde::{Deserialize, Serialize};

use crate::actions::sc;
use crate::actions::t3_version::Version;
use crate::models::{BoxRecord, RecordedState};

/// The script, as the Kitchen sends it to a Box. It reads and changes nothing.
pub const SCRIPT: &str = include_str!("../box_state.py");

/// The tick asks for the state with T3's at most this often for a Box whose state is kept.
pub const READ_EVERY: SignedDuration = SignedDuration::from_secs(300);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Harness {
    Claude,
    Codex,
    Agy,
}

impl Harness {
    pub const ALL: [Self; 3] = [Self::Claude, Self::Codex, Self::Agy];

    pub fn label(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
            Self::Agy => "agy",
        }
    }
}

/// What a Box said of itself. Every part it could not read is empty or `None`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BoxState {
    /// The agent CLIs on the Box.
    #[serde(default)]
    pub agents: Vec<Harness>,
    /// mise's tools and their versions. `None`: mise did not answer.
    #[serde(default)]
    pub tools: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub plugins: Plugins,
    /// `~/.kitchen-setup/plugins`: each file's first line.
    #[serde(default)]
    pub records: BTreeMap<String, String>,
    /// The files the last Launch sent (`~/.kitchen-setup/box/`), by path, with their digests.
    #[serde(default)]
    pub sent: BTreeMap<String, String>,
    /// Whether a Launch ever ran `box.sh` here.
    #[serde(default)]
    pub launched: bool,
    /// The repository's `kitchen-setup.toml` as the last Launch read it.
    #[serde(default)]
    pub setup: Option<String>,
    /// The Kitchen's skills on the Box, per harness.
    #[serde(default)]
    pub skills: BTreeMap<Harness, BTreeMap<String, SkillCopy>>,
    /// The copies of a skill set's skills that someone changed after the Launch put them there.
    #[serde(default)]
    pub changed: BTreeMap<Harness, Vec<ChangedSkill>>,
    /// The T3 that answers now.
    #[serde(default)]
    pub t3_running: Option<String>,
    /// The agent CLIs the running T3 starts whatever mise names, by mise name: the install dirs before mise's shims
    /// on T3's `PATH`, which a T3 started through its shim has. Empty for one `box.sh serve` started from its real
    /// paths; `None` when the Box did not say.
    #[serde(default)]
    pub t3_agents: Option<BTreeMap<String, String>>,
    /// `~/.kitchen-setup/packs.json`: the packs someone turned on or off on this Box with
    /// `sc-skills`, which win over `[agents] plugins`. A pack not named follows the default.
    #[serde(default, deserialize_with = "choices")]
    pub packs: BTreeMap<String, Choice>,
    /// What T3's provider caches (`~/.t3/caches/*.json`) say of the models that wait for a newer
    /// agent CLI (#576). `None`: a state kept before the Box said it; empty: no cache was read.
    #[serde(default, deserialize_with = "waiting")]
    pub waiting_models: Option<Vec<WaitingProvider>>,
}

/// One provider of T3 and the models it says need a newer version of its CLI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitingProvider {
    /// The cache file's name, such as `codex`.
    pub provider: String,
    /// The CLI's version T3 found when it last checked.
    #[serde(default)]
    pub version: Option<String>,
    /// When T3 last checked, as T3 wrote it: T3 writes the file when it starts or on Refresh.
    #[serde(default)]
    pub checked_at: Option<String>,
    #[serde(default)]
    pub models: Vec<WaitingModel>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitingModel {
    pub slug: String,
    pub name: String,
    pub min_version: String,
}

/// The providers the Box said, each on its own: a bad one is left out, never the whole state.
fn waiting<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<Vec<WaitingProvider>>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    let serde_json::Value::Array(entries) = value else {
        return Ok(None);
    };
    Ok(Some(
        entries
            .into_iter()
            .filter_map(|entry| serde_json::from_value(entry).ok())
            .collect(),
    ))
}

/// A choice made on the Box with `sc-skills on|off <pack>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Choice {
    On,
    Off,
}

impl Choice {
    pub fn word(self) -> &'static str {
        match self {
            Self::On => "on",
            Self::Off => "off",
        }
    }
}

/// The choices the Box wrote, each value on its own: one that is not `on` or `off`, or a part that
/// is no object, is left out, never the whole state.
fn choices<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<BTreeMap<String, Choice>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    let serde_json::Value::Object(map) = value else {
        return Ok(BTreeMap::new());
    };
    Ok(map
        .into_iter()
        .filter_map(|(pack, choice)| Some((pack, serde_json::from_value(choice).ok()?)))
        .collect())
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Plugins {
    /// Claude Code's plugins by `plugin@marketplace`.
    #[serde(default)]
    pub claude: Option<BTreeMap<String, Option<String>>>,
    /// Codex's plugins by `marketplace/plugin`, the newest version cached.
    #[serde(default)]
    pub codex: Option<BTreeMap<String, String>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SkillCopy {
    /// Each file but the markers, by path, with its digest.
    pub files: BTreeMap<String, String>,
    /// Whether it carries `.sc-skill-version`: a copy `sc skill install` or a Launch put there.
    #[serde(default)]
    pub managed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChangedSkill {
    pub set: String,
    pub skill: String,
}

impl BoxState {
    /// The JSON of the script's line `Box: `. `None` for anything else.
    pub fn parse(output: &str) -> Option<Self> {
        let line = output.lines().find_map(|line| line.strip_prefix("Box: "))?;
        serde_json::from_str(line).ok()
    }

    pub fn has(&self, harness: Harness) -> bool {
        self.agents.contains(&harness)
    }

    /// The agent CLIs the running T3 keeps at a version older than the one installed: only a T3 restart moves them.
    pub fn t3_older_agents(&self) -> Vec<OlderAgent> {
        let (Some(pinned), Some(tools)) = (&self.t3_agents, &self.tools) else {
            return Vec::new();
        };
        let older = |running: &str, installed: &str| match (running.parse::<Version>(), installed.parse::<Version>()) {
            (Ok(running), Ok(installed)) => running < installed,
            _ => running != installed,
        };
        T3_AGENTS
            .iter()
            .filter_map(|&(mise, name)| {
                let running = pinned.get(mise)?;
                let installed = tools.get(mise)?;
                older(running, installed).then(|| OlderAgent {
                    name: name.to_owned(),
                    running: running.clone(),
                    installed: installed.clone(),
                })
            })
            .collect()
    }
}

/// The agent CLIs `box_state.py` reads from T3's `PATH`, by mise name, with the name a person knows.
const T3_AGENTS: &[(&str, &str)] = &[
    ("codex", "Codex"),
    ("claude", "Claude Code"),
    ("github:google-antigravity/antigravity-cli", "agy"),
];

/// An agent CLI the running T3 starts at `running` while `installed` is newer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OlderAgent {
    pub name: String,
    pub running: String,
    pub installed: String,
}

impl OlderAgent {
    /// `Codex 0.174.0, 0.180.0 is installed` joined for several.
    pub fn phrase(agents: &[Self]) -> String {
        agents
            .iter()
            .map(|agent| format!("{} {}, {} is installed", agent.name, agent.running, agent.installed))
            .collect::<Vec<_>>()
            .join("; ")
    }
}

/// A state with the time the Box said it.
#[derive(Debug, Clone, PartialEq)]
pub struct Observed {
    pub state: BoxState,
    pub observed_at: Timestamp,
}

/// The prelude a shell script runs to print the state, for `t3.sh` and alone.
pub fn prelude() -> String {
    let names = super::kitchen_skill_names().join(" ");
    format!("kitchen_skills='{names}' python3 - <<'KITCHEN_BOX_STATE' 2>/dev/null || true\n{SCRIPT}KITCHEN_BOX_STATE\n")
}

/// The state of a running Box, asked now. `None` when the Box did not answer. Connecting starts
/// a stopped Box, so the caller knows it runs. `bash -c`, not `bash -s`: the script is Python on
/// stdin, and the Launch's own `bash -s` commands stay the only ones.
pub async fn read(machine: &str) -> laravel::Result<Option<BoxState>> {
    let names = super::kitchen_skill_names().join(" ");
    let command = format!(
        "bash -c '[ -r \"$HOME/.kitchen-setup/shell.sh\" ] && . \"$HOME/.kitchen-setup/shell.sh\"; kitchen_skills=\"{names}\" exec python3 -'"
    );
    let result = sc::connect(&machine.parse()?, &command)?
        .input(SCRIPT)
        .timeout(30.seconds())
        .run()
        .await;
    Ok(match result {
        Ok(result) => BoxState::parse(&result.output()),
        Err(_) => None,
    })
}

/// The Box's last state, when it ever said one.
pub async fn last(record: &BoxRecord) -> laravel::Result<Option<Observed>> {
    let Some(row) = RecordedState::query()
        .filter(RecordedState::box_id.eq(record.id))
        .first()
        .await?
    else {
        return Ok(None);
    };
    Ok(serde_json::from_str(&row.state).ok().map(|state| Observed {
        state,
        observed_at: row.observed_at,
    }))
}

fn asked_key(record: &BoxRecord) -> String {
    format!("box_state:asked:{}:{}", record.id, record.launched_at)
}

/// The tick asked for the state now. A Box that gives none, because it timed out or has no
/// `python3`, is then not asked again on every tick, which would cost each tick its longer budget.
pub async fn asked(record: &BoxRecord) -> laravel::Result<()> {
    laravel::cache::store("database")?
        .put(&asked_key(record), &true, READ_EVERY)
        .await
}

/// Whether the tick should ask for the state with T3's this time.
pub async fn due(record: &BoxRecord) -> laravel::Result<bool> {
    let store = laravel::cache::store("database")?;
    if store.get::<bool>(&asked_key(record)).await.unwrap_or(None).is_some() {
        return Ok(false);
    }
    let row = RecordedState::query()
        .filter(RecordedState::box_id.eq(record.id))
        .first()
        .await?;
    let now = Timestamp::from(laravel::now());
    Ok(row.is_none_or(|row| row.observed_at < record.launched_at || now.duration_since(row.observed_at) >= READ_EVERY))
}

/// Keeps what the Box said, one row per Box. An upsert, so the tick and a Launch that both keep a
/// Box's first state do not collide on `box_id`.
pub async fn keep(record: &BoxRecord, state: &BoxState) -> laravel::Result<()> {
    let json = serde_json::to_string(state)?;
    let rows = laravel::model::row!([RecordedState {
        box_id: record.id,
        state: json,
        observed_at: Timestamp::from(laravel::now()),
    }]);
    RecordedState::upsert(
        rows,
        [RecordedState::box_id],
        (RecordedState::state, RecordedState::observed_at),
    )
    .await?;
    Ok(())
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_report_is_read_from_its_line_and_anything_else_is_none() {
        let state = BoxState::parse(
            "noise\nBox: {\"agents\":[\"claude\",\"agy\"],\"tools\":{\"claude\":\"2.1.336\"},\"t3_running\":\"0.1.13\"}\n",
        )
        .unwrap();
        assert!(state.has(Harness::Claude) && !state.has(Harness::Codex));
        assert_eq!(state.tools.unwrap()["claude"], "2.1.336");
        assert_eq!(state.t3_running.as_deref(), Some("0.1.13"));
        assert_eq!(BoxState::parse("Box: not json"), None);
        assert_eq!(BoxState::parse(""), None);
    }

    #[test]
    fn a_bad_choice_is_left_out_and_never_empties_the_state() {
        let state = BoxState::parse(
            r#"Box: {"agents":["claude"],"packs":{"ponytail":"off","pstack":"on","tstack":"maybe","x":1,"y":null}}"#,
        )
        .unwrap();
        assert!(state.has(Harness::Claude));
        assert_eq!(
            state.packs,
            BTreeMap::from([("ponytail".into(), Choice::Off), ("pstack".into(), Choice::On)])
        );
        for packs in ["[\"off\"]", "\"off\"", "null", "3"] {
            let state = BoxState::parse(&format!(r#"Box: {{"agents":["codex"],"packs":{packs}}}"#)).unwrap();
            assert!(state.has(Harness::Codex) && state.packs.is_empty(), "{packs}");
        }
        assert!(BoxState::parse(r#"Box: {"agents":[]}"#).unwrap().packs.is_empty());
    }

    #[test]
    fn a_bad_waiting_provider_is_left_out_and_a_state_from_before_says_none() {
        let state = BoxState::parse(
            r#"Box: {"agents":["codex"],"waiting_models":[{"provider":"codex","version":"0.174.0","models":[{"slug":"gpt-6.3-astra","name":"GPT-6.3 Astra","min_version":"0.177.3"}]},{"provider":3},"x"]}"#,
        )
        .unwrap();
        let waiting = state.waiting_models.unwrap();
        assert_eq!(waiting.len(), 1);
        assert_eq!(waiting[0].models[0].min_version, "0.177.3");
        assert_eq!(BoxState::parse(r#"Box: {"agents":[]}"#).unwrap().waiting_models, None);
    }
}
