# Research: GitHub App installation tokens and private GHCR images

Context: [#381](https://github.com/moyn-dev/sandcastle-incus/issues/381), [#386](https://github.com/moyn-dev/sandcastle-incus/pull/386).

Research date: 2026-12-15. The docs.github.com pages show no "last updated" date. All quotes below are from the versions served on 2026-12-15.

## Short answer

**Verdict on the claim: confirmed, with one caveat.**

The claim was: "GitHub doesn't offer it. There's nothing left on the App to change. The tokens it mints already include packages: read, and GHCR refuses them anyway."

- GitHub's Container registry docs name only classic PATs (and `GITHUB_TOKEN` inside Actions). They never mention GitHub App installation tokens or fine-grained PATs. A third-party App's installation token cannot pull a private org image. No App, installation, org or package setting documents a way to change that.
- Caveat 1: the installation-token API documents a second permission, `organization_packages` ("organization packages published to GitHub Packages"). The Kitchen asks only for the repository-level `packages`. I found no primary source that lets a GitHub App select `organization_packages`, and nothing that says GHCR honours it. The GitHub App permissions reference has no "Packages" section at all. So "nothing left on the App to change" holds as far as the docs go, but this field was unconfirmed by the docs. Observed 2026-12-15 on the settings page of the Kitchen's App (moyn-gutemine): the 46 organization permissions have no "Packages" entry. The only registry one is "Organization private registries" (Dependabot's private-registry settings). So an App cannot be granted `organization_packages` there, and the gap is closed.
- Caveat 2: the REST Packages reference contradicts itself. Its intro says classic PAT only. Its per-endpoint boxes say the org package endpoints work with installation tokens. The observed 404 and 400 answers match the intro, not the boxes. This is about the REST metadata API, not about pulling from ghcr.io.

## 1. Which tokens the Container registry accepts

[Working with the Container registry](https://docs.github.com/en/packages/working-with-a-github-packages-registry/working-with-the-container-registry), section "Authenticating to the Container registry":

> GitHub Packages only supports authentication using a personal access token (classic).

> To authenticate to a GitHub Packages registry within a GitHub Actions workflow, you can use:
> * `GITHUB_TOKEN` to publish packages associated with the workflow repository.
> * A personal access token (classic) with at least `read:packages` scope to install packages associated with other private repositories (`GITHUB_TOKEN` can be used if the repository is granted read access to the package. …)

[About permissions for GitHub Packages](https://docs.github.com/en/packages/learn-github-packages/about-permissions-for-github-packages), section "About scopes and permissions for package registries":

> To use or manage a package hosted by a package registry, you must use a personal access token (classic) with the appropriate scope, and your personal account must have appropriate permissions.

> In most registries, to pull a package, you must authenticate with a personal access token or `GITHUB_TOKEN`, regardless of whether the package is public or private. However, in the Container registry, public packages allow anonymous access …

Neither page mentions GitHub App installation tokens or fine-grained PATs.

`GITHUB_TOKEN` works because it is a GitHub-owned App's token. [GITHUB_TOKEN](https://docs.github.com/en/actions/concepts/security/github_token):

> When you enable GitHub Actions, GitHub installs a GitHub App on your repository. The `GITHUB_TOKEN` secret is a GitHub App installation access token.

## 2. What the App "Packages" permission covers

The installation-token endpoint documents two package permissions. [Create an installation access token for an app](https://docs.github.com/en/rest/apps/apps#create-an-installation-access-token-for-an-app):

> `packages` (string): The level of permission to grant the access token for packages published to GitHub Packages. Can be one of: `read`, `write`

> `organization_packages` (string): The level of permission to grant the access token for organization packages published to GitHub Packages. Can be one of: `read`, `write`

[Permissions required for GitHub Apps](https://docs.github.com/en/rest/authentication/permissions-required-for-github-apps) lists every App permission and the endpoints it unlocks. It has **no "Packages" section**, neither under repository nor under organization permissions. No docs page says which API or registry the `packages` permission opens. [Choosing permissions for a GitHub App](https://docs.github.com/en/apps/creating-github-apps/registering-a-github-app/choosing-permissions-for-a-github-app) does not mention packages either.

[Permissions required for fine-grained personal access tokens](https://docs.github.com/en/rest/authentication/permissions-required-for-fine-grained-personal-access-tokens) has no packages permission either.

Observed 2026-12-15: the App's settings offer no organization-level "Packages" permission (only "Organization private registries"), so `organization_packages` cannot be selected. Whether GHCR would honour it stays unknown. The GHCR error text, "installation not allowed to Read organization package", reads like a check against an org-level package permission. That is an inference, not a source.

## 3. REST package endpoints and token types

The [REST Packages reference](https://docs.github.com/en/rest/packages/packages) opens with:

> To use the REST API to manage GitHub Packages, you must authenticate using a personal access token (classic).

Each endpoint then carries a "Fine-grained access tokens" box. On the rendered page, for example under "Get a package for an organization":

> This endpoint works with the following fine-grained token types: GitHub App user access tokens, GitHub App installation access tokens …
> The fine-grained token does not require any permissions.

The same box appears on 26 of the 27 endpoints. [Endpoints available for GitHub App installation access tokens](https://docs.github.com/en/rest/authentication/endpoints-available-for-github-app-installation-access-tokens) lists all `/orgs/{org}/packages…`, `/user/packages…` and `/users/{username}/packages…` endpoints. [Endpoints available for fine-grained personal access tokens](https://docs.github.com/en/rest/authentication/endpoints-available-for-fine-grained-personal-access-tokens) lists only the three `docker/conflicts` endpoints.

So the reference contradicts itself. Observed on 2026-12-14/15 with the Box's installation token: `GET /orgs/moyn-dev/packages/container/7os-next` answered 404 "Package not found", and `GET /orgs/moyn-dev/packages?package_type=container` answered 400 "Invalid argument". That matches the intro ("classic PAT only"). The endpoint boxes appear to be generated from a token-type list, not from what the packages service accepts (inference).

## 4. Package access control

[Configuring a package's access control and visibility](https://docs.github.com/en/packages/learn-github-packages/configuring-a-packages-access-control-and-visibility) offers three kinds of grant. None names a GitHub App.

People and teams:

> If you have admin permissions to a package that is scoped to an organization, you can assign read, write, or admin roles to other users and teams.

Inherited access (the "Inherit access from source repository" org default and the per-package "Inherit access from repository" checkbox):

> By default, if you publish a package that is linked to a repository, the package automatically inherits the access permissions (but not the visibility) of the linked repository. For example, a user who has read access to the linked repository will also have read access to the package. When a package automatically inherits access permissions, GitHub Actions workflows in the linked repository also automatically get access to the package.

Inheritance passes on access for users and for the repository's Actions workflows. It says nothing about third-party Apps installed on that repository. Observed: the Box's token reached `moyn-dev/7os`, the source repository, with inheritance on, and GHCR still refused it.

"Manage Actions access":

> For packages scoped to a personal account or an organization, to ensure that a GitHub Actions workflow has access to your package, you must give explicit access to the repository where the workflow is stored.

> Granting a repository access here also allows Dependabot to pull from this package automatically, without requiring personal access tokens …

"Manage Codespaces access":

> Otherwise, to ensure that a codespace has access to your package, you must grant access to the repository where the codespace is being launched.

Both grant access to a repository, for GitHub's own Actions, Dependabot and Codespaces. Neither applies to a third-party App's installation token. Observed: the package settings page offered only these sections and "Inherited access".

## 5. Changelog and roadmap

- [Packages: Container registry now supports GITHUB_TOKEN](https://github.blog/changelog/2021-03-24-packages-container-registry-now-supports-github_token/), 2021-03-24: "You can now use GITHUB_TOKEN to authenticate with the Packages Container registry in your Actions workflows." This covers the Actions token only.
- [GitHub App improvements for least privilege and management](https://github.blog/changelog/2026-10-13-github-app-improvements-for-least-privilege-and-management/), 2026-10-13: adds `repository_creation`, `installation_repositories`, `offline_access` and a credentials tab. It does not mention packages or GHCR.
- I found **no changelog entry** announcing GitHub App or fine-grained token support for GHCR or GitHub Packages.
- Roadmap: [github/roadmap#558 "Packages support for fine-grained PATs"](https://github.com/github/roadmap/issues/558), opened 2022-09-14, still open, last updated 2024-06-26: "GitHub Packages will add support for the new version of PATs and provide the ability to scope access to read and/or write to the GitHub Packages registries." It covers fine-grained PATs, not GitHub Apps. I found no roadmap item for GitHub App tokens and packages.
- [community#36441](https://github.com/orgs/community/discussions/36441), the fine-grained PAT feedback thread opened by its GitHub author (hpsin) on 2022-10-17, lists Packages among "APIs that do not yet support the fine-grained permission model". On 2022-10-19 the author wrote: "We're removing the Packages permission until it's better supported."
- [community#26920](https://github.com/orgs/community/discussions/26920), 2020-09-07, accepted answer by jcansdale: "GitHub Packages doesn't currently support GitHub App tokens. The only exception is the default GitHub Actions token, which is a special kind of app token." The page shows no staff badge, so his staff status is **unconfirmed**.
- [community#171423](https://github.com/orgs/community/discussions/171423), "Pulling from ghcr.io via app installation tokens is broken", 2025-08-28, still active in December 2026. Its accepted answer claims GitHub "is working on" App token support. That author shows no staff badge and cites no source, so the claim is **unconfirmed**. No GitHub staff posted in the thread.

## 6. Workarounds

No documented mechanism lets a third-party App's installation token pull a private org image. The documented routes are:

- A classic PAT with `read:packages`, from an account with read access to the package (sections 1 and 2 above).
- `GITHUB_TOKEN` inside a GitHub Actions workflow whose repository has access to the package (inherited or via "Manage Actions access").
- GitHub-owned consumers granted per repository: Codespaces ("Manage Codespaces access") and Dependabot (via "Manage Actions access").
- Making the package public, which allows anonymous pulls.

A fine-grained PAT is not a route: it has no packages permission (roadmap #558 is still open).

## What this means for the Kitchen

The Kitchen-wide classic `read:packages` pull token that every Box gets since v0.33.0 ([#386](https://github.com/moyn-dev/sandcastle-incus/pull/386)) is the documented route. Keep the App's `packages: read` request: it costs nothing and is what GitHub would check if it ever honours App tokens. If GitHub announces App support for GHCR, the Box could log in to ghcr.io with its own installation token. The shared classic token, and the account behind it, could then go. The one open lever, `organization_packages`, cannot be selected in the App's settings (observed 2026-12-15).

## Sources

- [Working with the Container registry](https://docs.github.com/en/packages/working-with-a-github-packages-registry/working-with-the-container-registry)
- [About permissions for GitHub Packages](https://docs.github.com/en/packages/learn-github-packages/about-permissions-for-github-packages)
- [Configuring a package's access control and visibility](https://docs.github.com/en/packages/learn-github-packages/configuring-a-packages-access-control-and-visibility)
- [GITHUB_TOKEN](https://docs.github.com/en/actions/concepts/security/github_token)
- [REST: Create an installation access token for an app](https://docs.github.com/en/rest/apps/apps#create-an-installation-access-token-for-an-app)
- [Permissions required for GitHub Apps](https://docs.github.com/en/rest/authentication/permissions-required-for-github-apps)
- [Choosing permissions for a GitHub App](https://docs.github.com/en/apps/creating-github-apps/registering-a-github-app/choosing-permissions-for-a-github-app)
- [Permissions required for fine-grained personal access tokens](https://docs.github.com/en/rest/authentication/permissions-required-for-fine-grained-personal-access-tokens)
- [REST API endpoints for packages](https://docs.github.com/en/rest/packages/packages)
- [Endpoints available for GitHub App installation access tokens](https://docs.github.com/en/rest/authentication/endpoints-available-for-github-app-installation-access-tokens)
- [Endpoints available for fine-grained personal access tokens](https://docs.github.com/en/rest/authentication/endpoints-available-for-fine-grained-personal-access-tokens)
- [Changelog 2021-03-24: Container registry now supports GITHUB_TOKEN](https://github.blog/changelog/2021-03-24-packages-container-registry-now-supports-github_token/)
- [Changelog 2026-10-13: GitHub App improvements for least privilege and management](https://github.blog/changelog/2026-10-13-github-app-improvements-for-least-privilege-and-management/)
- [github/roadmap#558: Packages support for fine-grained PATs](https://github.com/github/roadmap/issues/558)
- [community#36441: fine-grained PAT feedback](https://github.com/orgs/community/discussions/36441)
- [community#26920: Using GitHub Packages with GitHub Apps](https://github.com/orgs/community/discussions/26920)
- [community#171423: Pulling from ghcr.io via app installation tokens is broken](https://github.com/orgs/community/discussions/171423)
