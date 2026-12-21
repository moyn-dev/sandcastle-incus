---
name: github-access
description: Obtain missing GitHub access on a Kitchen Box through a Kitchen grant or a short-lived, narrowly scoped PAT. Use when GitHub refuses a push "without `workflows` permission", when a repository other than the Box's own answers "Repository not found" or 403, or when a task needs to push or open a pull request in another repository.
---

# GitHub access on a Kitchen Box

The Box's GitHub token reaches its own repository with the launcher's access, and nothing more. A **grant** is a
second token, for one repository and named permissions, that the Kitchen mints when the Box repository's default
branch approves it in `kitchen-setup.toml`. Once granted, `git` and `gh` use it for that repository by themselves.

## Steps

1. Name the repository as `owner/name` (a name alone means the Box repository's owner) and the smallest
   permissions the task needs, as `name:level`. Examples: a push that touches `.github/workflows/` needs
   `workflows:write`; a pull request in another repository needs `contents:write pull_requests:write`. When a
   permission is not grantable, the Kitchen's refusal names the ones it grants.
2. Ask:

   ```bash
   bash ~/.kitchen-setup/box/github-token.sh ask <owner/name> <name:level>...
   ```

   Done when it prints `granted ... on <owner/name> until ...`.
3. Retry the command GitHub refused, unchanged. `git push` and `gh -R <owner/name>` pick up the grant. Done when it
   succeeds.

## When the Kitchen refuses

`ask` exits non-zero with the Kitchen's sentence. When the repository's default branch does not approve the ask,
the sentence quotes the `[[github.grants]]` entry to add to `kitchen-setup.toml` on that default branch, such as:

```toml
[[github.grants]]
repository = "studio-next"
permissions = ["workflows:write"]
```

Tell the user that exact entry and that it belongs on the default branch; the next `ask` succeeds
once it is merged. The Kitchen grants nothing until that default branch requires a reviewed pull request before
merging; its refusal says what to set, and that goes to the user too. Any other sentence (the launcher lacks access, the Kitchen's GitHub App lacks a permission)
goes to the user word for word. If the task still needs access, follow "Personal access tokens" below.

## Held grants

```bash
bash ~/.kitchen-setup/box/github-token.sh grants
```

lists each repository, its permissions and expiry. A grant renews itself while it is used; asking again for a held
repository adds the new permissions to the held ones, and a refusal of that ask leaves the held grant as it was.
A Launch of the Box removes every grant: ask again after one.

## Personal access tokens

Use a valid saved token already authorized for this task. Otherwise, when a grant is unavailable or the user
asks for a PAT, request one with the smallest repository selection and permissions that permit the operation.
A token cannot grant access the user does not have. Preserve the fork or patch workflow for a read-only
repository unless the user authorizes another route.

1. Prefer a fine-grained PAT. Build a GitHub creation link with `name=sc-eph-<repo>-<purpose>-<YYYYMMDD>`,
   `target_name=<owner>`, `expires_in=1`, and the required permission parameters. URL-encode the values.
   Tell the user to select **Only select repositories** and the named repository; the link does not select it.
   For a workflow push, use `contents=write&workflows=write`. Add `pull_requests=write` only when needed.
   Example for a workflow push on December 21, 2026:

   <https://github.com/settings/personal-access-tokens/new?name=sc-eph-sandcastle-incus-workflow-push-20261221&target_name=moyn-dev&expires_in=1&contents=write&workflows=write>

   If GitHub requires a classic PAT for the operation, preselect only its required scopes using
   `https://github.com/settings/tokens/new?description=<name>&scopes=<scopes>`. Explain its broader repository
   reach and have the user choose a custom expiration one day ahead. Request a longer lifetime only when
   the task requires it, and state that duration. Done when the request names the operation, repository,
   permissions, expiry, and creation link.
2. Open the harness's secure secret input. In T3 use `request_secret` with `delivery: "file"` and the creation
   link in `url`. Where no secure input exists, ask the user to write the token directly into the local file
   described below. Keep the token out of chat, command arguments, logs, remote URLs, and commits.
3. Save the secret in `~/.kitchen-setup/.env` before removing the temporary delivery file. Create its parent
   with mode `0700` and the file with mode `0600`. Preserve other entries. Quote values as shell literals. Use a distinct shell variable per
   token, such as `SC_EPH_SANDCASTLE_WORKFLOW_PAT`, and a comment recording its provider, repository,
   permissions, and expiration. Read the delivered file in the saving command without printing its contents.
   Verify the file's permissions and variable presence without displaying the value.
4. Apply the saved token only to commands that need it. The Box's `gh` wrapper replaces `GH_TOKEN`; invoke
   the real `gh` binary from `mise which gh` with the selected token for that command. For git, use a temporary
   credential helper that reads the chosen variable from the file and reset existing helpers for that command.
   Retry the original operation and confirm it succeeds. Leave other credentials and global helpers in place.
5. Report the token name, granted access, expiration, and local file path, never its value. Explain that the
   saved copy is lost when the Machine is deleted unless the user saves it in their own secret store.
   Provider-side expiry or revocation is separate from Machine deletion. Keep a still-valid token for reuse
   on this Machine; remove an expired or revoked entry. `box.sh generalize` removes the file before an image
   is saved. Treat snapshots and shared homes as potential extra copies; this is not a revocation mechanism.

GitHub's [token documentation](https://docs.github.com/en/authentication/keeping-your-account-and-data-secure/managing-your-personal-access-tokens)
defines the supported creation-link parameters and fine-grained permissions.
