//! The Dockerfile images of the Launch Project (#472): which one each repository boots now, the
//! leases of Launches about to boot one, and the collection of those nothing needs any more.
//!
//! The Kitchen knows its own images by the description its import gives each one,
//! `kitchen-dockerfile key=<64 hex> recipe=<sha256> repository=<id> commit=<sha>`, and by their
//! aliases, which all start `kitchen-dockerfile-`. An image with any other alias, or without that
//! description, is not the Kitchen's to delete: a stock image, a Repository image of #395 or an
//! image someone else put there.

use std::collections::HashSet;

use laravel::cache;
use laravel::prelude::*;
use laravel::time::Timestamp;

use crate::actions::sc::{self, Image, ImageAlias};
use crate::models::BoxRecord;

/// The start of the description `dockerfile_image` gives each image it imports.
pub const DESCRIPTION_PREFIX: &str = "kitchen-dockerfile key=";
/// The start of every alias of a Dockerfile image.
const ALIAS_PREFIX: &str = "kitchen-dockerfile-";
const PREVIOUS_PREFIX: &str = "kitchen-dockerfile-previous-";

/// The store the leases and the collection's lock live in, which the server and every worker share.
const STORE: &str = "database";
/// The lock a lease and each deletion take, so a Launch never leases an image the collection is
/// deleting, and the collection never deletes one a Launch has leased.
const LOCK: &str = "kitchen-dockerfile-images";
/// How long a lease protects the image a Launch chose. Longer than a Launch's attempt: once its
/// Machine is created, the Box's record names the fingerprint and keeps it.
const LEASE_MINUTES: i64 = 60;
/// An image this young is not collected on the schedule: its build or its Launch may still be
/// under way.
pub const GRACE_HOURS: i64 = 6;

/// What the Kitchen's import wrote into an image's description.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Built {
    /// The full build key, 64 hex digits.
    pub key: String,
    /// The GitHub ID of the repository whose default branch it was built from.
    pub repository: String,
    /// The commit of the default branch it was built from.
    pub commit: String,
}

impl Built {
    pub fn parse(description: &str) -> Option<Self> {
        let rest = description.strip_prefix("kitchen-dockerfile ")?;
        let field = |name: &str| {
            rest.split(' ')
                .find_map(|word| word.strip_prefix(name)?.strip_prefix('='))
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        };
        let key = field("key")?;
        (key.len() == 64 && key.bytes().all(|byte| byte.is_ascii_hexdigit())).then_some(())?;

        Some(Self {
            key,
            repository: field("repository")?,
            commit: field("commit")?,
        })
    }

    /// The cache alias of this image's key.
    pub fn alias(&self) -> String {
        format!("{ALIAS_PREFIX}{}", &self.key[..32])
    }
}

/// The images and aliases of the Launch Project, read once.
#[derive(Debug, Clone, Default)]
pub struct Catalog {
    pub images: Vec<Image>,
    pub aliases: Vec<ImageAlias>,
}

/// The image a repository's newest build made: what its new Boxes boot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Current {
    pub alias: String,
    pub fingerprint: String,
    pub commit: String,
}

impl Catalog {
    pub async fn read() -> laravel::Result<Self> {
        Ok(Self {
            images: sc::images().await?,
            aliases: sc::image_aliases().await?,
        })
    }

    fn aliases_of<'a>(&'a self, fingerprint: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        self.aliases
            .iter()
            .filter(move |alias| alias.fingerprint.eq_ignore_ascii_case(fingerprint))
            .map(|alias| alias.name.as_str())
    }

    fn named(&self, alias: &str) -> Option<&Image> {
        let fingerprint = &self.aliases.iter().find(|found| found.name == alias)?.fingerprint;
        self.image(fingerprint)
    }

    pub fn image(&self, fingerprint: &str) -> Option<&Image> {
        self.images
            .iter()
            .find(|image| image.fingerprint.eq_ignore_ascii_case(fingerprint))
    }

    /// What the Kitchen's import wrote about the image of this fingerprint.
    pub fn built(&self, fingerprint: &str) -> Option<Built> {
        Built::parse(&self.image(fingerprint)?.description)
    }

    /// The newest image of the repository that its key's cache alias names now.
    pub fn current(&self, repository: &str) -> Option<Current> {
        self.images
            .iter()
            .filter_map(|image| {
                let built = Built::parse(&image.description)?;
                let alias = built.alias();
                (built.repository == repository && self.aliases_of(&image.fingerprint).any(|name| name == alias))
                    .then_some((image, built, alias))
            })
            .max_by_key(|(image, _, _)| image.created_at)
            .map(|(image, built, alias)| Current {
                alias,
                fingerprint: image.fingerprint.to_ascii_lowercase(),
                commit: built.commit,
            })
    }

    /// The Kitchen's own Dockerfile images that nothing in the catalog keeps: neither the
    /// current image of its repository nor the one before it (`-previous-`), not younger than
    /// `grace_hours`, and without an alias the Kitchen did not set. The caller still keeps those
    /// a Box's record names or a Launch has leased.
    pub fn unused(&self, now: Timestamp, grace_hours: i64) -> Vec<&Image> {
        let grace = now - grace_hours.hours();
        let mut kept: HashSet<String> = HashSet::new();
        let repositories: HashSet<String> = self
            .images
            .iter()
            .filter_map(|image| Built::parse(&image.description))
            .map(|built| built.repository)
            .collect();
        for repository in repositories {
            let Some(current) = self.current(&repository) else {
                continue;
            };
            let previous = current.alias.replacen(ALIAS_PREFIX, PREVIOUS_PREFIX, 1);
            kept.insert(current.fingerprint);
            if let Some(image) = self.named(&previous) {
                kept.insert(image.fingerprint.to_ascii_lowercase());
            }
        }

        self.images
            .iter()
            .filter(|image| {
                image.description.starts_with(DESCRIPTION_PREFIX)
                    && Built::parse(&image.description).is_some()
                    && image.created_at < grace
                    && !kept.contains(&image.fingerprint.to_ascii_lowercase())
                    && self
                        .aliases_of(&image.fingerprint)
                        .all(|name| name.starts_with(ALIAS_PREFIX))
            })
            .collect()
    }
}

/// How a Box built from a Dockerfile image stands beside its repository's newest build.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Drift {
    /// The Box runs the image its repository's new Boxes boot.
    None,
    /// The key's image was built again since: new Boxes boot another image of the same key.
    Rebuilt,
    /// The default branch builds another key now.
    KeyChanged,
    /// The Kitchen finds no image of the repository's newest build.
    Unknown,
}

pub fn drift(alias: &str, fingerprint: &str, current: Option<&Current>) -> Drift {
    match current {
        None => Drift::Unknown,
        Some(current) if current.fingerprint.eq_ignore_ascii_case(fingerprint) => Drift::None,
        Some(current) if current.alias == alias => Drift::Rebuilt,
        Some(_) => Drift::KeyChanged,
    }
}

fn lease_entry(fingerprint: &str) -> String {
    format!("kitchen-dockerfile-lease:{}", fingerprint.to_ascii_lowercase())
}

/// The fingerprint the cache alias `alias` names, leased for the Launch `job` so the collection
/// keeps it until the Box's record names it. `None` when the alias names no image: a miss.
///
/// The alias is read under the lock each deletion takes, so the image a lease protects is still
/// there when the lease is taken.
pub async fn lease(alias: &str, job: u64) -> laravel::Result<Option<String>> {
    let store = cache::store(STORE)?;
    store
        .lock(LOCK, 5.minutes())
        .block(3.minutes())
        .get(|| async {
            let Some(found) = sc::image_aliases().await?.into_iter().find(|found| found.name == alias) else {
                return Ok(None);
            };
            let fingerprint = found.fingerprint.to_ascii_lowercase();
            store
                .put(&lease_entry(&fingerprint), job, LEASE_MINUTES.minutes())
                .await?;

            Ok(Some(fingerprint))
        })
        .await
}

/// What one collection did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Collected {
    pub deleted: Vec<String>,
    pub kept: Vec<String>,
    pub failed: Vec<String>,
}

/// How a collection runs.
#[derive(Debug, Clone, Copy)]
pub struct Collect {
    /// Images younger than this many hours stay.
    pub grace_hours: i64,
    /// `false` reports what would go and deletes nothing.
    pub act: bool,
}

impl Default for Collect {
    fn default() -> Self {
        Self {
            grace_hours: GRACE_HOURS,
            act: true,
        }
    }
}

/// Deletes the Kitchen's Dockerfile images that nothing needs: not the current image of a
/// repository or the one before it, not one a Box's record names, not one a Launch has leased,
/// none younger than the grace, and never an image with an alias the Kitchen did not set. Each
/// deletion rechecks the record and the lease under the lock a lease takes. Without `act` it
/// answers what it would delete as `deleted` and deletes nothing.
pub async fn collect(how: Collect) -> laravel::Result<Collected> {
    let catalog = Catalog::read().await?;
    let now = Timestamp::from(laravel::now());
    let store = cache::store(STORE)?;
    let mut collected = Collected::default();
    for image in catalog.unused(now, how.grace_hours) {
        let fingerprint = image.fingerprint.to_ascii_lowercase();
        let outcome = store
            .lock(LOCK, 5.minutes())
            .block(3.minutes())
            .get(|| async {
                if needed(&store, &fingerprint).await? {
                    return Ok(None);
                }
                if !how.act {
                    return Ok(Some(true));
                }
                let removed = sc::remove_image(&fingerprint)?.run().await?;
                Ok(Some(removed.successful()))
            })
            .await?;
        match outcome {
            None => collected.kept.push(fingerprint),
            Some(true) => {
                tracing::info!(%fingerprint, aliases = ?catalog.aliases_of(&fingerprint).collect::<Vec<_>>(), "an unused Dockerfile image was deleted");
                collected.deleted.push(fingerprint);
            }
            Some(false) => {
                tracing::warn!(%fingerprint, "an unused Dockerfile image could not be deleted");
                collected.failed.push(fingerprint);
            }
        }
    }

    Ok(collected)
}

/// Whether a Box's record names the image or a Launch leased it.
async fn needed(store: &cache::Repository, fingerprint: &str) -> laravel::Result<bool> {
    if store.has(&lease_entry(fingerprint)).await? {
        return Ok(true);
    }
    let named = BoxRecord::query()
        .filter(BoxRecord::dockerfile_fingerprint.eq(fingerprint))
        .count()
        .await?;

    Ok(named > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const KEY_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const KEY_C: &str = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";

    fn fp(digit: char) -> String {
        digit.to_string().repeat(64)
    }

    fn at(hours_ago: i64) -> Timestamp {
        Timestamp::from_second(2_000_000_000).unwrap() - hours_ago.hours()
    }

    fn now() -> Timestamp {
        at(0)
    }

    fn image(digit: char, key: &str, repository: &str, hours_ago: i64) -> Image {
        Image {
            name: String::new(),
            fingerprint: fp(digit),
            created_at: at(hours_ago),
            description: format!("kitchen-dockerfile key={key} recipe=r repository={repository} commit=c{digit}"),
        }
    }

    fn alias(name: &str, digit: char) -> ImageAlias {
        ImageAlias {
            name: name.to_owned(),
            fingerprint: fp(digit),
            description: String::new(),
        }
    }

    fn main(key: &str) -> String {
        format!("kitchen-dockerfile-{}", &key[..32])
    }

    fn previous(key: &str) -> String {
        format!("kitchen-dockerfile-previous-{}", &key[..32])
    }

    fn unused(catalog: &Catalog) -> Vec<String> {
        let mut found: Vec<String> = catalog
            .unused(now(), GRACE_HOURS)
            .into_iter()
            .map(|image| image.fingerprint.clone())
            .collect();
        found.sort();
        found
    }

    #[test]
    fn the_description_of_the_kitchens_import_parses() {
        let built = Built::parse(&format!(
            "kitchen-dockerfile key={KEY_A} recipe=r repository=42 commit=abc"
        ))
        .unwrap();
        assert_eq!(built.repository, "42");
        assert_eq!(built.commit, "abc");
        assert_eq!(built.alias(), main(KEY_A));
        for other in [
            "",
            "kitchen-dockerfile previous",
            "kitchen-repo-image build=x",
            "kitchen-dockerfile key=abc repository=1 commit=c",
            &format!("kitchen-dockerfile key={KEY_A} commit=c"),
        ] {
            assert_eq!(Built::parse(other), None, "{other}");
        }
    }

    #[test]
    fn the_current_and_previous_images_of_each_repository_stay_and_older_ones_go() {
        let catalog = Catalog {
            images: vec![
                image('1', KEY_A, "42", 100),
                image('2', KEY_A, "42", 50),
                image('3', KEY_B, "42", 30),
                image('4', KEY_C, "7", 90),
            ],
            aliases: vec![
                alias(&previous(KEY_A), '1'),
                alias(&main(KEY_A), '2'),
                alias(&main(KEY_B), '3'),
                alias(&main(KEY_C), '4'),
            ],
        };
        // Repository 42 builds KEY_B now, so its KEY_A images go; repository 7's KEY_C stays.
        assert_eq!(unused(&catalog), [fp('1'), fp('2')]);
        assert_eq!(
            catalog.current("42"),
            Some(Current {
                alias: main(KEY_B),
                fingerprint: fp('3'),
                commit: "c3".to_owned()
            })
        );
    }

    #[test]
    fn the_image_before_a_rebuild_stays_and_one_without_an_alias_goes() {
        let catalog = Catalog {
            images: vec![
                image('1', KEY_A, "42", 100),
                image('2', KEY_A, "42", 50),
                image('3', KEY_A, "42", 30),
            ],
            aliases: vec![alias(&previous(KEY_A), '2'), alias(&main(KEY_A), '3')],
        };
        assert_eq!(unused(&catalog), [fp('1')]);
    }

    #[test]
    fn young_images_foreign_aliases_and_other_images_are_never_collected() {
        let mut stock = image('5', KEY_A, "9", 100);
        stock.description = "Sandcastle base image".to_owned();
        let catalog = Catalog {
            images: vec![
                // A candidate a build left an hour ago: its build may still verify it.
                image('1', KEY_A, "42", 1),
                // An old image someone aliased by another name, as #395 does.
                image('2', KEY_A, "42", 100),
                stock,
                // An old candidate a crash left behind.
                image('3', KEY_B, "42", 100),
            ],
            aliases: vec![
                alias(&format!("kitchen-dockerfile-candidate-{}", &KEY_A[..32]), '1'),
                alias("kitchen-repo-acme-foo", '2'),
                alias("kitchen-box-latest", '5'),
                alias(&format!("kitchen-dockerfile-candidate-{}", &KEY_B[..32]), '3'),
            ],
        };
        assert_eq!(unused(&catalog), [fp('3')]);
    }

    #[test]
    fn drift_compares_the_box_with_the_newest_build() {
        let current = Current {
            alias: main(KEY_A),
            fingerprint: fp('2'),
            commit: "c".to_owned(),
        };
        assert_eq!(drift(&main(KEY_A), &fp('2'), Some(&current)), Drift::None);
        assert_eq!(drift(&main(KEY_A), &fp('1'), Some(&current)), Drift::Rebuilt);
        assert_eq!(drift(&main(KEY_B), &fp('1'), Some(&current)), Drift::KeyChanged);
        assert_eq!(drift(&main(KEY_B), &fp('1'), None), Drift::Unknown);
    }
}
