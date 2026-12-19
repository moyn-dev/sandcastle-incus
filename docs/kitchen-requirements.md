# What a Kitchen needs

This page lists what an operator has to provide before and while running a
Kitchen. Each item says what the Kitchen does with it and whether it is
optional. The flags themselves are documented in the `sc-adm kitchen deploy`
section of `docs/agents/skills/sandcastle/reference/admin.md`, and the Box side in
`images/box/README.md`.

## The platform

| Requirement | Why |
|---|---|
| A Sandcastle install and admin certificates for `sc-adm` | `sc-adm kitchen deploy` creates the Kitchen's Machine and a restricted certificate for the Launch Project. |
| A Shared Tenant (`--tenant`) | It holds the Kitchen's Machine (`services` project) and the Launch Project (`boxes` by default) where Boxes are created. Every member of this tenant can read every secret the Kitchen holds. |
| A Public DNS Zone that covers `--hostname` and `--launch-domain` | The Kitchen is published through a Machine Tunnel, and each Box gets `https://<box>.<launch-domain>` and `https://<port>-<box>.<launch-domain>`. |
| `sc login` as a person with Tenant Access to the Shared Tenant | Publishing the tunnel runs as that person. Without a login the deploy stops after `/healthz` and says it is not published. |
| The Box image `kitchen-box-latest` in the Launch Project | Every Launch starts from it (`--box-image`). Build it with `mise run image:box:build-in-project -- --project <launch project>`, then point the alias at it with `mise run image:box:promote`. |
| `/dev/kvm` on the Incus host, for repositories that ask for `kvm` | The Kitchen gives each Box `security.nesting` (Docker) and `/dev/kvm` (microsandbox). The Box stays unprivileged. |

## GitHub

| Requirement | Why |
|---|---|
| A GitHub organization (`--github-org`) | Only repositories of this organization can be launched. |
| The Kitchen's GitHub App | A deploy without `--github-client-id` prints a one-time setup link. An organization owner opens it, confirms on GitHub, installs the App on the organization and signs in. |
| An owner who accepts new permissions | When a release adds a permission to the App, GitHub asks the organization owner to accept it. Until then, tokens are minted without it. |

The App asks for these permissions. A Box's token gets them at `write` only
where the launcher can write, otherwise at `read`.

| Permission | Level | Used for |
|---|---|---|
| `contents` | write | clone, push |
| `issues` | write | the issue a Box is launched for |
| `pull_requests` | write | the pull request a Box is launched for |
| `metadata` | read | required by GitHub with any repository permission |
| `packages` | read | GitHub's package API. GHCR still refuses App tokens for pulls (see the pull token below) |
| `members` (organization) | read | who may sign in |

## Optional services

Each of these is off until a deploy names it.

| Service | What to provide | What the Kitchen does with it |
|---|---|---|
| Repository secrets from 1Password | A service account that reads exactly one vault, and its token (`--1password-vault`, `--1password-token-file`). In the vault, one item per repository titled `owner/repo`, with a field `github-repository-id` (GitHub's numeric id, `gh api repos/<owner>/<repo> --jq .id`) and one field per secret name. | Fills each name a repository asks for under `[secrets.<NAME>]`. A value stored in the Kitchen (`sc kitchen secret set`) wins over 1Password. The deploy refuses a token that sees any other vault. It cannot check that the token only reads. |
| A pull token for ghcr.io | A classic GitHub token whose only scope is `read:packages`, from an account made for pulling that can read the organization's private images (`--ghcr-pull-token-file`). | Every Launch sends it to the Box, and Docker's helper for `ghcr.io` uses it unless a `docker login ghcr.io` was made on the Box. GHCR refuses GitHub App tokens for an organization's private images, so the Box's own token cannot pull them (`docs/research/github-app-tokens-and-ghcr.md`). Everyone who can reach a Box can read this token. The deploy refuses a token with any other scope. Classic tokens are created only on GitHub's web form, and they expire. |
| Brain summaries | The brain's URL and token, and a model URL, key and name (`--brain-url`, `--brain-token-file`, `--summary-model-url`, `--summary-model-key-file`, `--summary-model`). All of them or none. | Summarizes each deleted Box into the brain. |
| A model proxy | `KITCHEN_PROXY_URL` and `KITCHEN_PROXY_API_KEY` in a file passed with `--env-file`. The proxy must serve the Gemini API form (`/v1beta/models/<model>:generateContent`) for Antigravity, and the model `gemini-4-neon-xhigh`, which Antigravity's wrapper on the Box asks for when the caller names none. | Claude Code, Codex and Antigravity (`agy`) on the Box use the proxy instead of signing in themselves. |

## Personal jot access for Boxes

Every Box gets the pinned jot CLI. The Kitchen's Machine does not publish
artifacts and needs no jot installation. The image build and Launch need
access to the [public jot releases](https://github.com/moyn-dev/homebrew-jot/releases).
The Box needs HTTPS access to `https://jot.moyn.dev`.

On a device signed in to jot, run `sc update-jot-login --status` to check
the Kitchen account. Run `sc update-jot-login --expires-in 168h` to create
and save a token for seven days. Without `--expires-in` it lasts 90 days.
Use `sc update-jot-login --remove` to remove it from the Kitchen.

You can also configure the same setting in the browser. First create
the token on your signed-in device.

```sh
jot identity automation-token create --server https://jot.moyn.dev --label kitchen --expires-in 168h
```

Open **Jot** in the Kitchen, paste the token and select **Save token**.
The Kitchen encrypts it with `APP_KEY` and looks it up by the signed-in
user's ID. The token determines the jot identity. The local jot CLI creates
the token. The Kitchen does not match GitHub logins to jot names or
renew tokens. Without a saved token, jot uses its usual sign-in and
configuration.

Only enable this for repositories you trust. Code running on a Box and
members of the Shared Tenant can read the token. The Kitchen restricts
new Boxes that receive it, their jobs and their archives to the launcher.
They stay private after removal and get no shared Brain summary. A Box
that was already shared stays shared and does not receive the token.

Replace or remove the token on the same page, then relaunch each private
Box to update it. Revoke old tokens in jot to invalidate existing copies.
The Kitchen keeps encrypted copies for redaction until the corresponding
archives expire. The name `KITCHEN_JOT_TOKEN` is reserved for delivery
and cannot be requested in `kitchen-setup.toml`.

## Each repository

A repository can be launched without any configuration. To give its Boxes more,
it puts a `kitchen-setup.toml` (TOML 1.0) at its root.

- `[github] repositories = ["sibling", ...]` lets the Box's token also reach
  these repositories of the same organization. A name counts only when the
  default branch's file lists it too, so add it there first. A token renewal
  only asks again about the names of the last Launch. A new name needs a new
  Launch (**Launch again** on the issue's page).
- `[github] packages` is `"read"` (the Launch stops when the installation has
  not granted `packages: read`), `"none"`, or absent (read where granted).
- `[secrets.<NAME>]` with `description` and `required` asks for a secret by
  name. The value comes from the Kitchen (`sc kitchen secret set`) or from
  1Password. The repository never names a vault or an item.

## Agent plugins

Every Box has pstack and mattpocock-skills in Claude Code, Codex and Antigravity (`images/box/plugins.toml`). The
Box image carries a pinned copy, and each Launch moves it to the latest release. Nothing is configured in the Kitchen,
but the Box needs to reach `github.com` (the marketplaces and the release tags) and `registry.npmjs.org` (pstack for
Antigravity, through `npx`) at a Launch. Without them the Launch ends well with a `!!` line in the step `plugins`,
and the Box keeps the image's copy. A repository turns plugins off, or lists the ones it wants, with
`[agents] plugins = [...]` in its `kitchen-setup.toml`; a Launch removes the registry's plugins it does not list.
tstack's skills (`t3dotgg/tstack`) are copied into Claude Code's, Codex's and Antigravity's skill directories the same way, pinned by commit in
the image and moved to the head of `main` at each Launch; `tstack` is their name in `[agents] plugins`.
All three agents land on the newest release tag, and the step has a 5-minute budget. Rebuild and promote the Box image after
`mise run image:box:update` moves the pins.

Every Box also has the `sandcastle` skill for Claude Code and Codex, from `images/box/skills/sandcastle/`, which ships
with the Kitchen. A Launch installs it and repairs it; nothing is configured. With a model proxy, a Launch also turns
on Antigravity in T3. A T3 thread answers through it only once the proxy serves the model names agy asks for in ACP
mode (`gemini-3.1-pro-preview`, and base names such as `gemini-4-neon` without the thinking level); a proxy that
serves only `gemini-4-neon-xhigh` and its siblings does not. `images/box/README.md`, "Antigravity in T3".

## Redeploying

`sc-adm kitchen deploy` writes the Kitchen's whole `/etc/kitchen/env` from its
flags. A later deploy keeps only these settings when it does not name them:

- the GitHub sign-in (the App's client, or a simulate token),
- the 1Password vault and token,
- the ghcr.io pull token.

Every other setting falls back to its default when the deploy leaves its flag
out. That includes the brain, the summary model, `--herdr-links`, the
cleanup settings and `--env-file` values such as the model proxy. A cleanup
mode an admin chose on the Kitchen's `/cleanup` page still wins over the flag.
Before a redeploy, read the current values from
`/etc/kitchen/env` on the Kitchen's Machine and pass them all again. Pass
secrets through files with mode 0600 and delete the files afterwards. Compare
the file before and after: only the settings you meant to change should differ.

`sc-adm update` is different. It replaces the binaries and runs the
migrations, and leaves `/etc/kitchen/env` as it is.
