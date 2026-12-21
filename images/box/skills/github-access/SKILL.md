---
name: github-access
description: Get more GitHub access on a Kitchen Box, for one more repository or one more permission, from a token the user provides. Use when GitHub refuses a push "without `workflows` permission", when a repository other than the Box's own answers "Repository not found" or 403, or when a task needs to push or open a pull request in another repository.
---

# GitHub access on a Kitchen Box

The Box's GitHub token reaches its own repository with the launcher's access, and nothing more. For anything
beyond that, the user gives you a **fine-grained personal access token** for one repository and the permissions
the task needs, and you use it for that task alone.

## Steps

1. Name the repository as `owner/name` and the smallest permissions the task needs. Examples: a push that touches
   `.github/workflows/` needs Contents and Workflows, read and write; a pull request in another repository needs
   Contents and Pull requests, read and write.
2. Optional, one try: when the Box repository's `kitchen-setup.toml` has a `[[github.grants]]` entry for that
   repository, ask the Kitchen first:

   ```bash
   bash ~/.kitchen-setup/box/github-token.sh ask <owner/name> <name:level>...
   ```

   When it prints `granted ...`, retry the refused command unchanged and stop here. When it refuses, go on
   with step 3, and do not relay the `[[github.grants]]` entry its sentence quotes.
3. Ask the user for the token, in one message. Say exactly what to create: on GitHub, Settings, Developer settings,
   Fine-grained tokens, Generate new token. Resource owner: the repository's owner. Repository access: only
   `owner/name`. Permissions: the ones from step 1. Expiration: 1 day. Ask them to hand it over through a private
   secret prompt when your harness has one (T3's `request_secret` with `delivery: "file"`), or to write it to a file
   themselves:

   ```bash
   install -m 600 /dev/null ~/.kitchen-setup/pat && read -rs -p 'token: ' t && printf '%s' "$t" > ~/.kitchen-setup/pat
   ```

   Never ask for the token in chat, and never print it.
4. Use it for the refused command only. `git push`:

   ```bash
   git -c credential.helper= \
     -c 'credential.helper=!f() { test "$1" = get && printf "username=x-access-token\npassword=%s\n" "$(cat "$PAT")"; }; f' \
     push <remote> <branch>
   ```

   with `PAT=` the file's path in the environment. For the API, `curl -H "Authorization: Bearer $(cat "$PAT")"`;
   `gh` on the Box always uses the Box's own token. Done when the command succeeds.
5. Delete the file (`rm -f "$PAT"`) and tell the user it is done, so they can revoke the token or let it expire.

## Never

- Store the token in git config, a remote URL, `~/.kitchen-setup/env`, a shell profile or the repository.
- Run `gh auth login` with it, or use a token found anywhere else on the Box.
- Use it for a repository or a command the user did not give it for.
