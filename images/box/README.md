# The Box image and the Box scripts

This directory is what a Box holds of the Kitchen: the scripts a Launch runs on the Box and the tool pins the Box
image is built from. It came from `moyn-dev/kitchen-setup`'s `box/`. The words are those of `kitchen/CONTEXT.md`.
This file is the contract a Launch is built against; `images/boxtest/tools.sh` checks it against the scripts.

| File | What it is |
|---|---|
| `box.sh` | Sets a Box up for a Launch Target. Every step skips what is there already, so a second Launch repairs a Box |
| `github-token.sh` | Hands out the Box's GitHub token and renews it shortly before it expires |
| `bin/gh` | `gh` with the token of the moment. First on `PATH` on the Box, and git's credential helper |
| `kitchen.py` | Reads a repository's `kitchen-setup.toml` (Python 3.11 or later, no packages). The file must be TOML 1.0: `tomllib` reads TOML 1.1 only from Python 3.15, and the Kitchen refuses TOML 1.1 before a Launch reaches the Box. A table or key it does not know is left out with one line on stderr, `kitchen.py: [network] is unknown to this version and left out`, so a file written for a newer Kitchen still works; its output on stdout is unchanged |
| `mise.toml`, `mise.lock`, `.mise/` | The pinned tools: Claude Code, Codex, `gh`, msb, Node and T3, locked for linux-x64 and macos-arm64 |

## The image

`mise run image:box:build-in-project` builds an image in a Sandcastle project and saves it as
`kitchen-box-<YYYYMMDD-HHMMSS>` (UTC) with `sc image save`. `mise run image:box:promote` points the alias
`kitchen-box-latest` at one build. A Launch creates a Box with `sc create <machine> --image kitchen-box-latest`
in the Launch Project. `mise run image:box:update` moves the pins. The tasks are in `docs/usage.html`.

- Build and promote in the Launch Project. An image belongs to one project, and `sc create --image` looks there.
- The build machine is an ordinary Machine. In a project with a Project Domain it gets a public hostname and a
  Machine Certificate like any other, so each build orders one certificate.
- The image holds the apt packages, the login user's mise tools under `~/.local`, and `~/.kitchen-setup/box` as
  built. It holds no secret and no repository. A Box made from it installs nothing at Launch, unless the pins
  moved since the build. Then `box.sh` installs what is missing.
- The tools are in the login user's home on the machine the image was built on. A Box therefore must have the
  same login user, which machines of one project have. Do not create a Box with `sc create --home-share`: the
  project's shared home would hide the image's.
- The image's sshd does not penalise connections that never authenticate, which `sc connect` makes. See "sshd" below.

## A Launch, in order

Every command runs on the Box as its login user, through `sc connect <machine> -- '<command>'`, with
`SANDCASTLE_PROJECT` naming the Launch Project. The login user has `sudo` without a password. `box.sh` uses it for
apt, the group `kvm`, a DHCP setting, an sshd setting and `loginctl enable-linger`.

The Box must have its devices and `security.nesting` before step 2. `box.sh` checks `/dev/kvm` and `/dev/vsock`
when `kitchen-setup.toml` asks for `kvm`; it adds no device itself.

### 1. Send the files

Send this directory as `box/`, and the repository's `kitchen-setup.toml` from the Launch's branch beside it when
the repository has one. The tar holds `box/...` and optionally `kitchen-setup.toml` at its root:

```sh
tar --no-xattrs -C <dir holding box/ and kitchen-setup.toml> -c box [kitchen-setup.toml] |
  sc connect <machine> -- 'mkdir -p ~/.kitchen-setup && rm -f ~/.kitchen-setup/kitchen-setup.toml && tar -x -C ~/.kitchen-setup'
```

The `rm` drops a `kitchen-setup.toml` of an earlier Launch when the repository has none now. Send the copy of this
directory that belongs to the Kitchen's own release, not the image's: a Box keeps the scripts of its last Launch.

### 2. Secrets, the Box, the pairing: one connection

One `sc connect` costs seconds, so the three run in one, with the secrets on stdin and both streams merged:

```sh
sc connect <machine> -- "{ bash ~/.kitchen-setup/box/box.sh secrets && echo '== 4. box' &&
  bash ~/.kitchen-setup/box/box.sh <owner>/<repo> <kind> <n> <proxy-url> <t3-port> &&
  echo '== 5. pairing' && bash ~/.kitchen-setup/box/box.sh pair; } 2>&1"
```

The phase headings `== 4. box` and `== 5. pairing` are the caller's, printed by `echo` in that command, so they
arrive in order with the Box's output. The Kitchen also reads `== 4. box` as the Box's signal that it wrote the
renewal secret this Launch sent, and ends the secret before it. It is a signal and no proof: anything that
prints that line into the output earlier, such as a login file a setup task left, makes the Kitchen end a secret
the Box still holds, and the Box renews nothing until it is launched again. Phase 4 holds some of T3's output too: what `t3 project add` and
`t3 thread start` print, and the unit's status and the last 20 lines of `~/.kitchen-setup/t3.log` when T3 does
not answer after a restart. The pairing link itself only follows `== 5. pairing`.

After it restarts `kitchen-t3.service` or `kitchen-router.service`, `box.sh` asks once a second whether the unit
answers, for up to 180 tries and 180 seconds: a first start takes as long as the host's disk needs. After 15 tries it prints
`<unit> does not answer yet: waiting up to 3 minutes while it starts`, once. It stops earlier, with a line that
starts `!! <unit>`, when the unit is `failed` or `inactive`, or when systemd has started it again three times
since the wait began (`Restart=on-failure` brings a crashed unit back every 5 seconds, so a crash loop ends the
wait after about 15). A T3 that does not answer stops the Launch with exit 1; a router that does not answer
fails its step and the Launch goes on. Both waits fit in the 25 minutes the Kitchen gives this connection
(`kitchen/src/actions/launch/run.rs`): three minutes each, plus one last ask.

#### `box.sh secrets`

Stdin is `KEY=value` lines, one each, with the value quoted for bash (`printf '%s=%q\n'`): the files it writes are
sourced. It writes `~/.kitchen-setup/env` (mode 0600) and, when a renewal secret is among them,
`~/.kitchen-setup/github-renewal` (mode 0600). It removes `~/.kitchen-setup/github-refresh`, where a Box launched
before #296 kept its launcher's refresh token. It takes the lock `~/.kitchen-setup/github-token.lock`, so a
renewal under way finishes first. Exit 0.

| Key | |
|---|---|
| `GH_TOKEN` | Required. The Kitchen's GitHub App installation token (`ghs_`) for this Box's repository alone, which lives an hour. The Box clones, pushes and runs `gh` with it. It is never a person's token |
| `PROXY_API_KEY` | Required when `<proxy-url>` is not `-`. The key for the model proxy |
| `GH_RENEWAL_SECRET`, `GH_RENEWAL_URL`, `GH_TOKEN_EXPIRES_AT` | Optional, all three or none. With them the Box renews `GH_TOKEN` itself (below). The secret is worth nothing at GitHub: only the Kitchen that made it renews with it. `GH_TOKEN_EXPIRES_AT` is seconds since 1970. Without them the Box keeps `GH_TOKEN` as sent, and a renewal secret of an earlier Launch is removed |
| `GH_GIT_NAME`, `GH_GIT_EMAIL` | The launcher's GitHub name (else login) and `<id>+<login>@users.noreply.<host>`. The step `github` makes them git's `user.name` and `user.email` when none is set, so commits are the launcher's. An installation token cannot ask GitHub who the launcher is |
| `GH_HOST` | Optional. The hostname of a GitHub Enterprise Server, without scheme or port, when the Kitchen's `GITHUB_URL` is not github.com. `gh` and `git` on the Box then use that host over HTTPS on port 443, with the same token. The Box must trust the host's certificate through its system store |
| `<NAME>` | Each Repository secret that has a value, by the name `kitchen-setup.toml` gives it |

`env` gets every line except `GH_RENEWAL_*` and `GH_TOKEN_EXPIRES_AT`. Every shell on the Box exports `env`.

#### `box.sh <owner>/<repo> <kind> <n> <proxy-url> <t3-port>`

| Argument | |
|---|---|
| `<owner>/<repo>` | The repository. It is cloned to `~/<repo>` with `gh repo clone` |
| `<kind>` | `issues`, `pull` or `repo`. The caller validates it: any word but `pull` and `repo` is read as `issues` |
| `<n>` | The issue or pull request number; `-` for `repo` |
| `<proxy-url>` | The model proxy's base URL, for Claude Code (`ANTHROPIC_BASE_URL`) and Codex (`<proxy-url>/v1`, written to `~/.codex/config.toml`). `-` is an install without a model proxy: the agents sign in on their own, `agent.env` is emptied, and a Codex config an earlier Launch wrote for a proxy is removed |
| `<t3-port>` | The port T3 serves on, on every IPv4 address (`0.0.0.0`). kitchen-setup used 3773 |

The branch is `issues/<n>` for an issue (the local one, else origin's, else a new one from the default branch), the
head branch for a pull request, and the default branch for `repo`. A pull request from a fork stops the Launch.
An issue or pull request gets a T3 thread titled `#<n>` or `PR #<n>` that asks an agent to read it; `repo` gets
none.

#### `box.sh pair`

Prints a new T3 pairing link, valid 15 minutes. It needs `~/.kitchen-setup/env`, so it runs after `secrets` at
least once. It changes nothing else on the Box.

### Other forms

| Command | |
|---|---|
| `box.sh tools` | The packages and the pinned tools, then the check. Reads no secrets. The image build runs this |
| `box.sh kitchen` | What `~/.kitchen-setup/kitchen-setup.toml` asks for, run alone. Needs `~/.kitchen-setup/env` |
| `box.sh branch <issues\|pull> <n>` | In a clone: switch to the branch for `<n>`. Needs `~/.kitchen-setup/env` |
| `box.sh setup` | In a clone: the repository's mise task `setup`, if it has one. Needs `~/.kitchen-setup/env` |
| `box.sh serve <port> <clone>` | T3 in the shells' environment. The user unit `kitchen-t3.service` runs it at every boot |
| `github-token.sh get` / `renew` | Print the token, renewing it when it expires within 10 minutes / renew now |

## The Box's HTTPS names

Sandcastle's Caddy on the Box ends HTTPS for each of the Box's names and hands every request to port 3000, with
the name in its `Host` header. The step `router` puts a second Caddy there, as the login user: the user unit
`kitchen-router.service` runs the Box's `caddy` with `~/.kitchen-setup/router.caddyfile`, on `127.0.0.1:3000`.

| Name the browser asks for | Where the router sends it |
|---|---|
| `<port>.<name>`, port 8000 to 8999 | `127.0.0.1:<port>` on the Box |
| `<n>.<name>`, any other number | `404`, "Not a published port" |
| `/.kitchen-router`, any name | `204`, the router's own probe |
| any other name | T3, `127.0.0.1:<t3-port>` |

So a Box in a Launch Project with a Project Domain serves T3 at `https://<box>.<domain>`, with the Launch
Project's certificate. A port is served at `https://<port>.<box>.<domain>` once the Box carries the wildcard
name `*.<box>.<domain>` (`sc hostname add`), which has a certificate of its own. The Kitchen does not claim that
name: it needs an `sc login`, and the Kitchen has none. A name whose first label is all digits is read as a port, so such an explicit hostname never reaches T3. The names reach only the tenant's network, as every Machine Public Hostname. On a Box, port 3000 belongs to the router. When the step ends `done` or `already` it prints `Router: T3 at the Box's HTTPS names`; the Kitchen puts the links on the HTTPS name only after that line. A Box without
`caddy` skips the step with a warning, and T3 is reached only at its private address.

## sshd

OpenSSH 9.8 and later have `PerSourcePenalties` on by default. Ubuntu 26.04 ships OpenSSH 10.2. Among the penalties,
a source address that opens connections and closes them without trying to authenticate is refused for a while:
`noauth` counts 1s each, and from 15s on sshd drops every connection from that address, for longer on repeats.
Every `sc connect` runs `ssh-keyscan` first, which is one such connection for each key type it asks for (issue
298). The Kitchen reaches a Box only through `sc connect`, and a live transcript asks every three seconds, so after
about ten connects the Box stopped answering the Kitchen for 16 seconds at a time.

The step `sshd` writes `/etc/ssh/sshd_config.d/10-kitchen-box.conf`:

```
PerSourcePenalties noauth:0
```

That sets the one penalty the keyscan earns to nothing, for every address. The other penalties keep their values,
also for the tenant's own addresses: in OpenSSH 10.2 those are `crash`, `authfail`, `grace-exceeded` and
`refuseconnection`. Ubuntu's `sshd_config` includes `sshd_config.d/*.conf` before its own settings, and sshd
keeps the first value it reads for each penalty, so the name sorts early. The step runs `sshd -t` first: an sshd
whose configuration is already broken is left as it is, with `!! sshd refuses its configuration`. sshd refuses to
start on an option it does not know, so the step then tries the option with `sshd -t -o`; an sshd older than the
option is left as it is with `!! sshd refuses PerSourcePenalties noauth:0`. Both close `skipped`. After writing,
the step runs `systemctl try-reload-or-restart ssh`. The reload starts a new listener; sessions already open, the
Launch's own among them, keep running. The step is `already` when `sshd -T` shows `noauth:0`, or
`PerSourcePenalties no`.

Versions before this one wrote `PerSourcePenaltyExemptList` with the private address ranges into the same file,
which dropped every penalty for those addresses. The step writes the whole file, so the next Launch onto such a
Box replaces that line.

The step `check` reads sshd's configuration with `sshd -T`. It prints the effective `PerSourcePenalties` line, and
fails when sshd refuses its configuration, or has penalties and `noauth` is not 0, for instance because a drop-in
read earlier sets it. An sshd without penalties passes.

A Box made from an older image keeps the old behaviour until `box.sh` of this version runs on it. A Launch sends
the Kitchen's own copy of this directory, so launching the same target again repairs the Box, sshd included. New
Boxes get the setting from the image once a new one is built and promoted (`mise run image:box:build-in-project`,
then `mise run image:box:promote`; `mise run image:box:update` first if the pins should move too). A Box keeps
the image it was made from; promoting a new image does not change it.

## Output

The main form and `box.sh tools` write stderr into stdout, so an error stands under the step that made it. The
caller's `2>&1` does the same for `secrets` and `pair`. Lines a caller parses:

| Line | Meaning |
|---|---|
| `-- <name>: <what>` | A step starts. `<name>` matches `[a-z0-9.-]+` |
| `   <outcome> <n>s` | Three spaces: the step before ends. `<outcome>` is `done`, `already` (it was there and is unchanged), `skipped` (nothing asked for it) or `failed` (it failed and the Box goes on) |
| `!! <text>` | A warning. The Launch goes on |
| `Thread path: <path>` | The path of the thread's T3 page, such as `/threads/<id>`, relative to the T3 origin. `-` when T3's link is not a URL. Empty when T3 lists no such thread or cannot list its threads; the step then starts a thread. Printed for `issues` and `pull` only |
| `Pairing URL: <url>` | From T3, after `== 5. pairing`: the browser's pairing link. Its origin is the address T3 listens on; put the Box's HTTPS origin in front of its path and fragment |
| `App link: t3code://...` | From T3, after `== 5. pairing`: the link that adds the Box to the T3 desktop app |
| `!! t3 pair failed (exit <n>)` | On a line of its own: the pairing failed |
| `Router: T3 at the Box's HTTPS names` | The step `router` left a router that answers. `box.sh pair` prints it too when the router answers then |

A step that stops the script has no closing line. The steps of the main form, in order: `packages`, `kvm`,
`dhcp`, `sshd`, `tools`, `check`, `github`, `repo`, `kitchen-setup.toml`, `setup`, `proxy`, `shells`, `t3`,
`router`, `project`, `thread`. `box.sh tools` prints the first six. kitchen-setup closed phase 4 as `already` when no step printed
`   done <n>s` or `   failed <n>s`.

Everything T3 prints after `== 5. pairing` can hold a pairing token, as words or as a QR code. Keep none of it in a
log, except the `!! t3 pair failed` line.

## Exit codes

| Form | 0 | Not 0 |
|---|---|---|
| `secrets` | written | the files could not be written |
| main form | the Box is set up. The repository's `setup` task may have failed (step `setup` closes `failed`) | 1: a pull request from a fork, `kvm` required and missing, a pinned tool missing (`box.sh: missing on this box: <tools>`), an sshd that refuses its configuration or keeps the `noauth` penalty (see "sshd"), T3 not answering after its restart, a missing argument, a missing `~/.kitchen-setup/env`, or a `<proxy-url>` without `PROXY_API_KEY` (bash's `unbound variable`, inside the step `proxy`). Any other command that fails, such as `gh repo clone`, ends the script with its own code |
| `pair` | links printed | T3's own code, after `!! t3 pair failed (exit <n>)`; 1 without `~/.kitchen-setup/env` |
| `tools` | every pinned tool answers, and sshd has no `noauth` penalty | 1 with `box.sh: missing on this box: <tools>`, `box.sh: sshd refuses its configuration: <why>` or `box.sh: sshd penalises connections that never authenticate (noauth)`, or the failing command's code |

## The GitHub token

The token is the Kitchen's GitHub App installation token for the Box's repository alone (#296). It may push,
open pull requests and comment on issues there when the launcher can write to the repository, and only read when
the launcher can only read. The Kitchen asks GitHub that again at every renewal, so the token a renewal brings may
do more or less than the one before it. It reaches no other repository, unless the repository's
`kitchen-setup.toml` names siblings (below). Commits keep the launcher as author; pushes, pull
requests and comments are the App's (`<app>[bot]` on GitHub).

A repository names sibling repositories in `kitchen-setup.toml`:

```toml
[github]
repositories = ["7os-core", "7os-docs"]
```

Each is a repository of the same organization, named without the owner; at most 16, none twice. A name counts
only when the default branch's `kitchen-setup.toml` lists it too: the branch a Box is launched from does not
decide alone what the token reaches. The Kitchen then
mints the one token for the Box's repository and for each sibling where the launcher has at least the token's
access, and decides that again at every renewal. The Box does nothing for it: `gh` and `git` use the same token
for every repository on the GitHub host. `kitchen.py` checks the table with the Kitchen's words (another key in `[github]` is left out with a warning, and
`repositories` is still checked) and
`kitchen.py plan` prints the names (`github     the box's token also reaches, where its launcher may: ...`). It
cannot tell which of them the token reaches; the launch log does. A sibling the token does not reach answers
`git clone` with GitHub's "Repository not found". A Box that asked for siblings is open to its launcher only in
the Kitchen, and that is fixed when the Box is made: a Box that was made without siblings gets no token for
them, and its next Launch says to delete it and launch again (`docs/usage.html`, "Sibling repositories").

`git` and `gh` on the Box ask `bin/gh`, which asks `github-token.sh get`. With a renewal secret, `get` renews 10
minutes before `GH_TOKEN_EXPIRES_AT`: it POSTs `secret=<secret>` (form-encoded) to `GH_RENEWAL_URL`. The Kitchen
answers 2xx with two lines, `access_token=<token>` and `expires_at=<seconds since 1970>`. Any other answer leaves
the files as they were; a non-2xx answer's body is printed. The renewal rewrites `github-renewal`, then `GH_TOKEN`
in `env`. A renewal does not end the token before it.

What counts as a token is one rule, the same in the script (`token_shaped`) and in the Kitchen
(`InstallationToken::PATTERN`, which is also what the Kitchen removes from a transcript): it starts with `ghs_`,
has 20 or more characters after that from `A-Z a-z 0-9 . _ ~ + / = -` (base64 and a JWT), and is at most 4096
characters long. The rule fixes no length, because GitHub changed it: a token was 40 characters of
`[A-Za-z0-9_]`, and since 2026 it is `ghs_<app id>_<JWT>`, about 520 characters with `.` and `-` in it. Both pass.
An empty answer, an error page, a value with a line break or a quote in it do not. Never compare a token's length
with a fixed number.

The Kitchen refuses a renewal with `403` for what stands until a person changes something: no Box has the secret
(the Box was deleted, or a newer secret took its place since, as a successful Launch makes one do), the launcher is
no longer a member of the organization, the launcher can no longer read the repository, or the repository is no
longer the one the Box was launched for. It answers `503` for what may pass by itself: GitHub did not answer the Kitchen, or the Kitchen's
GitHub App lacks a permission a Box needs (the body names the permission and where an organisation owner accepts
it). The script tries three times, five seconds apart, on `503` and on no answer at all, and gives up at once on
every other status. A Box launched before #296 POSTs `refresh_token=` and gets `410`: launch it again.

A renewal that fails makes `get` fail, so `gh` and git get no token until a renewal succeeds or a Launch sends a
new one, even in the last 10 minutes the old token is still valid. kitchen-setup behaved the same.

## Files on the Box

Everything a Launch writes is under `~/.kitchen-setup`: `box/`, `kitchen-setup.toml`, `env`, `github-renewal`,
`agent.env` (the proxy's variables for Claude Code; empty without a proxy), `router.caddyfile`, `shell.sh` (sourced from the top of
`~/.bashrc`; a caller that needs the Box's environment sources it too), `t3.log` (T3's output since it last
started) and `github-token.lock`. Outside it: the clone `~/<repo>`, `~/.bashrc` (one line at its top),
`~/.codex/config.toml` with a proxy, the global git config, the user units
`~/.config/systemd/user/kitchen-t3.service` and `kitchen-router.service`, `~/.config/mise/` from `box.sh tools`, and, with `sudo`,
`/etc/systemd/network/10-netplan-eth0.network.d/kitchen-setup-dhcp.conf` and `/etc/ssh/sshd_config.d/10-kitchen-box.conf`.
