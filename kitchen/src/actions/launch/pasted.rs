//! A Launch Target from what a person pastes: a GitHub URL, a short reference as GitHub writes
//! one in text, or a Markdown link as GitHub copies a reference.

use super::{LaunchTarget, TargetKind};
use crate::actions::github::Repository;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NotATarget {
    #[error("Paste the GitHub URL of a repository, an issue or a pull request, or a reference such as owner/repo#12.")]
    Empty,
    #[error("This is not a GitHub URL or reference of a repository, an issue or a pull request.")]
    Unrecognized,
    #[error("This URL is not on {0}, the GitHub this Kitchen uses.")]
    OtherHost(String),
}

/// What `text` names. `github_url` is GitHub's web address, whose host a pasted URL must have.
/// A reference without an owner, `repo#12` or `repo`, is in `org`. `#12` may be an issue or a
/// pull request; the issue's launch page tells them apart.
pub fn pasted(text: &str, github_url: &str, org: &str) -> Result<LaunchTarget, NotATarget> {
    let mut text = text.trim();
    if text.is_empty() {
        return Err(NotATarget::Empty);
    }
    if let Some(link) = markdown_link(text) {
        text = link;
    }

    let github_host = host_of(github_url);
    let (scheme, rest) = match text.split_once("://") {
        Some((scheme, rest)) => (Some(scheme), rest),
        None => (None, text),
    };
    if let Some(scheme) = scheme
        && !scheme.eq_ignore_ascii_case("https")
        && !scheme.eq_ignore_ascii_case("http")
    {
        return Err(NotATarget::Unrecognized);
    }
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let host = authority(host);
    let on_github = host == github_host || host.strip_prefix("www.") == Some(github_host.as_str());
    if on_github {
        return url_path(path);
    }
    if scheme.is_some() || (host.contains('.') && path.contains('/')) {
        return Err(NotATarget::OtherHost(github_host));
    }

    reference(text, org)
}

/// `[owner/repo#12](https://github.com/owner/repo/issues/12)`
fn markdown_link(text: &str) -> Option<&str> {
    let (label, rest) = text.strip_prefix('[')?.split_once("](")?;
    let url = rest.strip_suffix(')')?;
    (!label.contains(']') && !url.is_empty() && !url.contains(char::is_whitespace)).then_some(url)
}

fn host_of(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);

    authority(rest.split('/').next().unwrap_or_default())
}

/// The host and a port that is not the default one, in lower case, without a `user@`.
fn authority(authority: &str) -> String {
    let host = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
    let host = host
        .strip_suffix(":443")
        .or_else(|| host.strip_suffix(":80"))
        .unwrap_or(host);

    host.to_ascii_lowercase()
}

/// `owner/repo`, then `issues/12` or `pull/12`, then anything (`/files`, `?tab=..`, `#..`),
/// which is dropped.
fn url_path(path: &str) -> Result<LaunchTarget, NotATarget> {
    let path = path.split(['?', '#']).next().unwrap_or_default();
    let mut segments = path.split('/');
    let (Some(owner), Some(name)) = (segments.next(), segments.next()) else {
        return Err(NotATarget::Unrecognized);
    };
    let name = name.strip_suffix(".git").unwrap_or(name);
    let repository = repository(owner, name)?;

    // `issues/new`, `issues/` or `pull/8.diff` lead to what they are in: the repository, or the
    // pull request. A number that is no issue's, such as 0, is refused.
    let kind = match (segments.next(), segments.next().map(numeral)) {
        (Some("issues"), Some(number)) if !number.is_empty() => TargetKind::Issue(number_of(number)?),
        (Some("pull"), Some(number)) if !number.is_empty() => TargetKind::PullRequest(number_of(number)?),
        _ => TargetKind::Repository,
    };

    Ok(LaunchTarget { repository, kind })
}

/// `owner/repo#12`, `owner/repo`, `repo#12` or `repo`.
fn reference(text: &str, org: &str) -> Result<LaunchTarget, NotATarget> {
    let (full_name, number) = match text.split_once('#') {
        Some((full_name, number)) => (full_name, Some(number_of(number)?)),
        None => (text, None),
    };
    let (owner, name) = full_name.split_once('/').unwrap_or((org, full_name));
    let repository = repository(owner, name)?;
    let kind = number.map_or(TargetKind::Repository, TargetKind::Issue);

    Ok(LaunchTarget { repository, kind })
}

fn repository(owner: &str, name: &str) -> Result<Repository, NotATarget> {
    format!("{owner}/{name}").parse().map_err(|_| NotATarget::Unrecognized)
}

fn number_of(text: &str) -> Result<u64, NotATarget> {
    match text.parse() {
        Ok(number) if number > 0 && text.chars().all(|c| c.is_ascii_digit()) => Ok(number),
        _ => Err(NotATarget::Unrecognized),
    }
}

/// The leading digits of a path segment: `8` of `8.diff`.
fn numeral(segment: &str) -> &str {
    let end = segment.find(|c: char| !c.is_ascii_digit()).unwrap_or(segment.len());

    &segment[..end]
}
