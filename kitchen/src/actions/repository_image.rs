//! Repository images (#395): a saved disk on which a repository's setup already ran, so a new
//! Box of the repository starts with it done. A bake makes one (`launch::bake`); a Launch uses
//! it only when it hands the Box the same secrets the image may hold.
//!
//! Every image of a repository lives in the Launch Project under one stable alias,
//! `kitchen-repo-<owner>-<repo>`, which names the newest build, `kitchen-repo-<owner>-<repo>-<UTC
//! time>`. The stable alias's description is the image's metadata ([`RepositoryImage`]).

use std::collections::BTreeMap;
use std::fmt::Write as _;

use laravel::prelude::*;
use laravel::time::Timestamp;
use sha2::{Digest, Sha256};

use crate::actions::box_images;
use crate::actions::boxes::Audience;
use crate::actions::github::Repository;
use crate::actions::jobs::{self, End, Start};
use crate::actions::launch::BoxName;
use crate::actions::sc::{self, ImageAlias};
use crate::config::launch::Launch;
use crate::jobs::BakeRepositoryImage;
use crate::models::{Job, JobKind, JobState, User};

/// The first word of a Repository image's description, so no other alias passes for one.
const MARKER: &str = "kitchen-repo-image";

/// What every Repository image alias starts with.
pub const PREFIX: &str = "kitchen-repo-";

/// A Machine name holds at most 63 characters (one DNS label).
const MACHINE_NAME: usize = 63;

/// A Repository image as its stable alias's description records it: one line of
/// space-separated `key=value` after [`MARKER`]. Parsed from Incus's answer, then trusted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryImage {
    /// The stable alias, `kitchen-repo-<owner>-<repo>`.
    pub alias: String,
    /// GitHub's id of the repository the bake was for. Two repository names can come to one
    /// alias (`a.b` and `a-b`), so the id, not the alias, says whose image it is.
    pub repository: u64,
    /// The build the alias names, `<alias>-<UTC time>`.
    pub build: String,
    /// The fingerprint of the Box image (`kitchen-box-latest`) the bake started from.
    pub base: String,
    /// [`setup_hash`] of the files on the default branch at the bake.
    pub setup: String,
    /// [`secrets_hash`] of the Repository secrets the bake handed.
    pub secrets: String,
    /// The sibling repositories the bake's token reached, lower case: the image holds their
    /// clones.
    pub siblings: Vec<String>,
    /// The tool versions the bake Machine had, by mise name (#576). `None` for an image baked
    /// before they were recorded, or whose list does not parse; the image is still one.
    pub tools: Option<BTreeMap<String, String>>,
}

impl RepositoryImage {
    /// The image an alias's description records. `None` for an alias that is no Repository
    /// image, or whose description does not parse: a Launch takes that as no image.
    pub fn parse(alias: &str, description: &str) -> Option<Self> {
        let mut words = description.split_whitespace();
        if words.next() != Some(MARKER) {
            return None;
        }
        let (mut repository, mut build, mut base, mut setup, mut secrets, mut siblings, mut tools) =
            (None, None, None, None, None, None, None);
        for word in words {
            let (key, value) = word.split_once('=')?;
            let slot = match key {
                "repository" => &mut repository,
                "build" => &mut build,
                "base" => &mut base,
                "setup" => &mut setup,
                "secrets" => &mut secrets,
                "siblings" => &mut siblings,
                "tools" => &mut tools,
                // A later Kitchen may record more.
                _ => continue,
            };
            *slot = Some(value);
        }

        let hex = |value: &str| value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit());
        let build = build?;
        let (setup, secrets) = (setup?, secrets?);
        if !is_build_of(build, alias) || !hex(setup) || !hex(secrets) {
            return None;
        }
        let base = base.filter(|base| !base.is_empty() && base.bytes().all(|byte| byte.is_ascii_hexdigit()))?;
        let siblings = match siblings? {
            "-" => Vec::new(),
            listed => listed.split(',').map(str::to_ascii_lowercase).collect(),
        };
        if siblings.iter().any(String::is_empty) {
            return None;
        }

        Some(Self {
            alias: alias.to_owned(),
            repository: repository?.parse().ok()?,
            build: build.to_owned(),
            base: base.to_ascii_lowercase(),
            setup: setup.to_ascii_lowercase(),
            secrets: secrets.to_ascii_lowercase(),
            siblings,
            tools: tools.and_then(box_images::parse_tool_list),
        })
    }

    /// The description [`Self::parse`] reads back.
    pub fn description(&self) -> String {
        let siblings = if self.siblings.is_empty() {
            "-".to_owned()
        } else {
            self.siblings.join(",")
        };

        // No spaces in `tools=`, so an older Kitchen's parser, which skips a key it does not know,
        // still reads the rest.
        let tools = match &self.tools {
            Some(tools) if !tools.is_empty() => format!(
                " tools={}",
                tools
                    .iter()
                    .map(|(mise, version)| format!("{mise}@{version}"))
                    .collect::<Vec<_>>()
                    .join(",")
            ),
            _ => String::new(),
        };
        format!(
            "{MARKER} repository={} build={} base={} setup={} secrets={} siblings={siblings}{tools}",
            self.repository, self.build, self.base, self.setup, self.secrets
        )
    }
}

/// Whether the Kitchen bakes Repository images and Launches start from them.
pub fn enabled() -> bool {
    laravel::config().section::<Launch>().repository_images
}

/// Starts a bake of the repository's image on behalf of `by`, whose job it is. `None` when a
/// bake of the repository, or another job on its bake Machine, is under way. The job and its log
/// are `by`'s alone: the log names the sibling repositories the image holds.
pub async fn bake(repository: &Repository, by: &User) -> laravel::Result<Option<Job>> {
    let name = bake_machine(repository);
    let job = match jobs::start(
        JobKind::Bake,
        &name,
        repository.owner(),
        repository.name(),
        by,
        Audience::Repository,
    )
    .await?
    {
        Start::Started(job) => job,
        Start::Busy(_) => return Ok(None),
    };
    jobs::keep_for_launcher(&job).await?;
    if let Err(error) = (BakeRepositoryImage { job: job.clone() }).dispatch().await {
        jobs::end(&job, End::failed(None, "The Kitchen could not queue the bake.")).await?;
        return Err(error);
    }

    Ok(Some(job))
}

/// What a Launch of a launcher who gets the Repository secrets may start its Box from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice {
    /// The repository's image.
    Image(RepositoryImage),
    /// The Box image, with a line for the log when the repository has an image this Launch may
    /// not use.
    BoxImage(Option<String>),
}

/// The repository's image, when its alias is among `aliases`, its description parses, it was
/// baked for the repository GitHub numbers `id`, and every sibling repository it holds a clone
/// of is among `reached`, the siblings this Launch's own token reaches.
pub fn choose(aliases: &[ImageAlias], repository: &Repository, id: u64, reached: &[String]) -> Choice {
    let alias = alias_of(repository);
    let Some(found) = aliases.iter().find(|found| found.name == alias) else {
        return Choice::BoxImage(None);
    };
    let Some(image) = RepositoryImage::parse(&alias, &found.description) else {
        return Choice::BoxImage(Some(format!(
            "Repository image {alias}: its description does not say what it holds, so the Box starts from the Box image"
        )));
    };
    if image.repository != id {
        return Choice::BoxImage(Some(format!(
            "Repository image {alias}: it was baked for another repository of a similar name, so the Box starts from \
             the Box image"
        )));
    }
    let unreached: Vec<&str> = image
        .siblings
        .iter()
        .filter(|sibling| !reached.iter().any(|reached| reached.eq_ignore_ascii_case(sibling)))
        .map(String::as_str)
        .collect();
    if !unreached.is_empty() {
        return Choice::BoxImage(Some(format!(
            "Repository image {alias}: it holds {}, which this launch's token does not reach, so the Box starts from \
             the Box image",
            unreached.join(", ")
        )));
    }

    Choice::Image(image)
}

/// Why a repository's image needs a bake, as far as the Launch Project's aliases tell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outdated {
    /// No image, or one whose description does not parse or is another repository's.
    Missing,
    BoxImageMoved,
    SecretsChanged,
}

impl Outdated {
    pub fn why(self) -> &'static str {
        match self {
            Self::Missing => "there is none",
            Self::BoxImageMoved => "the Box image moved since its bake",
            Self::SecretsChanged => "a Repository secret changed since its bake",
        }
    }
}

/// The repository's image as recorded, when the aliases tell nothing against it: it is there,
/// for the repository GitHub numbers `id`, baked from the Box image the Launch Project has now and,
/// when `secrets` is given, with the Repository secrets whose hash it is. Whether the files on the
/// default branch changed is the caller's question: it takes GitHub.
pub fn recorded(
    aliases: &[ImageAlias],
    repository: &Repository,
    id: u64,
    secrets: Option<&str>,
) -> Result<RepositoryImage, Outdated> {
    let alias = alias_of(repository);
    let base_alias = laravel::config().section::<Launch>().box_image.clone();
    let image = aliases
        .iter()
        .find(|found| found.name == alias)
        .and_then(|found| RepositoryImage::parse(&alias, &found.description))
        .filter(|image| image.repository == id)
        .ok_or(Outdated::Missing)?;
    let base = aliases.iter().find(|found| found.name == base_alias);
    if base.is_some_and(|base| !base.fingerprint.eq_ignore_ascii_case(&image.base)) {
        return Err(Outdated::BoxImageMoved);
    }
    if secrets.is_some_and(|secrets| image.secrets != secrets) {
        return Err(Outdated::SecretsChanged);
    }

    Ok(image)
}

/// A repository launched this recently is baked again every day.
const DAILY_FOR_DAYS: i64 = 14;

/// A repository's images go when nobody launched it for this long.
const KEPT_FOR_DAYS: i64 = 30;

/// A repository whose last bake began this long ago is due for the next.
const BAKE_EVERY_HOURS: i64 = 24;

/// What the scheduler calls every minute: a bake of every repository a writer launched well in
/// the past 14 days whose last bake began a day ago or longer, or that has none, for the starter
/// of its newest such Launch. A Launch that failed, or a reader's, counts for nothing: without a
/// writer's Launch that went well (no App, simulated GitHub) every bake would fail at once. The bakes themselves are the times: a restart neither skips nor doubles one, and
/// a bake that failed is tried again the next day.
pub async fn bake_when_due() -> laravel::Result<()> {
    if !enabled() {
        return Ok(());
    }
    let now = Timestamp::from(laravel::now());
    let baked: Vec<String> = Job::query()
        .filter(Job::kind.eq(JobKind::Bake) & Job::created_at.gt(now - BAKE_EVERY_HOURS.hours()))
        .get()
        .await?
        .iter()
        .map(|job| format!("{}/{}", job.owner, job.repo).to_ascii_lowercase())
        .collect();
    let by_writers = Job::query()
        .filter(
            Job::kind.eq(JobKind::Launch)
                & Job::state.eq(JobState::Done)
                & Job::by_writer.eq(true)
                & Job::created_at.gt(now - (DAILY_FOR_DAYS * 24).hours()),
        )
        .order_by(Job::id.desc())
        .get()
        .await?;
    for (repository, starter) in by_repository(by_writers) {
        if baked.contains(&repository.to_string().to_ascii_lowercase()) {
            continue;
        }
        let Some(starter) = User::find(starter).await? else {
            continue;
        };
        if let Err(error) = bake(&repository, &starter).await {
            tracing::warn!(%repository, %error, "the daily bake of a Repository image did not start");
        }
    }

    Ok(())
}

/// Removes every image of a repository nobody launched in the past 30 days: its alias and its
/// builds. A repository with a bake under way keeps them. Answers how many images went, or would
/// go when `act` is false (Cleanup's report mode).
pub async fn remove_unlaunched(act: bool) -> laravel::Result<usize> {
    let now = Timestamp::from(laravel::now());
    let mut kept: Vec<String> = launched_since(now - (KEPT_FOR_DAYS * 24).hours())
        .await?
        .iter()
        .map(|(repository, _)| alias_of(repository))
        .collect();
    for baking in Job::query()
        .filter(Job::kind.eq(JobKind::Bake) & Job::state.is_in(JobState::UNFINISHED))
        .get()
        .await?
    {
        if let Some(repository) = repository_of(&baking) {
            kept.push(alias_of(&repository));
        }
    }

    // Deleting an image deletes every alias of it, so each image is removed by one of its names.
    let mut gone: Vec<&ImageAlias> = Vec::new();
    let aliases = sc::image_aliases().await?;
    for found in &aliases {
        let unlaunched = found.name.starts_with(PREFIX) && !kept.iter().any(|alias| belongs_to(&found.name, alias));
        if unlaunched && !gone.iter().any(|image| image.fingerprint == found.fingerprint) {
            gone.push(found);
        }
    }
    if !act {
        return Ok(gone.len());
    }
    let mut removed = 0;
    for image in gone {
        let result = sc::remove_image(&image.name)?.run().await?;
        if result.successful() {
            removed += 1;
        } else {
            tracing::warn!(image = %image.name, output = %result.error_output(), "a Repository image could not be removed");
        }
    }

    Ok(removed)
}

/// The repositories with a Launch since `since`, each once, with who started its newest one.
async fn launched_since(since: Timestamp) -> laravel::Result<Vec<(Repository, u64)>> {
    let launches = Job::query()
        .filter(Job::kind.eq(JobKind::Launch) & Job::created_at.gt(since))
        .order_by(Job::id.desc())
        .get()
        .await?;

    Ok(by_repository(launches))
}

/// The repositories of `launches`, newest first, each once, with who started its newest one.
fn by_repository(launches: Vec<Job>) -> Vec<(Repository, u64)> {
    let mut repositories: Vec<(Repository, u64)> = Vec::new();
    for launch in launches {
        let Some(repository) = repository_of(&launch) else {
            continue;
        };
        let seen = repositories.iter().any(|(known, _)| known.same_as(&repository));
        if !seen {
            repositories.push((repository, launch.user_id));
        }
    }

    repositories
}

/// A job's repository. A row whose owner and name are no repository is skipped with a warning,
/// so it keeps no other repository from its bake or its cleanup.
fn repository_of(job: &Job) -> Option<Repository> {
    match job.repository() {
        Ok(repository) => repository,
        Err(error) => {
            tracing::warn!(job = job.id, %error, "a job's repository does not parse; Repository images skip it");
            None
        }
    }
}

/// The stable alias of a repository's image: `kitchen-repo-<owner>-<repo>`, lower case, every
/// character but a letter, a digit or a dash a dash.
pub fn alias_of(repository: &Repository) -> String {
    format!("{PREFIX}{}", slug(repository))
}

/// A new build's name: the alias and the UTC time, `<alias>-YYYYMMDD-HHMMSS`.
pub fn build_of(alias: &str, at: Timestamp) -> String {
    format!("{alias}-{}", at.strftime("%Y%m%d-%H%M%S"))
}

/// Whether `name` is a build of the stable alias `alias`.
pub fn is_build_of(name: &str, alias: &str) -> bool {
    let Some(time) = name.strip_prefix(alias).and_then(|rest| rest.strip_prefix('-')) else {
        return false;
    };
    let bytes = time.as_bytes();

    bytes.len() == 15
        && bytes[8] == b'-'
        && bytes
            .iter()
            .enumerate()
            .all(|(at, byte)| at == 8 || byte.is_ascii_digit())
}

/// Whether `name` is the stable alias `alias` or one of its builds.
pub fn belongs_to(name: &str, alias: &str) -> bool {
    name == alias || is_build_of(name, alias)
}

/// The Machine a bake runs on: `bake`, the letters and digits of `<owner>-<repo>` in lower case,
/// cut to fit 63 characters, and eight hex digits of the repository's lower-case name, so two
/// repositories of similar names stay two Machines: `bakeacmefoobar1a2b3c4d`. It has no dash, and
/// every Box name has one (`BoxName::of` joins the login and the repository with it), so no Launch
/// names a bake Machine, and none adopts one that a bake left.
pub fn bake_machine(repository: &Repository) -> BoxName {
    let digest = hex(&Sha256::digest(repository.to_string().to_ascii_lowercase()));
    let letters: String = slug(repository)
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(MACHINE_NAME - "bake".len() - 8)
        .collect();

    format!("bake{letters}{}", &digest[..8])
        .parse()
        .expect("bake, letters, digits and hex, at most 63, is a Machine name")
}

/// The hash of what a repository's setup reads on the default branch: `kitchen-setup.toml`, a
/// NUL byte, then `mise.toml`. A file that is not there counts as empty.
pub fn setup_hash(kitchen_setup: Option<&str>, mise: Option<&str>) -> String {
    let mut digest = Sha256::new();
    digest.update(kitchen_setup.unwrap_or_default().as_bytes());
    digest.update([0]);
    digest.update(mise.unwrap_or_default().as_bytes());

    hex(&digest.finalize())
}

/// The hash of the Repository secrets handed to a Box: each name, NUL, its value, NUL, in the
/// order of the names. It tells that a value changed and gives away none.
pub fn secrets_hash<'a>(secrets: impl IntoIterator<Item = (&'a str, &'a str)>) -> String {
    let mut sorted: Vec<(&str, &str)> = secrets.into_iter().collect();
    sorted.sort();
    let mut digest = Sha256::new();
    for (name, value) in sorted {
        digest.update(name.as_bytes());
        digest.update([0]);
        digest.update(value.as_bytes());
        digest.update([0]);
    }

    hex(&digest.finalize())
}

fn slug(repository: &Repository) -> String {
    format!("{}-{}", repository.owner(), repository.name())
        .chars()
        .map(|c| match c.to_ascii_lowercase() {
            c @ ('a'..='z' | '0'..='9' | '-') => c,
            _ => '-',
        })
        .collect()
}

fn hex(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(text, "{byte:02x}").expect("a String takes every write");
    }

    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn acme_foo() -> Repository {
        "Acme/foo.bar".parse().unwrap()
    }

    fn image() -> RepositoryImage {
        RepositoryImage {
            alias: "kitchen-repo-acme-foo-bar".to_owned(),
            repository: 4711,
            build: "kitchen-repo-acme-foo-bar-20261215-101500".to_owned(),
            base: "0123456789ab".to_owned(),
            setup: setup_hash(Some("a"), None),
            secrets: secrets_hash([("API_KEY", "value")]),
            siblings: vec!["studio".to_owned(), "docs".to_owned()],
            tools: None,
        }
    }

    /// An image's tools (#576) read back, and an older Kitchen's parser, which knows no `tools=`,
    /// still reads the image: this is that parser's loop, which skips a key it does not know.
    #[test]
    fn the_tools_of_a_bake_read_back_and_leave_an_older_parse_as_it_was() {
        let image = RepositoryImage {
            tools: Some(BTreeMap::from([
                ("codex".to_owned(), "0.180.0".to_owned()),
                ("npm:t3".to_owned(), "0.1.17".to_owned()),
            ])),
            ..image()
        };
        let description = image.description();
        assert!(
            description.ends_with(" tools=codex@0.180.0,npm:t3@0.1.17"),
            "{description}"
        );
        assert!(!description.split(' ').any(str::is_empty));
        assert_eq!(RepositoryImage::parse(&image.alias, &description), Some(image.clone()));

        let older = description.replace(" tools=", " later=");
        assert_eq!(
            RepositoryImage::parse(&image.alias, &older),
            Some(RepositoryImage {
                tools: None,
                ..image.clone()
            }),
            "a key the parser does not know is passed over"
        );
        let bad = format!(
            "{} tools=codex@0.180.0,bad entry",
            RepositoryImage {
                tools: None,
                ..image.clone()
            }
            .description()
        );
        assert_eq!(
            RepositoryImage::parse(&image.alias, &bad).map(|parsed| parsed.tools),
            None,
            "a word without `=` is no description at all, as before"
        );
        let unparsed = format!(
            "{} tools=codex",
            RepositoryImage {
                tools: None,
                ..image.clone()
            }
            .description()
        );
        assert_eq!(
            RepositoryImage::parse(&image.alias, &unparsed).map(|parsed| parsed.tools),
            Some(None),
            "a tool list that does not parse leaves the image an image"
        );
    }

    #[test]
    fn a_description_reads_back_as_the_image_it_was_written_for() {
        let image = image();
        assert_eq!(
            RepositoryImage::parse(&image.alias, &image.description()),
            Some(image.clone())
        );

        let alone = RepositoryImage {
            siblings: Vec::new(),
            ..image
        };
        assert!(alone.description().ends_with(" siblings=-"));
        assert_eq!(RepositoryImage::parse(&alone.alias, &alone.description()), Some(alone));
    }

    #[test]
    fn a_description_that_does_not_parse_is_no_image() {
        let image = image();
        let alias = image.alias.as_str();
        let good = image.description();
        let without = |key: &str| {
            good.split(' ')
                .filter(|word| !word.starts_with(&format!("{key}=")))
                .collect::<Vec<_>>()
                .join(" ")
        };

        for broken in [
            String::new(),
            "The Box image Launches start from".to_owned(),
            good.replacen(MARKER, "kitchen-box-image", 1),
            without("repository"),
            without("build"),
            without("base"),
            without("setup"),
            without("secrets"),
            without("siblings"),
            good.replace("repository=4711", "repository=x"),
            good.replace(&image.setup, "abc"),
            good.replace("siblings=studio,docs", "siblings=studio,,docs"),
            // A build of another alias: the image would name another repository's disk.
            good.replace(&image.build, "kitchen-repo-acme-other-20261215-101500"),
            good.replace(&image.build, "kitchen-repo-acme-foo-bar-latest"),
            format!("{good} stray"),
        ] {
            assert_eq!(RepositoryImage::parse(alias, &broken), None, "{broken}");
        }
        // A key a later Kitchen adds is no reason to refuse.
        assert!(RepositoryImage::parse(alias, &format!("{good} cache=1")).is_some());
    }

    fn listed(image: &RepositoryImage) -> Vec<ImageAlias> {
        vec![
            ImageAlias {
                name: "kitchen-box-latest".to_owned(),
                fingerprint: "feed".to_owned(),
                description: String::new(),
            },
            ImageAlias {
                name: image.alias.clone(),
                fingerprint: "beef".to_owned(),
                description: image.description(),
            },
        ]
    }

    fn names(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn a_launch_takes_the_image_only_when_its_token_reaches_every_sibling_the_image_holds() {
        let image = image();
        let repository = acme_foo();

        assert_eq!(
            choose(&listed(&image), &repository, 4711, &names(&["Studio", "docs", "more"])),
            Choice::Image(image.clone())
        );
        let Choice::BoxImage(Some(why)) = choose(&listed(&image), &repository, 4711, &names(&["studio"])) else {
            panic!("a sibling the launch does not reach leaves the image out");
        };
        assert!(why.contains("it holds docs, which"), "{why}");
        assert!(matches!(
            choose(&listed(&image), &repository, 4712, &names(&["studio", "docs"])),
            Choice::BoxImage(Some(_))
        ));
        assert_eq!(
            choose(&listed(&image)[..1], &repository, 4711, &names(&["studio", "docs"])),
            Choice::BoxImage(None)
        );
        let mut garbled = listed(&image);
        garbled[1].description = "kitchen-repo-image build=nothing".to_owned();
        assert!(matches!(
            choose(&garbled, &repository, 4711, &names(&["studio", "docs"])),
            Choice::BoxImage(Some(_))
        ));
    }

    #[test]
    fn names_follow_the_repository_in_lower_case() {
        let repository = acme_foo();
        assert_eq!(alias_of(&repository), "kitchen-repo-acme-foo-bar");
        let at = Timestamp::from_second(1_797_330_900).unwrap();
        assert_eq!(
            build_of(&alias_of(&repository), at),
            format!("kitchen-repo-acme-foo-bar-{}", at.strftime("%Y%m%d-%H%M%S"))
        );
        assert!(bake_machine(&repository).as_str().starts_with("bakeacmefoobar"));
    }

    #[test]
    fn a_build_belongs_to_its_alias_and_to_no_longer_one() {
        let alias = "kitchen-repo-acme-foo";
        assert!(belongs_to(alias, alias));
        assert!(belongs_to("kitchen-repo-acme-foo-20261215-101500", alias));
        // The alias of acme/foo-bar starts with acme/foo's.
        assert!(!belongs_to("kitchen-repo-acme-foo-bar", alias));
        assert!(!belongs_to("kitchen-repo-acme-foo-bar-20261215-101500", alias));
        assert!(!belongs_to("kitchen-repo-acme-foo-20261215-10150", alias));
        assert!(!belongs_to("kitchen-repo-acme-foo-20261215x101500", alias));
    }

    #[test]
    fn a_bake_machine_name_is_cut_and_ends_with_a_hash_of_the_repository() {
        let long: Repository = format!("acme/{}", "x".repeat(70)).parse().unwrap();
        let other: Repository = format!("acme/{}y", "x".repeat(70)).parse().unwrap();
        let name = bake_machine(&long);

        assert_eq!(name.as_str().len(), 63);
        assert!(name.as_str().starts_with("bakeacmexxx"));
        assert_ne!(name, bake_machine(&other));
        // Names whose letters are the same are two Machines.
        assert_ne!(
            bake_machine(&"acme/foo-bar".parse().unwrap()),
            bake_machine(&"acme/foobar".parse().unwrap())
        );
        assert_eq!(
            bake_machine(&"Acme/Foo".parse().unwrap()),
            bake_machine(&"acme/foo".parse().unwrap())
        );
    }

    #[test]
    fn no_box_name_is_a_bake_machine_name() {
        use crate::actions::launch::LaunchTarget;

        // `BoxName::of` joins the login and the repository with a dash, whatever either is.
        for (login, repository) in [
            ("bake", "acme-foo"),
            ("bake-acme", "foo"),
            ("bake", ".acme-foo"),
            ("b", "x"),
        ] {
            let target = LaunchTarget::from_words(format!("acme/{repository}").parse().unwrap(), "repo", None).unwrap();
            for default_owner in [Some("acme"), Some("other"), None] {
                assert!(
                    BoxName::of(login, &target, default_owner)
                        .unwrap()
                        .as_str()
                        .contains('-')
                );
            }
        }
        for repository in ["acme/foo", "bake-acme/foo", "acme/.foo", "Acme/foo.bar"] {
            let name = bake_machine(&repository.parse().unwrap());
            assert!(!name.as_str().contains('-'), "{name}");
        }
    }

    #[test]
    fn the_hashes_tell_apart_what_moved_and_ignore_the_order_of_secrets() {
        assert_ne!(setup_hash(Some("ab"), Some("")), setup_hash(Some("a"), Some("b")));
        assert_eq!(setup_hash(None, None), setup_hash(Some(""), Some("")));
        assert_eq!(
            secrets_hash([("A", "1"), ("B", "2")]),
            secrets_hash([("B", "2"), ("A", "1")])
        );
        assert_ne!(secrets_hash([("A", "12")]), secrets_hash([("A1", "2")]));
        assert_ne!(secrets_hash([("A", "1")]), secrets_hash([("A", "2")]));
        assert_eq!(secrets_hash([]).len(), 64);
    }
}
