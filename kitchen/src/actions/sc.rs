//! Running `sc`, the only way the Kitchen reaches Sandcastle. Every command goes through the
//! framework's process API, so `process::fake()` answers it in tests. Each function builds one
//! `sc` command for a Box in the Launch Project; the caller sets a timeout and runs it.
//!
//! Never turn the result of a command that talks to a Box into `ProcessFailed`
//! (`ensure_successful`): that error carries the command's output, and the worker reports it to
//! the log file. A pairing link or a secret a tool echoed would go with it.

use std::env;

use laravel::prelude::*;
use laravel::process::Process;
use serde::Deserialize;

use crate::actions::boxes::T3_PORT;
use crate::actions::launch::{BoxName, HostAccess};
use crate::config::launch::Launch;

/// A Machine of the Launch Project, as `sc ls --json` lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Machine {
    pub name: String,
    pub state: MachineState,
    /// Absent while the Machine has no address.
    pub private_ip: Option<String>,
    /// Its Machine Public Hostnames, none when the Launch Project has no Project Domain.
    pub public_hostnames: Vec<String>,
    /// The port the tenant sidecar sends its derived hostname to. A Box created before the
    /// Kitchen passed `--port` has Sandcastle's default, not T3's.
    pub default_port: Option<u16>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MachineState {
    Running,
    Stopped,
}

/// `sc` did not do what was asked. `output` is what it printed, for a job's log.
#[derive(Debug, thiserror::Error)]
#[error("{what}")]
pub struct ScFailed {
    pub what: String,
    pub output: String,
}

/// The Machines of the Launch Project.
pub async fn machines() -> laravel::Result<Vec<Machine>> {
    #[derive(Deserialize)]
    struct Payload {
        listings: Vec<Listing>,
    }
    #[derive(Deserialize)]
    struct Listing {
        entries: Vec<Entry>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Entry {
        name: String,
        kind: String,
        state: Option<String>,
        #[serde(rename = "privateIP")]
        private_ip: Option<String>,
        #[serde(rename = "publicHostnames", default)]
        public_hostnames: Vec<String>,
        #[serde(rename = "defaultPort", default)]
        default_port: Option<u16>,
    }

    let project = project()?;
    let result = sc(["ls", "--json", &project]).timeout(30.seconds()).run().await?;
    if result.failed() {
        return Err(ScFailed {
            what: format!("Sandcastle did not answer `sc ls --json {project}`"),
            output: format!("{}{}", result.output(), result.error_output()),
        }
        .into());
    }
    let payload: Payload = serde_json::from_str(&result.output()).map_err(|error| ScFailed {
        what: format!("`sc ls --json {project}` did not print the listing the Kitchen reads: {error}"),
        output: String::new(),
    })?;

    Ok(payload
        .listings
        .into_iter()
        .flat_map(|listing| listing.entries)
        .filter(|entry| entry.kind == "machine")
        .map(|entry| Machine {
            name: entry.name,
            state: if entry.state.as_deref() == Some("running") {
                MachineState::Running
            } else {
                MachineState::Stopped
            },
            private_ip: entry.private_ip.filter(|ip| !ip.is_empty()),
            public_hostnames: entry.public_hostnames,
            default_port: entry.default_port,
        })
        .collect())
}

/// `sc create`: a new Machine from an image, with what it gets from its host. Its default port
/// is T3's, which the tenant sidecar serves at the Box's own hostname. A create with host
/// access that cannot start removes what it made, so it may be tried again with less.
pub fn create(name: &BoxName, image: &str, access: HostAccess) -> laravel::Result<Process> {
    let mut arguments = vec![
        "create".to_owned(),
        path(name)?,
        "--image".to_owned(),
        image.to_owned(),
        "--port".to_owned(),
        T3_PORT.to_string(),
    ];
    for (given, flag) in [
        (access.nesting, "--nesting"),
        (access.kvm, "--kvm"),
        (access.vsock, "--vsock"),
    ] {
        if given {
            arguments.push(flag.to_owned());
        }
    }

    Ok(sc(arguments).timeout(10.minutes()))
}

/// `sc start`: starts a stopped Machine.
pub fn start(name: &BoxName) -> laravel::Result<Process> {
    Ok(sc(["start".to_owned(), path(name)?]).timeout(5.minutes()))
}

/// `sc stop`: stops a running Machine; it keeps its disk.
pub fn stop(name: &BoxName) -> laravel::Result<Process> {
    Ok(sc(["stop".to_owned(), path(name)?]).timeout(5.minutes()))
}

/// `sc delete --yes`: deletes the Machine and everything on it.
pub fn delete(name: &BoxName) -> laravel::Result<Process> {
    Ok(sc(["delete".to_owned(), path(name)?, "--yes".to_owned()]).timeout(5.minutes()))
}

/// An image alias of the Launch Project, as `incus image alias list` names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageAlias {
    pub name: String,
    pub fingerprint: String,
    pub description: String,
}

/// The image aliases of the Launch Project: `sc incus image alias list` there.
pub async fn image_aliases() -> laravel::Result<Vec<ImageAlias>> {
    let result = in_project(sc([
        "incus",
        "image",
        "alias",
        "list",
        "--format",
        "csv",
        "--columns",
        "afd",
    ]))?
    .timeout(30.seconds())
    .run()
    .await?;
    if result.failed() {
        return Err(ScFailed {
            what: "Sandcastle did not list the Launch Project's image aliases".to_owned(),
            output: format!("{}{}", result.output(), result.error_output()),
        }
        .into());
    }

    Ok(result.output().lines().filter_map(image_alias).collect())
}

/// One line of `--format csv --columns afd`. Neither an alias nor a fingerprint holds a comma;
/// a description that does is quoted, with `""` for a quote.
fn image_alias(line: &str) -> Option<ImageAlias> {
    let (name, rest) = line.split_once(',')?;
    let (fingerprint, description) = rest.split_once(',').unwrap_or((rest, ""));
    let description = match description
        .strip_prefix('"')
        .and_then(|quoted| quoted.strip_suffix('"'))
    {
        Some(quoted) => quoted.replace("\"\"", "\""),
        None => description.to_owned(),
    };

    (!name.is_empty()).then(|| ImageAlias {
        name: name.to_owned(),
        fingerprint: fingerprint.to_owned(),
        description,
    })
}

/// `sc image save`: publishes the stopped Machine's disk as an image of the Launch Project under
/// `image`. An image of that alias is replaced, so a bake saves under a new name each time.
pub fn save_image(name: &BoxName, image: &str) -> laravel::Result<Process> {
    Ok(sc(["image".to_owned(), "save".to_owned(), path(name)?, image.to_owned()]).timeout(20.minutes()))
}

/// `sc image rm`: deletes the Launch Project's image of this alias.
pub fn remove_image(image: &str) -> laravel::Result<Process> {
    Ok(sc([
        "image".to_owned(),
        "rm".to_owned(),
        image.to_owned(),
        "--project".to_owned(),
        project_name()?,
    ])
    .timeout(2.minutes()))
}

/// Points the alias `alias` of the Launch Project at the image `target` in one change, with
/// `description`: a `PUT` of the alias when it exists, else a `POST` that makes it. A Launch at
/// any moment finds the old image or the new one, never none. `incus query` adds no project, so
/// the path names the Incus project: the tenant's infra project, a dash, the project.
pub async fn move_alias(alias: &str, target: &str, description: &str, exists: bool) -> laravel::Result<Process> {
    let project = format!("{}-{}", infra_project().await?, project_name()?);
    let (method, path, body) = if exists {
        (
            "PUT",
            format!("/1.0/images/aliases/{alias}?project={project}"),
            serde_json::json!({ "target": target, "description": description }),
        )
    } else {
        (
            "POST",
            format!("/1.0/images/aliases?project={project}"),
            serde_json::json!({ "name": alias, "target": target, "description": description }),
        )
    };

    Ok(in_project(sc([
        "incus".to_owned(),
        "query".to_owned(),
        "-X".to_owned(),
        method.to_owned(),
        path,
        "--data".to_owned(),
        body.to_string(),
    ]))?
    .timeout(2.minutes()))
}

/// The tenant's infra project, as `sc project list --json` names it.
async fn infra_project() -> laravel::Result<String> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Payload {
        infra_project: String,
    }

    let result = in_project(sc(["project", "list", "--json"]))?
        .timeout(30.seconds())
        .run()
        .await?;
    if result.failed() {
        return Err(ScFailed {
            what: "Sandcastle did not list the tenant's projects".to_owned(),
            output: format!("{}{}", result.output(), result.error_output()),
        }
        .into());
    }
    let payload: Payload = serde_json::from_str(&result.output()).map_err(|error| ScFailed {
        what: format!("`sc project list --json` did not name the infra project: {error}"),
        output: String::new(),
    })?;

    Ok(payload.infra_project)
}

/// A command that names no Machine runs in the Launch Project.
fn in_project(process: Process) -> laravel::Result<Process> {
    Ok(process.env("SANDCASTLE_PROJECT", project_name()?))
}

/// The Launch Project's name: the last segment of its Sandcastle Path.
fn project_name() -> laravel::Result<String> {
    let project = project()?;

    Ok(project.rsplit('/').next().unwrap_or(&project).to_owned())
}

/// `sc connect -q <box> -- <command>`: one shell command on the Box as its login user. The
/// command reaches the Box's shell as written; give stdin with `.input(..)`. With `-q` the
/// command's stdout is the Box's alone, and `sc`'s own lines are on stderr.
pub fn connect(name: &BoxName, command: &str) -> laravel::Result<Process> {
    Ok(sc([
        "connect".to_owned(),
        "-q".to_owned(),
        path(name)?,
        "--".to_owned(),
        command.to_owned(),
    ]))
}

/// `box.sh pair` on the Box: prints a new T3 pairing link, valid 15 minutes, and changes nothing
/// else. Its output holds the link's token.
pub fn pair(name: &BoxName) -> laravel::Result<Process> {
    Ok(connect(name, "bash ~/.kitchen-setup/box/box.sh pair 2>&1")?.timeout(2.minutes()))
}

/// The Box's Sandcastle Path, which is how every `sc` command names it.
pub fn path(name: &BoxName) -> laravel::Result<String> {
    Ok(format!("{}/{name}", project()?))
}

/// The Launch Project's Sandcastle Path, without a trailing slash.
pub fn project() -> laravel::Result<String> {
    let config = laravel::config();
    let project = config
        .section::<Launch>()
        .project
        .as_deref()
        .map(|project| project.trim_end_matches('/'))
        .filter(|project| !project.is_empty())
        .ok_or_else(|| {
            laravel::Error::msg("KITCHEN_LAUNCH_PROJECT is not set, so the Kitchen has no Launch Project")
        })?;

    Ok(project.to_owned())
}

/// `sc` with the environment it needs and nothing else: `APP_KEY` and the GitHub App's secret
/// stay in the Kitchen.
fn sc<I, S>(arguments: I) -> Process
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let config = laravel::config();
    let mut command = vec![config.section::<Launch>().sc_bin.clone()];
    command.extend(arguments.into_iter().map(Into::into));

    Process::new(command).without_inheriting_env().envs(kept_environment())
}

/// `sc connect` asks the Auth App's cache first and needs a person's login for it. The Kitchen's
/// user has none, its certificate is the credential, so every try would fall back to Incus and
/// write a `sc: slow connect` line into the launch log.
const CONNECT_CACHE: &str = "SANDCASTLE_CONNECT_CACHE";

fn kept_environment() -> impl Iterator<Item = (String, String)> {
    env::vars()
        .filter(|(name, _)| {
            matches!(name.as_str(), "PATH" | "HOME" | "USER" | "LOGNAME" | "LANG" | "TMPDIR")
                || (name.starts_with("SANDCASTLE_") && name != CONNECT_CACHE)
        })
        .chain([(CONNECT_CACHE.to_owned(), "0".to_owned())])
}

/// `sc connect <box>` as a command line for a terminal: the Box's login shell. The framework's
/// process API has no pty, so the web terminal runs this one itself, with the environment every
/// other `sc` call gets.
pub struct Shell {
    pub program: String,
    pub arguments: Vec<String>,
    pub environment: Vec<(String, String)>,
}

pub fn shell(name: &BoxName) -> laravel::Result<Shell> {
    let mut environment: Vec<(String, String)> = kept_environment().collect();
    environment.push(("TERM".to_owned(), "xterm-256color".to_owned()));

    Ok(Shell {
        program: laravel::config().section::<Launch>().sc_bin.clone(),
        arguments: vec!["connect".to_owned(), path(name)?],
        environment,
    })
}

#[cfg(test)]
mod tests {
    use super::{ImageAlias, image_alias};

    #[test]
    fn an_alias_line_keeps_a_quoted_description_whole() {
        assert_eq!(
            image_alias(r#"kitchen-repo-a-b,0123abcd,"x siblings=a,b ""q""""#),
            Some(ImageAlias {
                name: "kitchen-repo-a-b".to_owned(),
                fingerprint: "0123abcd".to_owned(),
                description: r#"x siblings=a,b "q""#.to_owned(),
            })
        );
        assert_eq!(
            image_alias("kitchen-box-latest,feed,"),
            Some(ImageAlias {
                name: "kitchen-box-latest".to_owned(),
                fingerprint: "feed".to_owned(),
                description: String::new(),
            })
        );
        assert_eq!(image_alias(""), None);
    }
}
