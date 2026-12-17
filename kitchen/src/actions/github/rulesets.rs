//! Whether a repository's default branch takes a change only through a reviewed pull request,
//! as the Kitchen's own App can tell: from the branch's active ruleset rules. Classic branch
//! protection needs `administration: read`, which the App does not ask for, so it never counts.

use laravel::http::client::{self, Response};
use serde::Deserialize;
use serde_json::Value;

use super::{Repository, api_url, hidden, path_encoded};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefaultBranch {
    pub name: String,
    /// An active rule asks for a pull request with an approving review, which a push after the
    /// approval does not keep.
    pub reviewed: bool,
}

#[derive(Debug, Deserialize)]
struct Rule {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    parameters: Value,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct PullRequestRule {
    required_approving_review_count: u64,
    dismiss_stale_reviews_on_push: bool,
    require_last_push_approval: bool,
}

fn reviewed(rules: &[Rule]) -> bool {
    rules
        .iter()
        .filter(|rule| rule.kind == "pull_request")
        .filter_map(|rule| serde_json::from_value::<PullRequestRule>(rule.parameters.clone()).ok())
        .any(|rule| {
            rule.required_approving_review_count >= 1
                && (rule.dismiss_stale_reviews_on_push || rule.require_last_push_approval)
        })
}

/// The default branch of the repository and whether it is reviewed, asked with a token of the
/// Kitchen's App that reads the repository's metadata or contents. Every refusal is an error.
pub(crate) async fn default_branch_for_app(
    installation_token: &str,
    repository: &Repository,
) -> laravel::Result<DefaultBranch> {
    #[derive(Deserialize)]
    struct Repo {
        default_branch: String,
    }

    let name = answer(installation_token, &format!("/repos/{repository}"))
        .await?
        .json::<Repo>()?
        .default_branch;
    let rules: Vec<Rule> = answer(
        installation_token,
        &format!("/repos/{repository}/rules/branches/{}", path_encoded(&name)),
    )
    .await?
    .json()?;

    Ok(DefaultBranch {
        reviewed: reviewed(&rules),
        name,
    })
}

async fn answer(installation_token: &str, path: &str) -> laravel::Result<Response> {
    let response = client::get(format!("{}{path}", api_url()))
        .token(installation_token)
        .accept("application/vnd.github+json")
        .header("x-github-api-version", "2022-11-28")
        .user_agent(&laravel::config().app.name)
        .await?;
    if hidden(&response)? {
        return Err(laravel::Error::msg(format!(
            "GitHub answered HTTP {} to the Kitchen's App for {path}",
            response.status().as_u16()
        )));
    }

    Ok(response)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn rules(rules: Value) -> Vec<Rule> {
        serde_json::from_value(rules).unwrap()
    }

    #[test]
    fn only_a_pull_request_rule_with_a_review_that_a_later_push_does_not_keep_counts() {
        let pull_request = |count: u64, dismiss: bool, last_push: bool| {
            rules(json!([
                { "type": "deletion" },
                { "type": "pull_request", "parameters": {
                    "required_approving_review_count": count,
                    "dismiss_stale_reviews_on_push": dismiss,
                    "require_last_push_approval": last_push,
                    "require_code_owner_review": false,
                    "required_review_thread_resolution": false,
                } },
            ]))
        };

        assert!(reviewed(&pull_request(1, true, false)));
        assert!(reviewed(&pull_request(2, false, true)));
        assert!(!reviewed(&pull_request(0, true, true)));
        assert!(!reviewed(&pull_request(1, false, false)));
        assert!(!reviewed(&rules(json!([]))));
        assert!(!reviewed(&rules(json!([{ "type": "non_fast_forward" }]))));
    }
}
