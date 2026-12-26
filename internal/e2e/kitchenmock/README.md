# kitchen-mock

`kitchen-mock` answers as GitHub, as an Anthropic model provider and as a brain, so the Kitchen's end-to-end test
runs with no real GitHub, no real model and no real brain. A Box really runs `gh repo clone`, `git push`,
`gh api user`, `gh pr checkout` and its token renewal against it.

It is one Go program with no dependencies beyond the standard library and the `git` binary. It is not part of the
`sandcastle` binary or the release: `.goreleaser.yaml` and `make build` build `./cmd/sandcastle` only.

This file is the contract for the e2e runner and for the Box scripts and the Kitchen, which need a GitHub host
override to use it.

## Build and run

```sh
CGO_ENABLED=0 GOOS=linux GOARCH=amd64 go build -o kitchen-mock ./cmd/kitchen-mock
kitchen-mock -listen :443 -hosts github.mock,localhost -data /var/lib/kitchen-mock [-seed seed.json]
```

| Flag | |
|---|---|
| `-listen` | The one address it serves. TLS and plain HTTP share it: a connection that starts with a TLS handshake gets TLS. Default `:8443` |
| `-hosts` | Comma-separated hostnames and IPs the server certificate names |
| `-data` | Bare repositories and `tls/`. Default: a new temporary directory. A restart with the same `-data` and `-hosts` keeps the CA |
| `-seed` | The seed file (JSON, below). Default: the built-in seed, printed by `-print-seed` |
| `-no-tls` | Plain HTTP only |
| `-webhook-ca` | A PEM file of CAs to trust, beside the system's, when sending webhooks |

It prints the CA's path at start. The CA is also served at `GET /_mock/ca.pem`. It needs `git` on `PATH` (it runs
`git http-backend`).

**The port must be 443 and the hostname plain.** `gh` matches a clone's remote to `GH_HOST` by hostname without
port, and speaks only HTTPS to a host that is not github.com (`https://<host>/api/v3`, `https://<host>/api/graphql`).
With the mock on another port, `gh pr view` and `gh pr checkout` in a clone fail with "none of the git remotes
configured for this repository correspond to the GH_HOST environment variable".

## The seed

```json
{
  "organization": "acme",
  "default_user": "alice",
  "oauth": {"client_id": "Iv1.kitchenmock", "client_secret": "kitchenmock-secret",
            "access_lifetime_seconds": 28800, "refresh_lifetime_seconds": 15897600},
  "users": [
    {"login": "alice", "name": "Alice Example", "email": "alice@example.com", "member": true, "tokens": ["ghp_fixed_alice"]},
    {"login": "mallory", "member": false}
  ],
  "repositories": [{
    "full_name": "acme/widgets", "private": true, "default_branch": "main",
    "branches": [
      {"name": "main", "files": {"README.md": "# widgets\n", "kitchen-setup.toml": "[features]\n"}},
      {"name": "feature/better", "from": "main", "files": {"better.txt": "better\n"}}
    ],
    "access": {"alice": "admin", "bob": "read"},
    "issues": [
      {"number": 1, "title": "Make the widgets shine", "state": "open", "author": "alice"},
      {"number": 2, "title": "Better widgets", "pull": {"head": "feature/better", "base": "main"}}
    ]
  }],
  "model": {"reply": "One fixed answer.", "api_key": ""},
  "brain": {"token": ""}
}
```

- A branch is one commit on top of `from` (the default branch when empty). The first branch is the root commit.
- A branch may also take `binary` (path to base64 bytes) and `modes` (path to `100755`, `120000` with the link's target as
  its content, or `160000` with the submodule's commit as its content). Every other path is `100644`.
- `access` is `none`, `read`, `write` or `admin` per login. A repository is private unless `"private": false`.
- Issues and pull requests share one number space. `pull.head_repository` names a fork, which makes the pull
  request cross-repository.
- `fork_of` (`owner/name`) makes a repository a fork: `GET /repos/{o}/{r}` answers `fork: true` with it as `parent` and
  `source`. Every other repository is `fork: false`. A launcher-mode read-only Box looks for its launcher's fork so (#458).
- `empty: true` is a repository with no commit, as GitHub makes one without a README, and takes no `branches`: its
  `git/matching-refs` answers `409` until a push makes its first refs (Keep this, #613).
- `member` is active membership of `organization`.
- `tokens` are fixed tokens that never expire, for a runner that skips the OAuth flow.
- An empty `oauth.client_id` accepts any client without a secret. Empty `model.api_key` and `brain.token` accept
  any key.

## What it serves

### GitHub's web flow for a GitHub App

- `GET /login/oauth/authorize?client_id&redirect_uri&state&code_challenge&code_challenge_method[&login=<user>]`
  approves at once as `login`, else the default user, and redirects to `redirect_uri?code=&state=`. PKCE `S256`
  and `plain` are checked at the exchange.
- `POST /login/oauth/access_token` takes the code exchange and the `refresh_token` grant, form or JSON, client
  credentials in the form or as Basic auth. It answers JSON when `Accept` asks for it, a form otherwise, and
  refuses as GitHub does: HTTP 200 with `error` (`bad_verification_code`, `bad_refresh_token`,
  `incorrect_client_credentials`, `redirect_uri_mismatch`).
- Tokens are `ghu_` (8 hours) and `ghr_` (184 days). A refresh rotates both and ends the old pair at once: the old
  access token gets 401, the old refresh token `bad_refresh_token`.

### REST, at the root and under `/api/v3`

Authentication is `Authorization: token|Bearer <token>` or Basic with the token as password. A token the mock did
not issue, or that expired, gets 401 `Bad credentials`. What a person may not read is 404, as on GitHub.

| | |
|---|---|
| `GET /user`, `/user/emails`, `/users/{login}` | The person, their primary verified email. `/users/{login}` has `type: User`, and answers the seed's organization too, with `type: Organization` |
| `GET /user/memberships/orgs/{org}` | `state: active` for a member, else 404 |
| `GET /orgs/{org}/members/{login}` | 204 or 404 |
| `GET /user/{id}` | The account with that id, else 404 |
| `GET /orgs/{org}/memberships/{login}` | For the organization's installation token or a member: `state: active` with the `user`, else 404. Anyone else gets 403. `POST /_mock/membership` makes a person leave |
| `GET /repos/{o}/{r}` | With `id`, `full_name`, `created_at`, `fork` (with `parent` and `source` for a `fork_of`) and `permissions` (`admin`, `maintain`, `push`, `triage`, `pull`) for the caller. The `id` follows from the seed, so the same seed gives the same `id` after a reset and a restart, and it stays through `POST /_mock/rename`. `created_at` is the seed's `created_at` for the repository, or `2020-01-01T00:00:00Z` when the seed names none, and a rename keeps it |
| `GET`, `PATCH /repos/{o}/{r}/issues/{n}` | A pull request is an issue with `pull_request` too. `PATCH` takes `state` |
| `GET /repos/{o}/{r}/pulls/{n}` | `head` and `base` with `ref`, `sha` and `repo` |
| `GET /repos/{o}/{r}/contents/{path}?ref=` | base64 JSON, or the raw file with `Accept: application/vnd.github.raw` |
| `GET /repos/{o}/{r}/branches/{b}`, `/git/ref/heads/{b}` | The branch's commit |
| `GET /repositories/{id}` | `GET /repos/{o}/{r}` of the repository with that id |
| `GET /repos/{o}/{r}/git/matching-refs/heads`, `…/tags` | Every branch or tag; `409` for a repository with no commit |
| `GET /repos/{o}/{r}/git/commits/{sha}`, `/git/trees/{sha}`, `/git/blobs/{sha}` | Git objects by ID (#472): a commit's `tree` and `parents`; one tree level with `path`, `mode` (`040000` for a tree), `type`, `sha` and a blob's `size`, and `truncated`; a blob as base64 JSON, or its raw bytes with an `Accept` that names `raw`. Any object of the repository answers, also one no branch reaches any more. `recursive` is not served (422), and an ID of another kind is 404. The request log's `detail` is `<kind> <sha>` |
| `GET /installation/repositories` | With an installation token |

### GraphQL, at `/api/graphql` and `/graphql`

It parses the query, fragments included, and answers exactly the fields asked for; a field it does not know is
null. It knows `viewer`, `user(login)`, and `repository(owner, name)` with its usual scalar fields,
`viewerPermission`, `defaultBranchRef`, `parent`, `pullRequest(number)`, `issue(number)`, `issueOrPullRequest`
and `pullRequests(headRefName)`. A repository the caller may not read is `null` with a `NOT_FOUND` error, which
`gh` prints as "Could not resolve to a Repository". Proven with gh 2.106: `gh api user`, `gh repo clone`,
`gh pr view <n> --json isCrossRepository`, `gh pr checkout <n>`, `gh auth status`.

### git smart HTTP

`/{owner}/{repo}.git/info/refs`, `git-upload-pack`, `git-receive-pack` (also without `.git`), by
`git http-backend`. An anonymous request to a private repository gets 401 with `WWW-Authenticate: Basic`, so git
asks its credential helper. Reading needs read access (else 404 "Repository not found"), pushing needs write
(else 403). Every push that changes refs is recorded.

### The GitHub App manifest flow and webhooks

- `POST /organizations/{org}/settings/apps/new?state=` (and `/settings/apps/new`) with the form field
  `manifest` creates the App at once, installs it on the organization, and redirects to the manifest's
  `redirect_url?code=&state=`.
- `POST /app-manifests/{code}/conversions` (once per code) answers `id`, `slug`, `client_id`, `client_secret`,
  `webhook_secret` and `pem`, a new RSA key.
- `GET /app`, `GET /app/installations`, `GET /app/installations/{id}` and
  `POST /app/installations/{id}/access_tokens` need an RS256 JWT signed with that key: `iss` the App's ID or
  client ID, `exp` in the future and at most 10 minutes after `iat`. The `ghs_` token lasts an hour and reads the
  organization's repositories, and writes them when the manifest asked for `contents: write`.
- The App's client ID and secret also work for the web flow above.

### Model: `POST /v1/messages`

Anthropic's Messages API. It answers `model.reply` as one text block, whole or as server-sent events
(`message_start` to `message_stop`) when `stream` is true. `POST /v1/messages/count_tokens` answers 10.
`GET /` answers 200, which `box.sh` checks to see that the proxy is reachable. It records each call's model and
last user message.

### Brain: `POST /mcp`

MCP over streamable HTTP with JSON answers: `initialize` (names an `Mcp-Session-Id`), notifications (202),
`tools/list`, and `tools/call` for `put_page` (recorded with all its arguments) and `get_page`.

## Test control: `/_mock/`

Control requests are not in the request log. Bodies are JSON.

| | |
|---|---|
| `POST /_mock/reset` | Back to the seed: repositories rebuilt, tokens, Apps and every record forgotten |
| `GET /_mock/requests[?since=<seq>&kind=<kind>]` | The log: `seq`, `method`, `path`, `query`, `status`, `who` (login, `installation:<id>`, `app:<slug>`), `kind` (`oauth`, `api`, `graphql`, `git`, `manifest`, `model`, `brain`, `root`, `other`), `detail` |
| `GET /_mock/pushes` | Each push: repository, who, and every ref's old and new commit |
| `GET /_mock/refs/{o}/{r}` | Every ref of a repository now |
| `GET /_mock/file/{o}/{r}/{path}?ref=` | A file at a ref, raw |
| `GET /_mock/pages` | Pages written with `put_page` |
| `GET /_mock/model` | Model calls |
| `GET /_mock/apps` | Apps made through the manifest flow, with their installations and secrets |
| `POST /_mock/installations` | Installs the App on an account, as its install link does: `{"account": "alice", "app": "<slug>", "permissions": {"contents": "write"}}` (`app` may be left out with one App; without `permissions` the installation grants the App's own). The account's `type` is `Organization` for the seed's organization and `User` for any other. Asked again for the same account, it changes only what the installation granted. The answer is the installation: `id`, `app_id`, `account`, `type`, `permissions` |
| `GET`, `POST /_mock/webhooks` | Deliveries sent; send one: `{"event": "issues"\|"pull_request", "action": "opened", "repository": "acme/widgets", "number": 1, "app": "<slug>", "badly_signed": false}`. The answer is the delivery with the receiver's status. `"event": "installation"` (actions `created`, `deleted`, `suspend`, `unsuspend`) and `"installation_repositories"` (`added`, `removed`) take `"repositories": ["acme/widgets"]` and no number; their payload has `installation` with `id`, `account.login`, `account.type`, `repository_selection`, `permissions` and `suspended_at`, and `repositories`, or `repositories_added` and `repositories_removed`. An issue's and a pull request's payload carry `updated_at`, the time of the delivery |
| `GET`, `POST /_mock/tokens` | Every token issued; issue a pair for `{"login": "alice"}` without the web flow |
| `POST /_mock/tokens/expire` | Expire access tokens now: `{"token": "..."}`, `{"login": "alice"}`, or `{}` for all. Refresh tokens stay valid |
| `POST /_mock/brain`, `POST /_mock/model` | `{"fail": 500}`: every `/mcp` request, or every `/v1/messages` request, answers that status until `{"fail": 0}` or a reset |
| `POST /_mock/lifetime` | `{"access_seconds": 660}` makes new access tokens short, so a Box renews within minutes |
| `POST /_mock/default-user` | `{"login": "bob"}`: whom `authorize` signs in without `login=` |
| `POST /_mock/membership` | `{"login": "alice", "member": false}` |
| `POST /_mock/access` | `{"repository": "acme/widgets", "login": "alice", "permission": "none"}` |
| `POST /_mock/rename` | `{"repository": "acme/widgets", "name": "gadgets"}` renames the repository. It keeps its `id`, its commits, issues and access; the answer is `{"repository": "acme/gadgets", "id": 1004}`. The old name is a 404 afterwards for the API and for git: the mock does not redirect as GitHub does. A name another repository has is a 422. A reset gives the seed's names back |
| `POST /_mock/issue` | `{"repository": "acme/widgets", "number": 1, "state": "closed"}` |
| `POST /_mock/commit` | `{"repository": "acme/widgets", "branch": "main", "files": {..}, "binary": {..}, "modes": {..}, "remove": ["README.md"]}` adds one commit on top of the branch (the default branch when empty) and moves the branch to it; the answer is `{"commit": <sha>}`. With `"on": "tree"` or `"blob"` the commit is held back and lands right before the first such request by ID is answered, so a test moves a branch between a reader's tree and blob requests; the answer is `{"armed": "blob"}` |
| `GET /_mock/landed` | The held-back commits that landed: `repository`, `on`, `commit` |
| `POST /_mock/objects` | `{"repository": "acme/widgets", "sha": "<sha>", "answer": "missing"}` makes the object by that ID answer 404; `"truncated"` makes a tree leave out its last entry and answer `truncated: true`; `""` ends it. A reset ends all |
| `GET /_mock/ca.pem` | The CA |

## Pointing the Kitchen at it

The Kitchen needs no code change; its addresses are configuration.

| Setting | Value |
|---|---|
| `GITHUB_URL` | `http://<host>` (plain HTTP on 443 works, the port is shared) or `https://<host>` with the CA trusted |
| `KITCHEN_GITHUB_API_URL` | Unset: the Kitchen then uses `<GITHUB_URL>/api/v3`, which the mock serves |
| `GITHUB_CLIENT_ID`, `GITHUB_CLIENT_SECRET` | The seed's `oauth` pair (built-in: `Iv1.kitchenmock`, `kitchenmock-secret`) |
| Model proxy URL | `http://<host>`: the Kitchen posts to `<url>/v1/messages`, a Box's Claude Code takes it as `ANTHROPIC_BASE_URL` |
| Brain URL | `http://<host>`: the Kitchen posts to `<url>/mcp` |

The sign-in browser goes to `<GITHUB_URL>/login/oauth/authorize`, which redirects at once. A headless runner
follows that redirect with the Kitchen's session cookie, after `POST /_mock/default-user` to choose the person.

A Box's renewal URL (`GH_REFRESH_URL`) stays the Kitchen's; the Kitchen then refreshes at the mock.

A Kitchen that recognizes issue and pull request URLs only on `github.com` needs to accept `<GITHUB_URL>`'s host
too. That is the Kitchen owners' change; the mock serves `/{o}/{r}/issues/{n}` links in `html_url`.

## Pointing a Box at it

A Box needs three things: the CA, `GH_HOST`, and the token under the name `gh` reads for that host.

**1. Trust the CA**, once per Box (or in the Box image built for the e2e):

```sh
curl -fsS http://<host>/_mock/ca.pem | sudo tee /usr/local/share/ca-certificates/kitchen-mock.crt >/dev/null
sudo update-ca-certificates
```

`gh` and `git` (libcurl) read the system store. Instead of the store, `SSL_CERT_FILE=<ca.pem>` (gh) and
`GIT_SSL_CAINFO=<ca.pem>` (git) work too; the tests use those. Node ignores the system store, so the model and the
brain are given as `http://`, or Node needs `NODE_EXTRA_CA_CERTS`.

**2. `GH_HOST=<host>`** in the Box's `~/.kitchen-setup/env`, which every shell exports. The Kitchen can send it
as one more line on `box.sh secrets`' stdin. With it, `gh repo clone owner/repo` and `gh api user` go to the mock,
and the clone's remote is `https://<host>/owner/repo.git`.

**3. The token as `GH_ENTERPRISE_TOKEN`.** `gh` reads `GH_TOKEN` only for github.com: with `GH_HOST=localhost` and
`GH_TOKEN` alone, `gh api user` answers 401 "Requires authentication". The change in `images/box/bin/gh`:

```diff
 GH_TOKEN=$(bash "$(dirname "$self")/../github-token.sh" get)
-export GH_TOKEN
+export GH_TOKEN GH_ENTERPRISE_TOKEN=$GH_TOKEN
 exec "$real" "$@"
```

Unconditional, because git runs `bin/gh auth git-credential` from programs that may not have `GH_HOST`, and gh
ignores `GH_ENTERPRISE_TOKEN` for github.com.

and in `images/box/box.sh`, step `github`, git's credential helper for the mock host too:

```diff
-for host in github.com gist.github.com; do
+for host in github.com gist.github.com ${GH_HOST:+"$GH_HOST"}; do
```

`box.sh` already reads `env` before that step; `gh api user` for `user.name` and `user.email` then asks the mock
(`<id>+<login>@users.noreply.github.com`). Nothing else in `box.sh` or `github-token.sh` names github.com.

## Tests

`go test ./internal/e2e/kitchenmock` drives the mock over HTTP and with the real `git`: the web flow with PKCE and
state, refresh rotation and the old token refused, expiry on demand, 404 without access, clone, push of a branch
and reading it back, a read-only push refused, the manifest conversion, a JWT from the wrong key refused, an
installation token, a signed and a badly signed webhook, the model whole and streamed, `put_page`, and Git objects by
ID with modes, a commit that lands before the first blob, and missing and truncated objects (`objects_test.go`).

The `gh` tests (`TestBoxCommandsWithGh`, `TestGhSeesNoRepositoryWithoutAccess`) need port 443. `TestMain`
re-runs the test binary in a new user and network namespace (`unshare -rn`, then `ip link set lo up`) when the
machine allows it; else those two tests skip and say why. They also skip without `gh` on `PATH`.

## Not served

OpenAI's `/v1/responses` for Codex; GraphQL mutations and connections beyond `pullRequests`; SSH git; GitHub's
web pages other than the two above; rate limits.
