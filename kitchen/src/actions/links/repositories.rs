//! The repositories a preview offers (ADR-0008, decision 10): those the post or article links to
//! or the summary names, each asked of GitHub with the person's own token. Only a repository that exists
//! and is public is offered, under the name GitHub answers, so the preview never names a private
//! one and a Link Box can clone each without a token.

use laravel::auth::social::Token;
use laravel::http::client;
use serde::Deserialize;

use super::material::Content;
use super::summary::{MAX_REPOSITORIES, is_repository_name};
use crate::actions::github::{self, Repository};

/// `owner/name` of every `github.com` repository link in the content, in order, once each.
pub fn linked_in(content: &Content) -> Vec<String> {
    let mut urls: Vec<&str> = Vec::new();
    match content {
        Content::Thread(thread) => {
            for post in &thread.posts {
                urls.extend(post.links.iter().map(String::as_str));
                urls.extend(post.text.split_whitespace());
                urls.extend(post.article.iter().flat_map(|article| article.text.split_whitespace()));
            }
        }
        Content::Page(page) => {
            urls.extend(page.links.iter().map(String::as_str));
            urls.extend(page.text.split_whitespace());
        }
        Content::Unread(_) => {}
    }
    let mut names = Vec::new();
    for url in urls {
        if let Some(name) = github_repository(url)
            && !names.iter().any(|known: &String| known.eq_ignore_ascii_case(&name))
        {
            names.push(name);
        }
    }

    names
}

fn github_repository(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"))?;
    let rest = rest.strip_prefix("www.").unwrap_or(rest);
    let path = rest.strip_prefix("github.com/")?;
    let mut segments = path.split(['/', '?', '#']).filter(|s| !s.is_empty());
    let owner = segments.next()?;
    let repo = segments.next()?.trim_end_matches(['.', ',', ')', ';']);
    let repo = repo.strip_suffix(".git").unwrap_or(repo);
    let name = format!("{owner}/{repo}");

    is_repository_name(&name).then_some(name)
}

#[derive(Deserialize)]
struct Answer {
    full_name: String,
    private: bool,
}

/// Of `names`, in order, the public repositories GitHub confirms, at most
/// [`MAX_REPOSITORIES`]. A name GitHub does not know, or knows as private, is left out; a GitHub
/// that fails leaves the name out too, and the preview says nothing more.
pub async fn confirmed(token: &Token, names: &[String]) -> laravel::Result<Vec<String>> {
    let mut confirmed: Vec<String> = Vec::new();
    for name in names.iter().take(MAX_REPOSITORIES) {
        let Ok(repository) = name.parse::<Repository>() else {
            continue;
        };
        let Some(full_name) = public(token, &repository).await? else {
            continue;
        };
        if !confirmed.iter().any(|known| known.eq_ignore_ascii_case(&full_name)) {
            confirmed.push(full_name);
        }
    }

    Ok(confirmed)
}

async fn public(token: &Token, repository: &Repository) -> laravel::Result<Option<String>> {
    if github::is_simulated() {
        // Simulated GitHub knows which repositories a person reads, not which are public: a
        // repository it knows counts as public.
        return Ok(github::resolve(token, repository)
            .await?
            .map(|(resolved, _)| resolved.repository().to_string()));
    }

    let response = client::get(format!("{}/repos/{repository}", github::api_url()))
        .token(&token.access)
        .accept("application/vnd.github+json")
        .header("x-github-api-version", "2022-11-28")
        .user_agent(&laravel::config().app.name)
        .await;
    let Ok(response) = response else {
        return Ok(None);
    };
    if !response.successful() {
        return Ok(None);
    }
    let Ok(answer) = response.json::<Answer>() else {
        return Ok(None);
    };

    Ok((!answer.private && is_repository_name(&answer.full_name)).then_some(answer.full_name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::links::x::{Post, Thread};

    #[test]
    fn repository_links_in_posts_and_text_are_found_once() {
        let post = |text: &str, links: &[&str]| Post {
            id: "1".to_owned(),
            author_name: String::new(),
            author_username: String::new(),
            created_at: None,
            text: text.to_owned(),
            links: links.iter().map(|l| (*l).to_owned()).collect(),
            article: None,
        };
        let thread = Thread {
            pasted: "1".to_owned(),
            posts: vec![
                post(
                    "see https://github.com/acme/widgets.",
                    &["https://github.com/acme/widgets/tree/main"],
                ),
                post(
                    "and https://github.com/Acme/Widgets and github.com/x",
                    &["https://gist.github.com/a/b"],
                ),
                post("https://github.com/other/tool.git", &[]),
            ],
            cut: None,
        };
        assert_eq!(linked_in(&Content::Thread(thread)), vec!["acme/widgets", "other/tool"]);
    }
}
