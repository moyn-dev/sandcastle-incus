//! The builds of the Box image in the Launch Project and the tool versions each was built with
//! (#576). `scripts/box-image.sh build` writes a build alias's description as
//! `kitchen-box-image tools=<mise>@<version>,…`; promote overwrites `kitchen-box-latest`'s own
//! description, so a build is found by its alias `kitchen-box-<UTC time>` and matched to
//! `KITCHEN_BOX_IMAGE` by fingerprint. Read in the background ([`refresh`], every 30 minutes and
//! `kitchen images:read`) into `image_builds`; a page reads only the table and the cache.

use std::collections::BTreeMap;

use laravel::cache;
use laravel::model::{create, update};
use laravel::time::{SignedDuration, Timestamp, ToSpan};
use serde::{Deserialize, Serialize};

use crate::actions::repository_image::{self, RepositoryImage};
use crate::actions::sc;
use crate::config::launch::Launch;
use crate::models::{ImageBuild, ImageKind};

/// What a build's description starts with.
const DESCRIBED: &str = "kitchen-box-image";
/// A build stays this long after the Launch Project stopped listing it.
const KEPT_DAYS: i64 = 365;
/// Tools named in one description at most.
const MAX_TOOLS: usize = 64;
const READ_KEY: &str = "box-images:read";

/// The last read of the Launch Project's images, and the alias Launches use then.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ReadNote {
    /// When the images were last read.
    pub read_at: Option<Timestamp>,
    /// When the last read failed, if it was after `read_at`, and why.
    pub failed_at: Option<Timestamp>,
    pub error: Option<String>,
    /// The fingerprint `KITCHEN_BOX_IMAGE` named at `read_at`.
    pub fingerprint: Option<String>,
    /// The build each repository's stable alias named at `read_at`, by GitHub's repository id: the
    /// one a Launch of the repository starts from.
    #[serde(default)]
    pub repository_images: BTreeMap<u64, String>,
}

/// A build as one read of the Launch Project found it.
struct Seen {
    alias: String,
    built_at: Timestamp,
    repository_id: Option<u64>,
    base_fingerprint: Option<String>,
    tools: Option<BTreeMap<String, String>>,
}

/// The Box image a Launch creates a new Box from, as the last read found it.
#[derive(Debug, Clone, Serialize)]
pub struct BoxImage {
    /// `KITCHEN_BOX_IMAGE`, such as `kitchen-box-latest`.
    pub alias: String,
    /// The build `alias` names: `kitchen-box-<UTC time>`. `None` when no build has its fingerprint.
    pub build: Option<String>,
    pub fingerprint: Option<String>,
    pub built_at: Option<Timestamp>,
    /// Each tool's version by mise name. `None`: not recorded for this build.
    pub tools: Option<BTreeMap<String, String>>,
    pub read_at: Option<Timestamp>,
    pub failed_at: Option<Timestamp>,
    pub error: Option<String>,
}

/// `kitchen-box-YYYYMMDD-HHMMSS`, as `box-image.sh` names a build: its UTC time.
pub fn build_time(alias: &str) -> Option<Timestamp> {
    let stamp = alias.strip_prefix("kitchen-box-")?;
    let (day, time) = stamp.split_once('-')?;
    if day.len() != 8 || time.len() != 6 || !day.bytes().chain(time.bytes()).all(|b| b.is_ascii_digit()) {
        return None;
    }
    format!(
        "{}-{}-{}T{}:{}:{}Z",
        &day[..4],
        &day[4..6],
        &day[6..],
        &time[..2],
        &time[2..4],
        &time[4..]
    )
    .parse()
    .ok()
}

/// The tools of a build's description, `kitchen-box-image tools=<mise>@<version>,…`. Anything
/// else, and a description with one bad entry, is `None`: what it names cannot be trusted.
pub fn parse_tools(description: &str) -> Option<BTreeMap<String, String>> {
    let mut words = description.split_whitespace();
    if words.next()? != DESCRIBED {
        return None;
    }
    parse_tool_list(words.find_map(|word| word.strip_prefix("tools="))?)
}

/// `<mise>@<version>,…`, the value of a description's `tools=`, as `box-image.sh` and a bake
/// write it. One bad entry, or more than [`MAX_TOOLS`], makes it `None`.
pub fn parse_tool_list(list: &str) -> Option<BTreeMap<String, String>> {
    let mut tools = BTreeMap::new();
    for entry in list.split(',').filter(|entry| !entry.is_empty()) {
        let (mise, version) = entry.rsplit_once('@')?;
        let allowed = |text: &str| {
            !text.is_empty()
                && text.len() <= 200
                && text
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b":/._@+-".contains(&b))
        };
        if !allowed(mise) || !allowed(version) || tools.len() >= MAX_TOOLS {
            return None;
        }
        tools.insert(mise.to_owned(), version.to_owned());
    }
    Some(tools)
}

/// Reads the Launch Project's images and aliases once and brings `image_builds` up to them. A
/// failure is kept with its time beside the last read, and returned.
pub async fn refresh() -> laravel::Result<usize> {
    let now = Timestamp::from(laravel::now());
    let listed = async { Ok::<_, laravel::Error>((sc::image_aliases().await?, sc::images().await?)) }.await;
    let (aliases, images) = match listed {
        Ok(listed) => listed,
        Err(error) => {
            let mut note = read_note().await;
            note.failed_at = Some(now);
            note.error = Some(cut(&error.to_string(), 300));
            keep_note(&note).await?;
            return Err(error);
        }
    };
    let in_use = laravel::config().section::<Launch>().box_image.clone();
    let fingerprint = aliases
        .iter()
        .find(|alias| alias.name == in_use)
        .map(|alias| alias.fingerprint.clone());

    let created = |fingerprint: &str| {
        images
            .iter()
            .find(|image| image.fingerprint == fingerprint)
            .map(|image| image.created_at)
    };
    let mut builds: BTreeMap<(ImageKind, String), Seen> = BTreeMap::new();
    for alias in &aliases {
        let Some(named_at) = build_time(&alias.name) else {
            continue;
        };
        builds
            .entry((ImageKind::Box, alias.fingerprint.clone()))
            .or_insert(Seen {
                alias: alias.name.clone(),
                built_at: created(&alias.fingerprint).unwrap_or(named_at),
                repository_id: None,
                base_fingerprint: None,
                tools: parse_tools(&alias.description),
            });
    }
    // A Repository image's stable alias names its newest build; its description says what it holds.
    // An older build is kept from when it was the newest: its own alias has no description.
    let mut repository_images = BTreeMap::new();
    for alias in aliases
        .iter()
        .filter(|alias| alias.name.starts_with(repository_image::PREFIX))
    {
        let Some(image) = RepositoryImage::parse(&alias.name, &alias.description) else {
            continue;
        };
        repository_images.insert(image.repository, alias.fingerprint.clone());
        builds
            .entry((ImageKind::Repository, alias.fingerprint.clone()))
            .or_insert(Seen {
                built_at: created(&alias.fingerprint).unwrap_or(now),
                alias: image.build,
                repository_id: Some(image.repository),
                base_fingerprint: Some(image.base),
                tools: image.tools,
            });
    }

    let stored = ImageBuild::query().get().await?;
    for ((kind, fingerprint), seen) in &builds {
        let tools = seen
            .tools
            .as_ref()
            .map(|tools| serde_json::to_string(tools).unwrap_or_default());
        match stored
            .iter()
            .find(|row| row.kind == *kind && &row.fingerprint == fingerprint)
        {
            Some(row) => {
                let mut row = row.clone();
                // A Repository image's build loses its description when a newer bake moves the alias:
                // what was read while it was the newest stays.
                let tools = tools.or(row.tools.clone());
                update!(row {
                    alias: seen.alias.clone(),
                    built_at: seen.built_at,
                    repository_id: seen.repository_id.or(row.repository_id),
                    base_fingerprint: seen.base_fingerprint.clone().or(row.base_fingerprint.clone()),
                    tools: tools,
                    last_seen_at: now,
                    gone_at: None::<Timestamp>,
                })
                .await?;
            }
            None => {
                create!(ImageBuild {
                    kind: *kind,
                    alias: seen.alias.clone(),
                    fingerprint: fingerprint.clone(),
                    repository_id: seen.repository_id,
                    base_fingerprint: seen.base_fingerprint.clone(),
                    built_at: seen.built_at,
                    tools: tools,
                    first_seen_at: now,
                    last_seen_at: now,
                    gone_at: None::<Timestamp>,
                })
                .await?;
            }
        }
    }
    // A Box image build is there while an alias names it; a Repository image build while its image
    // is listed, since a newer bake moves the stable alias and keeps the build for a rollback.
    let gone: Vec<u64> = stored
        .iter()
        .filter(|row| row.gone_at.is_none())
        .filter(|row| match row.kind {
            ImageKind::Box => !builds.contains_key(&(ImageKind::Box, row.fingerprint.clone())),
            ImageKind::Repository => created(&row.fingerprint).is_none(),
        })
        .map(|row| row.id)
        .collect();
    if !gone.is_empty() {
        update!(ImageBuild::query().filter(ImageBuild::id.is_in(gone)) { gone_at: Some(now) }).await?;
    }
    ImageBuild::query()
        .filter(ImageBuild::gone_at.lt(now - SignedDuration::from_hours(24 * KEPT_DAYS)))
        .delete()
        .await?;

    keep_note(&ReadNote {
        read_at: Some(now),
        failed_at: None,
        error: None,
        fingerprint,
        repository_images,
    })
    .await?;
    Ok(builds.len())
}

/// The Box image a new Box gets now, from the table and the last read: runs no `sc`.
pub async fn current() -> laravel::Result<BoxImage> {
    let note = read_note().await;
    let build = match &note.fingerprint {
        Some(fingerprint) => {
            ImageBuild::query()
                .filter(ImageBuild::kind.eq(ImageKind::Box) & ImageBuild::fingerprint.eq(fingerprint))
                .first()
                .await?
        }
        None => None,
    };
    Ok(BoxImage {
        alias: laravel::config().section::<Launch>().box_image.clone(),
        build: build.as_ref().map(|build| build.alias.clone()),
        fingerprint: note.fingerprint,
        built_at: build.as_ref().map(|build| build.built_at),
        tools: build
            .as_ref()
            .and_then(|build| serde_json::from_str(build.tools.as_deref()?).ok()),
        read_at: note.read_at,
        failed_at: note.failed_at,
        error: note.error,
    })
}

pub async fn read_note() -> ReadNote {
    let Ok(store) = cache::store("database") else {
        return ReadNote::default();
    };
    store
        .get::<ReadNote>(READ_KEY)
        .await
        .unwrap_or(None)
        .unwrap_or_default()
}

async fn keep_note(note: &ReadNote) -> laravel::Result<()> {
    cache::store("database")?.put(READ_KEY, note, 400.days()).await
}

fn cut(text: &str, chars: usize) -> String {
    text.chars().take(chars).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_build_is_named_by_its_utc_time_and_nothing_else_is_a_build() {
        assert_eq!(
            build_time("kitchen-box-20261224-143000"),
            "2026-12-24T14:30:00Z".parse().ok()
        );
        for other in [
            "kitchen-box-latest",
            "kitchen-box-2026122-143000",
            "kitchen-box-20261224-1430xx",
            "kitchen-repo-acme-foo-20261224-143000",
            "kitchen-box-20261399-143000",
        ] {
            assert_eq!(build_time(other), None, "{other}");
        }
    }

    #[test]
    fn a_description_names_its_tools_and_one_bad_entry_makes_it_none() {
        let tools = parse_tools(
            "kitchen-box-image tools=codex@0.180.0,npm:t3@0.1.17,github:moyn-dev/sandcastle-incus@0.92.0,npm:@scope/x@1.0.0",
        )
        .unwrap();
        assert_eq!(tools["codex"], "0.180.0");
        assert_eq!(tools["github:moyn-dev/sandcastle-incus"], "0.92.0");
        assert_eq!(tools["npm:@scope/x"], "1.0.0", "split at the last @");
        assert_eq!(parse_tools("kitchen-box-image tools="), Some(BTreeMap::new()));
        for bad in [
            "The Box image Launches start from",
            "kitchen-box-image",
            "kitchen-box-image tools=codex@0.1;rm",
            "kitchen-box-image tools=codex",
            "kitchen-box-image tools=<b>@1",
            "kitchen-box-image tools=codex@",
            "",
        ] {
            assert_eq!(parse_tools(bad), None, "{bad}");
        }
    }
}
