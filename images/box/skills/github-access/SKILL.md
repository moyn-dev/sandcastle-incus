---
name: github-access
description: Ask the Kitchen for a grant, a GitHub token for one more repository or one more permission, on a Kitchen Box. Use when GitHub refuses a push "without `workflows` permission", when a repository other than the Box's own answers "Repository not found" or 403, or when a task needs to push or open a pull request in another repository.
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

Stop there and tell the user that exact entry and that it belongs on the default branch; the next `ask` succeeds
once it is merged. The Kitchen grants nothing until that default branch requires a reviewed pull request before
merging; its refusal says what to set, and that goes to the user too. Any other sentence (the launcher lacks access, the Kitchen's GitHub App lacks a permission)
goes to the user word for word. Access comes from the Kitchen alone: leave `gh auth login`, personal access
tokens and tokens found elsewhere untouched.

## Held grants

```bash
bash ~/.kitchen-setup/box/github-token.sh grants
```

lists each repository, its permissions and expiry. A grant renews itself while it is used; asking again for a held
repository adds the new permissions to the held ones, and a refusal of that ask leaves the held grant as it was.
A Launch of the Box removes every grant: ask again after one.
