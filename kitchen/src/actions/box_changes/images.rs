//! The image history (#576, part 4): each build of the Box image and of the Repository images of
//! the Boxes shown, newest first, with what moved since the build before it, old to new, and the
//! release notes between. Reads `image_builds`, the last read's note and the release cache: no
//! `sc`, no GitHub.

use std::collections::BTreeMap;

use laravel::time::Timestamp;
use serde::Serialize;

use super::sources;
use super::upstream::Known;
use crate::actions::box_images;
use crate::models::{ImageBuild, ImageKind};

/// Builds shown per image.
const BUILDS_SHOWN: usize = 8;
/// Releases shown per move, newest first.
const RELEASES_SHOWN: usize = 5;
/// A release's notes are cut to this many characters. Untrusted text.
const NOTES_SHOWN: usize = 1_500;

#[derive(Debug, Clone, Serialize)]
pub struct ImageHistory {
    /// The Box image's builds, newest first.
    pub box_image: Vec<Build>,
    /// The Repository images of the repositories of the Boxes shown.
    pub repositories: Vec<RepositoryHistory>,
    /// When the Launch Project's images were last read; `None`: never.
    pub read_at: Option<Timestamp>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RepositoryHistory {
    /// `owner/name`, as the Boxes shown name it.
    pub repository: String,
    pub builds: Vec<Build>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Build {
    /// `kitchen-box-<UTC time>` or `kitchen-repo-<owner>-<repo>-<UTC time>`.
    pub alias: String,
    pub fingerprint: String,
    pub built_at: Timestamp,
    /// A Launch creates a new Box from this build now (the last read said so).
    pub in_use: bool,
    /// When the Launch Project stopped listing it.
    pub gone_at: Option<Timestamp>,
    /// Whether its tool versions were recorded: a build from before #576 has none.
    pub recorded: bool,
    /// The tools that moved since the build before it, both recorded; empty when either is not.
    pub moves: Vec<Move>,
    /// The build `moves` counts from; `None` for the oldest shown, or one before it unrecorded.
    pub since: Option<String>,
}

/// One tool from the build before to this one.
#[derive(Debug, Clone, Serialize)]
pub struct Move {
    pub key: String,
    pub label: String,
    /// `None`: not in the build before.
    pub from: Option<String>,
    /// `None`: not in this build.
    pub to: Option<String>,
    /// The releases after `from` up to `to`, newest first, at most [`RELEASES_SHOWN`].
    pub releases: Vec<ReleaseNote>,
    /// How many releases there are in all between the two.
    pub releases_total: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct ReleaseNote {
    pub version: String,
    pub url: String,
    pub published_at: Option<String>,
    /// Untrusted text from the tool's repository, cut to [`NOTES_SHOWN`] characters.
    pub notes: String,
}

/// The history for the repositories `shown` (GitHub's id and `owner/name`) of the Boxes the person
/// sees: no other repository's image is named.
pub async fn history(shown: &[(u64, String)]) -> laravel::Result<ImageHistory> {
    let note = box_images::read_note().await;
    let known = Known::read(&[], true).await?;
    let rows = ImageBuild::query().get().await?;

    let mut box_rows: Vec<&ImageBuild> = rows.iter().filter(|row| row.kind == ImageKind::Box).collect();
    let box_image = builds(&mut box_rows, note.fingerprint.as_deref(), &known);

    let mut names: BTreeMap<u64, &str> = BTreeMap::new();
    for (id, name) in shown {
        names.entry(*id).or_insert(name);
    }
    let repositories = names
        .into_iter()
        .filter_map(|(id, name)| {
            let mut of: Vec<&ImageBuild> = rows
                .iter()
                .filter(|row| row.kind == ImageKind::Repository && row.repository_id == Some(id))
                .collect();
            (!of.is_empty()).then(|| RepositoryHistory {
                repository: name.to_owned(),
                builds: builds(&mut of, note.repository_images.get(&id).map(String::as_str), &known),
            })
        })
        .collect();

    Ok(ImageHistory {
        box_image,
        repositories,
        read_at: note.read_at,
    })
}

/// The newest [`BUILDS_SHOWN`] of one image's rows, each with its moves from the one before.
fn builds(rows: &mut [&ImageBuild], in_use: Option<&str>, known: &Known) -> Vec<Build> {
    rows.sort_by_key(|row| row.built_at);
    let tools =
        |row: &ImageBuild| -> Option<BTreeMap<String, String>> { serde_json::from_str(row.tools.as_deref()?).ok() };
    let mut shown: Vec<Build> = rows
        .iter()
        .enumerate()
        .map(|(at, row)| {
            let now = tools(row);
            let before = at.checked_sub(1).map(|at| rows[at]);
            let was = before.and_then(|before| tools(before));
            let moves = match (&was, &now) {
                (Some(was), Some(now)) => moves(was, now, known),
                _ => Vec::new(),
            };
            Build {
                alias: row.alias.clone(),
                fingerprint: row.fingerprint.clone(),
                built_at: row.built_at,
                in_use: in_use == Some(row.fingerprint.as_str()),
                gone_at: row.gone_at,
                recorded: now.is_some(),
                since: before
                    .filter(|_| was.is_some() && now.is_some())
                    .map(|before| before.alias.clone()),
                moves,
            }
        })
        .collect();
    shown.reverse();
    shown.truncate(BUILDS_SHOWN);
    shown
}

/// Each tool whose version differs between two builds, in the order of the Box image's tools, then
/// any other by name.
pub fn moves(was: &BTreeMap<String, String>, now: &BTreeMap<String, String>, known: &Known) -> Vec<Move> {
    let mut keys: Vec<&String> = was.keys().chain(now.keys()).collect();
    keys.sort_by_key(|key| {
        (
            sources::tools()
                .iter()
                .position(|tool| &tool.mise == *key)
                .unwrap_or(usize::MAX),
            (*key).clone(),
        )
    });
    keys.dedup();
    keys.into_iter()
        .filter(|key| was.get(*key) != now.get(*key))
        .map(|key| {
            let tool = sources::tools().iter().find(|tool| &tool.mise == key);
            let (from, to) = (was.get(key).cloned(), now.get(key).cloned());
            let all = match (tool.and_then(|tool| tool.repo.as_deref()), to.as_deref()) {
                (Some(repo), Some(to)) => match to.parse() {
                    Ok(to) => known.between(repo, from.as_deref().and_then(|from| from.parse().ok()), to),
                    Err(_) => Vec::new(),
                },
                _ => Vec::new(),
            };
            Move {
                key: key.clone(),
                label: tool.map_or_else(|| key.clone(), |tool| tool.label.clone()),
                releases_total: all.len(),
                releases: all
                    .into_iter()
                    .take(RELEASES_SHOWN)
                    .map(|release| ReleaseNote {
                        version: String::from(release.version),
                        url: release.url,
                        published_at: release.published_at,
                        notes: release.notes.chars().take(NOTES_SHOWN).collect(),
                    })
                    .collect(),
                from,
                to,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
    }

    #[test]
    fn a_move_is_old_to_new_per_tool_in_the_image_s_order_and_only_what_differs() {
        let was = map(&[
            ("codex", "0.174.0"),
            ("node", "24.20.0"),
            ("gh", "2.83.0"),
            ("gone", "1"),
        ]);
        let now = map(&[
            ("codex", "0.180.0"),
            ("node", "24.20.0"),
            ("gh", "2.84.0"),
            ("aqua:herdrdev/herdr", "0.5.1"),
        ]);
        let found = moves(&was, &now, &Known::default());
        let named: Vec<(&str, Option<&str>, Option<&str>)> = found
            .iter()
            .map(|m| (m.key.as_str(), m.from.as_deref(), m.to.as_deref()))
            .collect();
        assert_eq!(
            named,
            [
                ("codex", Some("0.174.0"), Some("0.180.0")),
                ("gh", Some("2.83.0"), Some("2.84.0")),
                ("aqua:herdrdev/herdr", None, Some("0.5.1")),
                ("gone", Some("1"), None),
            ]
        );
        assert_eq!(found[0].label, "Codex");
        assert_eq!(found[3].label, "gone");
    }
}
