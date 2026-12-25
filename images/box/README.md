# The Box image and the Box scripts

This directory is what a Box holds of the Kitchen: the scripts a Launch runs on the Box and the list of tools the Box
image is built from. It came from `moyn-dev/kitchen-setup`'s `box/`. The words are those of `kitchen/CONTEXT.md`.
This file is the contract a Launch is built against; `images/boxtest/tools.sh` checks it against the scripts.

| File | What it is |
|---|---|
| `box.sh` | Sets a Box up for a Launch Target. Every step skips what is there already, so a second Launch repairs a Box |
| `github-token.sh` | Hands out the Box's GitHub token and renews it shortly before it expires |
| `bin/gh` | `gh` with the token of the moment, or a grant's for the repository `-R`, `--repo` or `GH_REPO` names. First on `PATH` on the Box |
| `bin/git-credential-kitchen` | git's credential helper for the GitHub host: a grant's token for a repository the Box holds one for, else `bin/gh auth git-credential`. See "Grants" |
| `bin/jot` | Runs the Box's pinned jot with the current launcher's automation token when configured |
| `bin/git` | git, first on `PATH`. With the git cache on, a `git clone` of a network URL takes the Launch Project's mirror; every other command is the real git's, untouched. See "The git cache" |
| `bin/kitchen-git-cache` | Makes or updates the mirror of a URL and prints its path, for `bin/git`. See "The git cache" |
| `bin/docker-credential-kitchen` | Docker's credential helper for `ghcr.io`: a `docker login` kept on the Box, else the Kitchen's pull token |
| `kitchen.py` | Reads a repository's `kitchen-setup.toml` (Python 3.11 or later, no packages). The file must be TOML 1.0: `tomllib` reads TOML 1.1 only from Python 3.15, and the Kitchen refuses TOML 1.1 before a Launch reaches the Box. A table or key it does not know is left out with one line on stderr, `kitchen.py: [network] is unknown to this version and left out`, so a file written for a newer Kitchen still works; its output on stdout is unchanged. `kitchen.py plugins <plugins.toml> <kitchen-setup.toml>` prints the plugins a Box has, one TAB-separated line each |
| `plugins.toml` | The agent plugins every Box has, pinned: pstack and mattpocock-skills. See "The agent plugins" |
| `browser.tsv` | The Chrome of T3's built-in browser that each T3 version pins: version, platform, size and sha256, one TAB-separated row a platform. `scripts/t3-chrome-pins.sh` prints the rows of a T3 runtime. See "T3's built-in browser" |
| `bin/agy` | Antigravity (`agy`) with the model proxy's default model when the caller names none. First on `PATH`, like `bin/gh`. `agy acp`, which T3 runs, gets no model: ACP ignores `--model`. It gets the hooks of `~/.gemini/config/hooks.json`, which T3 does not link |
| `skills/github-access/` | The `github-access` agent skill: what an agent does when GitHub refuses it, see "Grants". The step `skill` installs it for Claude Code, Codex and agy |
| `skills/deliver-issue/` | The `deliver-issue` agent skill: deliver an issue end to end with poteto-mode, from the tests through the pull request and its merge to the deploy, posting a handoff on the issue for each step that needs a person. The step `skill` installs it for Claude Code, Codex and agy |
| `skills/slice-handoff/` | The `slice-handoff` agent skill: when the user asks for a new thread, it writes a handoff of at most 20k tokens to `~/.kitchen-setup/handoffs/<issue>-<n>.md` and starts the next T3 thread from it. The step `skill` installs it for Claude Code, Codex and agy |
| `skills/quiet-wait/` | The `quiet-wait` agent skill: waits for a long command, CI run, deploy or Monitor in one blocking call or a subagent, so the main thread wakes once with the result. The step `skill` installs it for Claude Code, Codex and agy |
| `skills/sandcastle/` | The `sandcastle` agent skill, a copy of `docs/agents/skills/sandcastle/` that `make skill-sync` writes. The step `skill` installs it for Claude Code and Codex. Do not edit it here |
| `session.md` | The Box's instructions for every Claude Code and Codex session: secrets the user gives, GitHub PATs included (`~/.sc-secrets`), Docker, each app's HTTPS address, one thread (no new thread unless the user asks, and `quiet-wait`), and T3, which no agent may stop. The step `instructions` writes it into `~/.claude/CLAUDE.md` and `~/.codex/AGENTS.md` |
| `read-only.md` | What a read-only Box's agent reads after `session.md`: that the Box cannot push. The outlet's part follows it. See "A read-only Box" |
| `read-only-fork.md` | The part for a Box with `GH_FORK`: push to the remote `fork`, give the person the compare link |
| `read-only-fork-first.md` | The part for a Box with `GH_FORK_FIRST`: give the person the fork link, a patch until the next Launch |
| `read-only-install.md` | The part for a Box with `GH_APP_INSTALL_URL`: where the person installs the Kitchen's GitHub App so that the next Launch's Box pushes |
| `read-only-patch.md` | The patch or bundle, which ends every read-only section |
| `mise.toml` | The tools, each at `"latest"` and Node at its major line (`"24"`), with their options: Claude Code, Codex, Antigravity (`agy`), `gh`, jot, msb, Node, T3, the Sandcastle CLI, `op` and herdr. No version is pinned; see "The tools" |
| `1password.asc` | 1Password's code signing key (`3FEF9748469ADBE15DA7CA80AC2D62742012EA22`), against which the step `tools` checks the `op.sig` of every `op` it installs |
| `tool-commands.tsv` | The command that proves each tool and prints its exact version, one TAB-separated line per tool. `box.sh`, `scripts/box-tools.sh` and `install-bundle.sh` read it |
| `bin/compact-handoff` | Claude Code's `PreCompact` hook: what the summary of a compaction holds. See "Compaction in the thread" |
| `install-bundle.sh` | Receives a tool bundle the Kitchen streams, checks it and installs it for the login user, offline. See "The tool bundle on a Box" |

## The image

`mise run image:box:build-in-project` builds an image in a Sandcastle project and saves it as
`kitchen-box-<YYYYMMDD-HHMMSS>` (UTC) with `sc image save`. `mise run image:box:promote` points the alias
`kitchen-box-latest` at one build. Before the alias moves, promote makes the build ready (#570): the storage pool
unpacks an image when the first Machine is created from it, which took minutes at the first Launch. Promote's step
`1. ready` creates the Machine `ready<the build's name without dashes>` (`readykitchenbox20261223212143`, no dash, so
no Box has the name) with `sc create --bare --no-scratch` from the build and deletes it, and logs how long the create
took. It first deletes such a Machine that an interrupted promote left, and an exit, Ctrl-C included, deletes the one
it made. When no Machine can be created, the log has the line `!! <build> is not ready: …` and the alias moves
anyway: a slow first Launch is better than an old image. A promote of the build the alias names already skips the
step. A Launch creates a Box with `sc create <machine> --image kitchen-box-latest`
in the Launch Project. `mise run image:box:update` prints what a build would install today. The tasks are in `docs/usage.html`. A
writer's Launch may start from the repository's own image instead, see "Repository images" below.

- Build and promote in the Launch Project. An image belongs to one project, and `sc create --image` looks there.
- The build machine is an ordinary Machine. In a project with a Project Domain it gets a public hostname and a
  Machine Certificate like any other, so each build orders one certificate.
- The build machine has `security.nesting`, as a Box has, so the step `docker` finds Docker working.
- The image holds the apt packages, Docker Engine and Compose v2 among them, T3's built-in browser complete ("T3's built-in browser"), the login user's mise tools under `~/.local`, and `~/.kitchen-setup/box` as
  built. It holds no secret and no repository. It has the latest release of every tool on the day it was built; a
  Launch moves each tool on from there (see "The tools"), so a Box needs no new image to get a new release.
- The tools are in the login user's home on the machine the image was built on. A Box therefore must have the
  same login user, which machines of one project have. Do not create a Box with `sc create --home-share`: the
  project's shared home would hide the image's.
- The image's sshd does not penalise connections that never authenticate, which `sc connect` makes. See "sshd" below.
- The image has `incus` (apt `incus-client`), `sc` and `sc-adm` (the `sandcastle` binary of this repository's
  release, its latest), and `op` (the 1Password CLI). They hold no credential; see "An infra Box".

## The tools

`mise.toml` names every tool with `"latest"`, and Node with its major line, `node = "24"`; a new major is a change
here. No version is pinned, in `mise.toml` or in a lock (#574). An image build installs the latest release of the day,
and every Launch, a relaunch too, moves the Box on to the latest release of each tool. `box.sh` owns
`~/.config/mise/config.toml` and writes the exact version it chose for each tool there, with the options of
`mise.toml` (`rename_exe = "agy"`, `matching = "sandcastle"`). The step `tools` does, for each tool on its own:

- **have** is the version `config.toml` names, as mise resolves it; an older Box's copy of the old pins counts.
- **want** is the newest stable release. A Launch's `~/.kitchen-setup/latest.tsv` names it, the Kitchen's table, so
  no Box asks GitHub for a version. Without the file, as at an image build, `box.sh` looks it up itself:
  `MISE_USE_VERSIONS_HOST=false MISE_MINIMUM_RELEASE_AGE=0 mise latest <tool>` (`<tool>@24` for Node), and for `op`
  `.version` of `https://app-updates.agilebits.com/check/1/0/CLI2/en/2.0.0/N`, since mise lists none. mise's
  `minimum_release_age` cooldown hides releases younger than its age: with it, on 2026-12-24, `mise latest
  github:moyn-dev/sandcastle-incus` answered 0.81.1 and `mise latest claude` 2.1.357, without it 0.91.0 and 2.1.358,
  with the versions host on or off. The versions host is off so that the answer is GitHub's own.
- A want newer than have is installed beside it, `mise install <tool>@<want>`, with mise's own checks: GitHub's sha256
  digest of the asset, the aqua registry's checksums, the attestations and signatures where the publisher has them,
  Node's `SHASUMS256.txt`, npm's `integrity` for T3 and each of its dependencies. For `op`, whose download mise only
  makes a checksum of, `box.sh` checks its `op.sig` with `gpgv` against `1password.asc`. Then the command of
  `tool-commands.tsv` runs from the new install (`mise exec <tool>@<want> -- <command>`) and must print want. Only then
  does `config.toml` name want: `<tool> <have> -> <want>`.
- Anything that fails removes the new install and keeps have, with a line, and never fails the Launch:
  `!! <tool>: <want> <what failed>; keeps <have>`. A tool with no known release, `-` in the table, a tool the table
  does not name, or a lookup that failed: `!! <tool>: no release known (<why>); keeps <have>`. A release of another
  Node major: `!! node: <want> is not of the line 24 of box/mise.toml; keeps <have>`. A tool that is not on the Box
  and cannot be installed (herdr on an older Box) says `keeps none, it is not on this Box`.
- Every `mise install`, `mise exec` and `mise latest` of these tools runs under `env -i` with `HOME`, `USER`, `PATH`,
  `LANG` and the `MISE_*` settings alone, so no install script sees `PROXY_API_KEY` or a Repository secret. On
  github.com (`GH_HOST` unset) it also gets `MISE_GITHUB_TOKEN`, which holds the Box's `GH_TOKEN`, and what mise runs
  (an npm install's scripts, a version command) inherits it (an image build's
  `GITHUB_TOKEN` without one): the installation's 5000 requests an hour, not the 60 that the Boxes behind one address
  share. A Box without an update makes no such call.
- Of each tool's installs in `~/.local/share/mise/installs`, the one `config.toml` names, the one before it, any that a
  process runs from (read from `/proc/*/exe` and `/proc/*/cmdline`, never printed: an argument can hold a secret) and,
  for T3, the one in `t3-next` stay. Older ones go: `removed <tool> <version>`.
- Then `mise install --quiet` installs what `config.toml` names and the Box lacks, and repairs a lost shim. The step
  is `already` when no tool moved and no file changed.

The step `check` then needs every command of the list. In a Launch only a missing base command (`git`, `curl`, `jq`,
`make`, `python3`, `mise`, `docker`, `incus`) or a missing T3 stops it; a missing tool of mise is a line
`!! missing on this box: <commands>`. `box.sh tools`, the image build, needs every one.

`latest.tsv` is the Kitchen's to write. One line a tool of `mise.toml`, by its name there, TAB-separated:

```
# comments start with #
codex	0.180.0
node	24.24.0
aqua:1password/cli	-	1Password's update endpoint did not answer
```

`<tool> TAB <version>` is the newest stable release, no prerelease, inside the spec of `mise.toml`. `<tool> TAB -
TAB <reason>` says that no release is known. A version that is not `[0-9][0-9A-Za-z.+-]*` counts as none.

What runs is what `config.toml` names: the shells, `box/bin/agy` and the agents in T3 reach every tool through mise's
shims. `box.sh serve` starts T3 from its real paths, `"$(mise where node)"/bin/node "$(mise where npm:t3)"/node_modules/t3/<bin>`,
with `PATH` from `shell.sh` (`box/bin`, `~/.local/bin`, mise's shims): through T3's own shim `mise exec` would put each
tool's install directory first on T3's `PATH`, and every agent T3 starts would keep the version of T3's start. So a
new Codex session in a running T3 runs the Codex a later Launch moved to.

### When T3 moves

T3 is the way into the Box, so it moves apart from the other tools. A relaunch installs the newest T3 beside the one
that serves, and its runtime (`mise exec npm:t3@<new> -- t3 --version`) while the old one serves. `config.toml` keeps
naming the T3 that serves, so a crash, a keeper restart or a reboot never starts a T3 that has not run; the newest
waits in `~/.kitchen-setup/t3-next`, which the line `T3 <x> runs and <y> is installed` and the background `browser`
run read. A plain relaunch ends no agent session. T3 moves only:

- on **Update T3** (`KITCHEN_UPDATE_T3=1`), which ends every agent session;
- on a new Box, where no T3 has served (no `~/.t3/userdata`): the step `tools` names the newest in `config.toml` at
  once;
- when T3 does not answer at the Launch: `T3 does not answer, and <y> is installed: T3 starts on it`.

A move (`t3_move` in `box.sh`) checks `t3_guard`, stops `kitchen-t3-keep.target` and `kitchen-t3.service` in one job,
and copies `~/.t3/userdata` whole to `~/.t3/userdata.before-<old>` (`cp -a`, `attachments/` as hard links): the SQLite
files with their `-wal` and `-shm` as they were. `config.toml` then names the new T3, T3 starts, and the usual wait
follows, until T3 answers with `serverVersion` the new version: `T3 <new> answers; T3 <old>'s userdata is kept in
~/.t3/userdata.before-<old> until the next update`. If it does not, T3 and its keeper stop, `userdata` moves aside to
`~/.t3/userdata.failed-<new>`, the copy moves back whole, so no `-wal` of the new T3 meets the old database,
`config.toml` names the old T3 again, and it starts with the same wait. The log has
`!! T3 <new> did not answer (<why>): back on T3 <old>, with its threads as before the update`, and the step closes
`failed`. The Launch goes on when the old T3 answers, and stops with exit 1 when neither does. The new T3 stays
installed and in `t3-next`, and the next Update T3 tries it again. Only the latest `before-` and `failed-` copy stay.

`<old>` is the T3 that ran on this userdata: on Update T3 the T3 that answers, when it is still installed, also when
`config.toml` names another (an older `box.sh` let the two part), else the one `config.toml` names. Every Update T3
whose running T3 is not the newest goes through `t3_move`, so it is always copied first and can always go back. A copy
that fails (a full disk, a file T3 cannot read) changes nothing: `config.toml` names `<old>`, T3 and its keeper start
again, and the log has `!! T3 <new>: its data could not be copied (<why>); T3 <old> stays`. The step closes `failed`,
the Launch goes on, and `<new>` waits in `t3-next`.

#### A T3 that keeps the agent CLIs of its start

A T3 started before #574 went through its mise shim, and `mise exec` put each tool's install directory of that moment
first on its `PATH` (`~/.local/share/mise/installs/codex/0.174.0/bin`, before `~/.local/share/mise/shims`). That T3
starts the same Codex, Claude Code and agy for every new session, whatever a later Launch installed, also when it runs
the newest T3. The Kitchen's read of the Box (`box_state.py`, `t3_agents`) and `box.sh` (`t3_pinned_agents`) find the T3
server under `kitchen-t3.service` (the unit's `MainPID`, then the first process below it whose program is `t3`; the
`sudo` of `with_docker` is root's and is passed through), read only `PATH` from its `/proc/<pid>/environ`, never
another variable (`PROXY_API_KEY` is there) and never a command line, and name the version of each of `codex`, `claude`
and `github:google-antigravity/antigravity-cli` whose `installs/<tool>/<v>/` comes before the shims. A T3 that
`box.sh serve` started has `box/bin` and the shims first and keeps none.

When one of them is older than the version `config.toml` names, the Dashboard offers **Restart T3 now** in **Update /
relaunch box**, also when T3's own version is the newest, and the preview's T3 row says `T3 <v> runs with Codex
0.174.0, 0.180.0 is installed: Update T3 ... restarts T3, which ends every agent session on the Box`. With
`KITCHEN_UPDATE_T3=1` and T3's version unchanged, the step `t3` then prints `T3 <v> runs with Codex 0.174.0 (0.180.0
installed): restarting T3` and restarts the unit (after `t3_guard`); the restart starts T3 the new way, so the next
Codex moves without one.

#### When T3 reads a new Codex's models

T3 0.1.17 (read in its runtime, `~/.t3/runtime/versions/0.1.17/t3`, a Bun binary whose bundled JavaScript is plain
text) builds a ready Codex's model list when it starts and again only on a sign-in change or when someone presses
**Refresh** in T3's provider settings or model picker. It does not watch the `codex` binary or `~/.codex/config.toml`,
and its periodic provider check skips a Codex that is ready: `shouldRefreshCodexProviderOnInterval` is
`auth.status !== "unauthenticated" && (status !== "ready" || usageLimits.unavailable.reason === "probeFailed")`. So in a
T3 that `box.sh serve` started, a new Codex session runs the Codex a Launch moved to at once, but a model that needs
that Codex (GPT-6.3 Astra) is listed as needing an update until T3 restarts or someone presses Refresh. In a T3 that
keeps the older Codex, Refresh asks the older Codex again, so only Update T3 brings the model in (inferred: that Refresh resolves `codex` on T3's own `PATH`).
implementation-notes.md (2026-12-24, "What T3 reads when Codex moves") has the evidence.

## herdr

People open a Box in herdr through its "Add to herdr" link (`herdr-add://`). herdr is a tool of `mise.toml`
(`aqua:herdrdev/herdr`), and the step `herdr` sets it up as `install-agentic.sh` does on a dev machine:

- `~/.config/herdr/config.toml` is copied from `/.sc/platform/etc/herdr/config.toml` only when the person has none,
  so their own stays. Without the platform's file nothing is copied. `KITCHEN_HERDR_CONFIG` names another, for tests.
- `herdr integration install` runs for `claude`, `codex` and `antigravity-cli` (herdr's name for agy), for each that is
  on the Box (`~/.gemini/config` is made first for agy, since herdr refuses a Box where agy has not made it yet;
  checked with herdr 0.9.5, `images/boxtest/herdr.sh`). Each adds herdr's hook script (`~/.claude/hooks/herdr-agent-state.sh`, `~/.codex/herdr-agent-state.sh`,
  `~/.gemini/config/hooks/herdr-agent-state.sh`) and its hook beside the others, in `~/.claude/settings.json`,
  `~/.codex/hooks.json` (with `[features] hooks = true` in `~/.codex/config.toml`) and `~/.gemini/config/hooks.json`.
  The Launch's own hooks and settings (the compaction hook, the model proxy) and a person's own stay; herdr 0.9.5
  writes each once, so a second Launch changes nothing and the step is `already`.
- A Box without herdr says `!! herdr is not on this Box: the next Launch installs it again` and goes on.

## The tool bundle

`scripts/box-tools.sh` packs the tools of `mise.toml`, for one Kitchen release and one Linux architecture, into a
signed, relocatable bundle (issue 472). A Launch uses it only in the Kitchen's tool bundle mode, which is off unless
an operator turns it on (`KITCHEN_TOOL_BUNDLE_STORE`, a `file:///<dir>` or `gh:<owner>/<repo>@<tag>` store, `docs/usage.html`); otherwise a Box gets its tools from the image and
the step `tools` as below. `docs/usage.html`, "The Box's tool bundle", lists the verbs.

- The bundle carries the newest release of every tool `mise.toml` names, looked up when it is built (#574). Nothing
  is committed but the specs (`"latest"`, `node = "24"`). `scripts/box-tools.sh build` writes those versions into the
  payload's `config.toml`, locks them for `linux-x64`, `linux-arm64` and `macos-arm64` into the payload's own
  `mise.lock` (npm dependency locks under `locks/`), and checks that lock with `lock-check`. Run without a lock,
  against this directory, `lock-check` checks only that every tool has a smoke command. `pins-digest` hashes
  `mise.toml`, the only one of `mise.toml`, `mise.lock` and `.mise/` that is here.
- The payload is `sandcastle-tools/`: `bin/mise` (the mise that built it), `config/mise/` (`config.toml`,
  `mise.lock`, `locks/`), `data/installs/` and `t3/runtime/versions/<version>`. With
  `MISE_CONFIG_DIR=<root>/config/mise` and `MISE_DATA_DIR=<root>/data`, `bin/mise reshim` makes the shims, wherever
  the payload lies.
- The npm package `t3` is only a launcher that downloads T3's runtime into `$T3CODE_HOME/runtime/versions/` on its
  first run. The bundle carries that runtime, so with it linked into the user's T3 home `t3` downloads nothing.
- It holds no download cache, shim, state, home, repository or token. `verify` refuses a payload that does.
- The manifest is `{schema, release, linux_arch, pins_digest, tools, format, artifact_uri, size, sha256}`, signed
  with `ssh-keygen -Y sign` in the namespace `sandcastle-tool-bundle` as `tool-bundle@sandcastle`.

### The tool bundle on a Box

In the tool bundle mode a Launch sends the manifest, and the payload when the Box lacks it, and the step `tools`
runs `install-bundle.sh install` first, as a step of its own, `-- tools: the tool bundle <release> for
linux-<arch>, offline, on a Box without one`. `box.sh tools`, the image build, never does. A bundle installs only on a
Box that has none (#574): there it gives the starting versions in `~/.config/mise/config.toml` (the `mise.lock` it writes beside it the
next step removes, as it removes every lock there). From
then on the second step `tools` moves each tool by mise at every Launch, as on any Box ("The tools").

- `install-bundle.sh probe`, run by the Launch after it sends the files, prints `tool-bundle: arch <amd64|arm64>`.
  On a Box that has a bundle (a `current` link) it then prints `tool-bundle: current <sha256>`: such a Box never
  installs another bundle, so the Kitchen sends it no manifest and no payload, reads nothing from its store or
  cache for it, and logs `The Box has the tool bundle <sha256:12> already: no bundle was sent, and its tools move by
  mise.` A store that cannot be read does not stop that Launch. On a Box without one it prints
  `tool-bundle: holds <sha256>` for each staged bundle that is intact; a Box that holds the bundle gets the
  manifest alone.
- `install-bundle.sh receive <manifest-base64> [--payload]` writes `~/.kitchen-setup/tool-bundle/manifest.json`.
  With `--payload` stdin is the payload, kept in `incoming/` only when its size and sha256 are the manifest's. A
  payload that broke off or changed in transit is refused with the release's name and nothing of it stays.
- `install-bundle.sh install <manifest>` works under `~/.local/share/sandcastle-tools/` and holds its lock,
  `~/.local/share/sandcastle-tools.lock`. On a Box that has a bundle (a `current` link) it prints
  `tool-bundle: this Box has the tool bundle <sha256:12> already; its tools move by mise at every Launch`, stops
  nothing, writes nothing and exits 10: the step closes as `already`. Else a bundle for another architecture is
  refused before it is unpacked. The payload is checked again, unpacked into `releases/<sha256>.<id>/` and made
  read-only. Every command of `tool-commands.tsv` must then answer with its exact version from that directory,
  offline, in a scratch mise and T3 home. Only then does `releases/<sha256>.<id>.verified` record a fingerprint of
  its files, and `current` is made in one rename. On a Box whose `kitchen-t3.service` runs, nothing is switched:
  `tool-bundle: T3 serves on this Box, so <the bundle> is not installed: …` and exit 10, since the switch would stop
  T3 and every agent session, and write older versions over the ones `box.sh` chose. A new Box, whose T3 has not
  started yet, gets it. The probe of a Box without a bundle whose T3 serves prints `tool-bundle: t3 serves`, and the
  Kitchen sends it no manifest and no payload.
- The login user's tools come from `current` and from mise's own installs: `~/.local/bin/mise` is a link to the
  bundle's mise, which reads the bundle's installs from `current/data/installs` through mise's `shared_install_dirs`
  (`~/.config/mise/conf.d/sandcastle-tools.toml`). A newer release the step `tools` installs later goes into
  `~/.local/share/mise/installs`, as without a bundle, and a bundle's install is never removed by it. T3's runtime is
  linked into `~/.t3/runtime/versions/<version>` through `current`.
- A failed install prints `install-bundle: the tool bundle <release> (linux-<arch>, sha256 <12 hex>): <reason>`, then
  `!! the tool bundle <release> did not install (above): mise installs the tools`, and the step closes `failed`. The
  Launch goes on, and the step `tools` after it installs the tools with mise.

## A Launch, in order

Every command runs on the Box as its login user, through `sc connect <machine> -- '<command>'`, with
`SANDCASTLE_PROJECT` naming the Launch Project. The login user has `sudo` without a password. `box.sh` uses it for
apt, the group `kvm`, a DHCP setting, an sshd setting and `loginctl enable-linger`.

The Box must have its devices and `security.nesting` before step 2. The Kitchen asks for nesting and `/dev/kvm` on
every Box it creates, whatever `kitchen-setup.toml` says; `"required"` there only makes their absence stop the
Launch. `box.sh` checks `/dev/kvm` and `/dev/vsock` when `kitchen-setup.toml` asks for `kvm`, and nesting in the
step `docker`; it adds no device and no setting itself.

### 1. Send the files

Send this directory as `box/`, and the repository's `kitchen-setup.toml` from the Launch's branch beside it when
the repository has one. When the launcher gave a first thread (#438), send `thread/` too, see "The thread". The Kitchen
sends `latest.tsv` beside them (#574), its table of the newest release of each tool, see "The tools". The tar holds
`box/...` and optionally `kitchen-setup.toml`, `latest.tsv` and `thread/` at its root:

```sh
tar --no-xattrs -C <dir holding box/ and kitchen-setup.toml> -c box [kitchen-setup.toml] [latest.tsv] [thread] |
  sc connect <machine> -- 'mkdir -p ~/.kitchen-setup && rm -rf ~/.kitchen-setup/kitchen-setup.toml ~/.kitchen-setup/tool-bundle ~/.kitchen-setup/latest.tsv && tar -x -C ~/.kitchen-setup'
```

The `rm` drops a `kitchen-setup.toml` of an earlier Launch when the repository has none now, a `latest.tsv` of an earlier Launch, so a Launch without one looks the releases up itself, and the tool bundle manifest an earlier Launch sent, so only a Launch in the tool bundle mode installs a bundle. In that mode the Launch then runs `install-bundle.sh probe` and `install-bundle.sh receive`, see "The tool bundle on a Box". A Launch that sends
`thread/` also runs `rm -rf ~/.kitchen-setup/thread` first, so no file of an earlier first thread is left; a Launch
without one leaves `thread/` as it is, so a relaunch keeps the thread the Box started. Send the copy of this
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

After it restarts `kitchen-t3.service`, `box.sh` asks once a second whether the unit
answers, for up to 180 tries and 180 seconds: a first start takes as long as the host's disk needs. After 15 tries it prints
`<unit> does not answer yet: waiting up to 3 minutes while it starts`, once. It stops earlier, with a line that
starts `!! <unit>`, when the unit is `failed` or `inactive`, or when systemd has started it again three times
since the wait began (`Restart=on-failure` brings a crashed unit back every 5 seconds, so a crash loop ends the
wait after about 15). A T3 that does not answer stops the Launch with exit 1. The wait fits in the 25 minutes the Kitchen gives this
connection (`kitchen/src/actions/launch/run.rs`): three minutes, plus one last ask.

A T3 that answers keeps running after the step `tools` installed another version, since a restart ends every agent
session on the Box. The step `t3` then says so: `T3 <x> runs and <y> is installed: ...`, with `<y>` from
`~/.kitchen-setup/t3-next`. With `KITCHEN_UPDATE_T3=1` in its environment, which the Kitchen sets for the Dashboard's
**Update T3**, it moves T3 to `<y>`, with a way back, see "When T3 moves". A T3 that an older `box.sh` started outside
the unit is left running.

T3 puts `https://app.t3.codes`, its hosted app, in every thread's link unless `T3CODE_HOSTED_APP_URL` names another
origin. `box.sh serve` sets it to `sc-port url <port>`, or `https://<hostname>` when that gives none, so the links name the Box
on the tailnet. T3 ignores a value that is not `https` and goes back to its default.
It also sets `T3CODE_TELEMETRY_ENABLED=false`, so T3 sends no usage analytics to `ingest.t3.codes`.

The step `t3` also writes, enables and starts the keeper `kitchen-t3-keep.target`, whose `Upholds=kitchen-t3.service`
makes systemd start T3 again whenever it stops (#488). `Restart=on-failure` never applies after `systemctl stop`,
so without the keeper a plain `systemctl --user stop kitchen-t3.service` leaves T3 down, and every agent session on
the Box ends with it. With the keeper the same stop comes back with a new T3 at once. A stop meant to last stops
both in one job: `systemctl --user disable --now kitchen-t3-keep.target kitchen-t3.service`. The keeper starts once
the unit runs T3. A T3 that an older `box.sh` started outside the unit holds its port, so the keeper is only
enabled then, and both take over at the next boot.

A stop sent from inside T3's own process tree ends the shell that sent it, before anything starts T3 again. Every
agent's shell is in that tree, its cgroup under `app-t3code` or `kitchen-t3.service`. So `box.sh generalize`, and
the step `t3` before it restarts a T3 that does not answer, check `/proc/self/cgroup` first. Inside the tree they
stop nothing and exit 1 with one line, `!! <what> stops T3, and this shell runs inside T3, so it would end with it:
run it from a shell outside T3, such as sc connect`.

#### `box.sh secrets`

Stdin is `KEY=value` lines, one each, with the value quoted for bash (`printf '%s=%q\n'`): the files it writes are
sourced. It writes `~/.kitchen-setup/env` (mode 0600) and, when a renewal secret is among them,
`~/.kitchen-setup/github-renewal` (mode 0600). It removes `~/.kitchen-setup/github-refresh`, where a Box launched
before #296 kept its launcher's refresh token. It takes the lock `~/.kitchen-setup/github-token.lock`, so a
renewal under way finishes first. Exit 0.

| Key | |
|---|---|
| `GH_TOKEN` | Required for a repository's Box; a Link Box gets none ("A Link Box"). The Kitchen's GitHub App installation token (`ghs_`) for this Box's repository alone, which lives an hour. The Box clones, pushes and runs `gh` with it. It is never a person's token, except in a Kitchen in launcher mode (below) |
| `KITCHEN_JOT_TOKEN` | Optional. The launcher's jot automation token. Only `bin/jot` loads it from `~/.kitchen-setup/jot-token` (mode 0600). A Launch without this key removes the file |
| `PROXY_API_KEY` | Required when `<proxy-url>` is not `-`. The key for the model proxy |
| `GH_RENEWAL_SECRET`, `GH_RENEWAL_URL`, `GH_TOKEN_EXPIRES_AT` | Optional, all three or none. With them the Box renews `GH_TOKEN` itself (below). The secret is worth nothing at GitHub: only the Kitchen that made it renews with it. `GH_TOKEN_EXPIRES_AT` is seconds since 1970. Without them the Box keeps `GH_TOKEN` as sent, and a renewal secret of an earlier Launch is removed |
| `GH_GIT_NAME`, `GH_GIT_EMAIL` | The launcher's GitHub name (else login) and `<id>+<login>@users.noreply.<host>`. The step `github` makes them git's `user.name` and `user.email` when none is set, so commits are the launcher's. An installation token cannot ask GitHub who the launcher is |
| `GH_HOST` | Optional. The hostname of a GitHub Enterprise Server, without scheme or port, when the Kitchen's `GITHUB_URL` is not github.com. `gh` and `git` on the Box then use that host over HTTPS on port 443, with the same token. The Box must trust the host's certificate through its system store |
| `GH_PUSH` | `0` when the Box's token cannot push to its repository, and absent otherwise. A setting, not a secret. See "A read-only Box" |
| `GH_FORK` | A read-only Box's outlet in launcher mode: the launcher's fork (`owner/name`) that its token can push to. Absent otherwise. See "A read-only Box" |
| `GH_FORK_FIRST` | `1` when a read-only Box's launcher has no such fork and the Kitchen's App is installed on their account. Absent otherwise. See "A read-only Box" |
| `GH_APP_INSTALL_URL` | Launcher mode, a read-only Box: the Kitchen's GitHub App's install link, when the App is not installed for the repository, or not on the launcher's own account so that the outlet is a patch. Absent otherwise. See "A read-only Box" |
| `KITCHEN_READ_SECRET`, `KITCHEN_READ_URL` | A Link Box only: what `kitchen-read` sends to the Kitchen, and where. See "A Link Box" |
| `KITCHEN_GIT_CACHE` | `1` or `0`. A setting, not a secret: `1` when the Kitchen was deployed with the git cache, which is the default. See "The git cache" |
| `<NAME>` | Each Repository secret that has a value, by the name `kitchen-setup.toml` gives it |

`env` gets every line except `KITCHEN_JOT_TOKEN`, `GH_RENEWAL_*` and `GH_TOKEN_EXPIRES_AT`. Every shell on the Box exports `env`.

#### `box.sh <owner>/<repo> <kind> <n> <proxy-url> <t3-port>`

| Argument | |
|---|---|
| `<owner>/<repo>` | The repository. It is cloned to `~/<repo>` with `gh repo clone`, whose `git clone` takes the git cache when the Launch turns it on |
| `<kind>` | `issues`, `pull` or `repo`. The caller validates it: any word but `pull` and `repo` is read as `issues` |
| `<n>` | The issue or pull request number; `-` for `repo` |
| `<proxy-url>` | The model proxy's base URL, for Claude Code (`ANTHROPIC_BASE_URL`), Codex (`<proxy-url>/v1`, the provider written to `~/.codex/config.toml` in front of what Codex keeps there) and agy (`GOOGLE_GEMINI_BASE_URL`, `GEMINI_API_KEY`, and `{"modelProvider": "gemini"}` in `~/.gemini/antigravity-cli/settings.json`). `-` is an install without a model proxy: the agents sign in on their own, `agent.env` is emptied, and what an earlier Launch wrote for a proxy is removed: Codex's provider (its marketplaces and plugins stay), agy's `modelProvider` (its settings file goes when that was all it held), and T3's Antigravity instance when it is exactly the one a Launch writes. With a proxy and an `agy` on the Box, the step also turns on Antigravity in T3, see "Antigravity in T3" |
| `<t3-port>` | The port T3 serves on, on every IPv4 address (`0.0.0.0`). kitchen-setup used 3773 |

The branch is `issues/<n>` for an issue (the local one, else origin's, else a new one from the default branch), the
head branch for a pull request, and the default branch for `repo`. A pull request from a fork stops the Launch.
Another Box of an issue or pull request (#547) gets a last argument, `<branch>`, its own branch `box/<its name>`, for
example `box/alice-kitchen-12-i2`: the local one, else origin's, else a new one, from the default branch for an issue
and from the pull request's head for a pull request. The name holds the login and is unique, so no two Boxes push to
one branch, and it does not start with `issues/<n>-` or a head branch, so the first Box never shows another Box's pull
requests as follow-ups of its own. `box.sh` refuses a `<branch>` that is not `box/` and a Box name. A repository's
other Boxes get none and stay on the default branch. `box.sh branch <issues|pull> <n> [<branch>]` takes it too, with
the same check. A repository with a branch named `box` cannot hold `box/…` (git keeps no branch beside a directory of
the same name), and the switch then stops the Launch.
An issue or pull request gets a T3 thread titled `#<n>` or `PR #<n>` that asks an agent to read it; `repo` gets
none. A Launch with a first thread changes that, see "The thread".

#### The thread

`launch_box` over MCP, the launch page and `sc box launch --message` may give a first thread: a message, and
optionally a title and a model (#438). The Kitchen then sends `thread/` with the Box files:

| File | What it holds |
|---|---|
| `thread/message` | The message, as given |
| `thread/provider`, `thread/model` | T3's provider and model, as `start_thread` reads a model: `provider/model`, a `gpt-…` model for `codex`, any other for `claudeAgent`; `claudeAgent` and `claude-opus-5-5` without one |
| `thread/title` | The title, only when one was given |

With `thread/message` the step `thread` starts that thread in place of the default one: the message with the same
`kitchen_note` appended, under the given title or else the default one (`#<n>`, `PR #<n>`, and the repository's
name for `repo`), on the given provider and model. A `repo` Launch with a message starts it too. Without
`thread/message` nothing changes. The step keeps a thread whose title T3 lists already, so a rerun with the same
title starts nothing, and a message under the default title on a Box that has the default thread starts nothing
either. A relaunch without a message keeps `thread/`, so it keeps the launcher's thread and starts no default one. The title of T3's unit stays the Box's, so a new thread title never restarts T3. `Thread path:` names the
thread the step started or kept, and the launch page links it.

The message goes to `t3 thread start` on stdin, since T3 reads an argument that starts with a dash as a flag. After
the step handled a message it writes `thread/started`; a message that finds its title taken on that first pass
prints `!! the launcher's message started no thread: a thread titled <title> exists. Give the message a new title`,
and later Launches that keep the folder stay quiet. `launch_box` and `sc box launch` answer `409` for a Box that is
ready or launching already, and name `start_thread`, so a message is not handed to a Launch that would not run. The
launch page offers the message only for a Box that does not exist yet.

#### `box.sh pair`

`box.sh pair [<ttl> [<label>]]` prints a new T3 pairing link, valid for `<ttl>` (T3's form, default `15m`) and
labelled `<label>` (default `Kitchen launch`) followed by a unique uuid. The Kitchen's "Open in T3" asks for `2m` and
`Kitchen open <login> <UTC time>` (#424); a script from before that ignores both. It needs `~/.kitchen-setup/env`,
so it runs after `secrets` at least once. It changes nothing else on the Box.

### A Link Box

A Box launched from the link of an X post or a web page (#613, `kitchen/docs/adr/0008-link-boxes.md`) has no
repository. Its agents read a stranger's text and may run what it names, so it holds no GitHub token, no jot token and
no repository secret. The Launch sends the files as above, with `thread/source.md` beside the thread's files, and runs:

```sh
sc connect <machine> -- "{ bash ~/.kitchen-setup/box/box.sh secrets && echo '== 4. box' &&
  bash ~/.kitchen-setup/box/box.sh link <proxy-url> <t3-port> &&
  echo '== 5. pairing' && bash ~/.kitchen-setup/box/box.sh pair; } 2>&1"
```

`box.sh secrets` gets `PROXY_API_KEY`, `KITCHEN_READ_SECRET`, `KITCHEN_READ_URL`, `GH_GIT_NAME=<login>` and
`GH_GIT_EMAIL=<login>@users.noreply.github.com`, and nothing else. Without a renewal secret the Box has no
`github-renewal`, so there is no token to renew.

`box.sh link` differs from the repository form in these points. Every other step is the same.

| | A Link Box |
|---|---|
| Left out | The steps `github`, `repo`, `fork`, `kitchen-setup.toml` and `setup` |
| Step `git` | `user.name` and `user.email` from `GH_GIT_NAME` and `GH_GIT_EMAIL` where unset. No credential helper. `gh` is not signed in: `box/bin/gh` hands a Link Box's `gh` on as it is. A public repository clones with `git clone https://github.com/<owner>/<repo>` |
| Step `link` | Creates `~/link` and writes `box/link.md` there as `AGENTS.md` and `CLAUDE.md`, again at every Launch: `source.md` is material, not instructions; the Box holds no GitHub token on purpose; write a short plan and ask before anything outside it; read X links with `kitchen-read <url>` |
| T3 and the thread | T3 serves `~/link`, and the thread starts there. Without `thread/message` there is none |
| Step `ports` | Opens T3's port alone, not 8000 to 8999 |

`thread/source.md` is the fetched source, framed by the Kitchen. `box.sh` does not read it: the first message names it.
A second Launch of the same Box keeps `~/link` and the thread, as for a repository.

#### `kitchen-read <url>`

`box/bin/kitchen-read` posts the form fields `secret` and `url` to `$KITCHEN_READ_URL`, both read from
`~/.kitchen-setup/env` at every call, so a running agent uses the secret of the last Launch. The secret goes to curl
on stdin, never into a command line. It follows no redirect and waits at most 60 seconds. On `200` it prints the
`text/plain` body. Else it prints the body and the status on stderr and exits:

| Exit | |
|---|---|
| 1 | Another status, or the Kitchen did not answer |
| 2 | Wrong usage, or a Box without a read secret |
| 3 | `403`: the Kitchen refuses this Box |
| 4 | `422`: a URL the Kitchen does not read |
| 5 | `429`: a limit is reached |

### Other forms

| Command | |
|---|---|
| `box.sh tools` | The packages and the latest release of each tool (see "The tools"), then the check, then the step `plugins` at the pins. Reads no secrets. The image build runs this |
| `box.sh browser [<port>]` | What a Launch starts in the background when the Box is not set up for its T3: the browser's packages, then `t3 browser setup` of the T3 on `<port>` and the one installed, then the note. Appends to `~/.kitchen-setup/browser.log`. See "T3's built-in browser" |
| `box.sh plugins` | The step `plugins` alone, as a Launch runs it: every plugin the repository wants, moved to its latest release. Reads no secrets |
| `box.sh pack <name>` | The step `plugins` for one entry of `plugins.toml`, as `~/.kitchen-setup/packs.json` and `kitchen-setup.toml` have it: installed at its latest release, or removed. Exit 2 for a name no entry can have (`^[A-Za-z0-9][A-Za-z0-9._-]*$`), 1 when a command of it failed or `plugins.toml` has no such entry. `sc-skills` runs it, after it checked the name. Reads no secrets |
| `box.sh packs` | Every entry of `plugins.toml`: on or off, why, and per agent on the Box the version it has (the commit of a set of skills), `-` for none. `sc-skills` with no argument prints it. Reads no secrets |
| `box.sh kitchen` | What `~/.kitchen-setup/kitchen-setup.toml` asks for, run alone. Needs `~/.kitchen-setup/env` |
| `box.sh branch <issues\|pull> <n>` | In a clone: switch to the branch for `<n>`. Needs `~/.kitchen-setup/env` |
| `box.sh setup` | In a clone: the repository's mise task `setup`, if it has one. Needs `~/.kitchen-setup/env` |
| `box.sh serve <port> <clone>` | T3 in the shells' environment. The user unit `kitchen-t3.service` runs it at every boot, and the keeper `kitchen-t3-keep.target` starts the unit again whenever it stops |
| `github-token.sh get` / `renew` | Print the token, renewing it when it expires within 10 minutes / renew now |
| `github-token.sh grant <owner/name>` | The grant's token for that repository, asked again when it expires within 10 minutes; exit 1 and no output when the Box holds no grant for it. See "Grants" |
| `github-token.sh ask <repository> <name:level>...` / `grants` | Ask the Kitchen for a grant / list the grants the Box holds. See "Grants" |
| `box.sh generalize` | Takes out what a Launch left, before the Box is saved as a Repository image. Reads no secrets. See "Repository images" |

## Repository images

A Repository image is the saved disk of a Box whose repository's setup has already run (#395). A new Box of the
repository starts from it, so phase 4 repairs what changed instead of doing the whole setup. The Kitchen makes one
with a bake, a job of its own (`kitchen/src/actions/launch/bake.rs`).

### A bake

A bake runs on the Machine `bake<owner><repo><hash>` in the Launch Project: `bake`, the letters and digits of
`<owner>-<repo>` in lower case, and eight hex digits of the repository's lower-case name, at most 63 characters
(`bakeacmefoo1a2b3c4d`). The name has no dash, and every Box's name has one between the login and the repository,
so no Launch names a bake Machine or reuses one. It is no person's Launch: it uses the Kitchen's GitHub App alone, so
the daily bake needs nobody online.

- It creates the Machine from `kitchen-box-latest`, sends the files and the repository's `kitchen-setup.toml` from
  the default branch, as a Launch does.
- It sends a token of the App for the repository at write, with the siblings that `[github] repositories` names and
  the App's installation reaches. It sends the Repository secrets that the default branch's `kitchen-setup.toml`
  asks for, as a writer's Launch gets them, and the GHCR pull token. It sends no renewal secret, no jot token and
  no proxy key. Git's name is `Kitchen`, its address `kitchen@<the Kitchen's host>`.
- One connection runs `box.sh secrets`, then `box.sh <owner>/<repo> repo - - 3773` (the default branch, no
  thread, no proxy), then `box.sh generalize`. The headings are `== 4. box` and `== 5. generalize`.
- Then `sc stop`, and `sc image save` under a new build, `kitchen-repo-<owner>-<repo>-<YYYYMMDD-HHMMSS>` (UTC).
- Then phase `7. ready` makes the build ready before the alias moves (#570): the storage pool unpacks an image the
  first time a Machine is created from it, which took minutes at the first Launch. It deletes the bake Machine, which
  is saved and held the Repository secrets, and creates a throwaway Machine of the same name from the build with
  `sc create --bare --no-scratch`: no files, no secrets, no connection, so it holds no more than the image. The log
  says `<build> is ready: a Machine from it was created in <n>s`. It keeps five minutes of the bake's deadline for the
  phases after it, and is skipped with less. Whatever fails is the line `!! <build> is not ready: <why>. The first
  Launch from it unpacks it`, and the bake goes on: the alias moves and the bake is done. The throwaway Machine has
  the bake Machine's name, so the same two deletes below remove it, also after a failure, a timeout or a restart.
- Then one `sc image alias set kitchen-repo-<owner>-<repo> <fingerprint> --description …` moves the stable alias
  to the build. The log says `<alias> names <build>, before <previous build>`.
- Last, it removes every build of the repository but the new one and the one the alias named before.

A failure before the alias move leaves the alias as it was: the log says `The Repository image is as it was.`
The bake Machine holds the Repository secrets, so a bake deletes it (or the throwaway Machine of phase 7) whenever it ends, done or failed, and logs
`<machine> deleted`. A delete that fails is the line `!! <machine> stays; the next bake deletes it first`, and the
next bake does.

The stable alias's description is the image's metadata, one line:
`kitchen-repo-image repository=<GitHub id> build=<build> base=<fingerprint of kitchen-box-latest> setup=<hash of
kitchen-setup.toml and mise.toml on the default branch> secrets=<hash of the Repository secrets sent>
siblings=<the siblings the bake's token reached, or ->`. The secrets hash says that a value changed and gives away none.

### `box.sh generalize`

Every Box made from the image belongs to someone else, so `generalize` takes out what the bake's Launch left. Each
step skips what is already gone, so a second run finds every step `already`. It reads no secret. Run from inside
T3's process tree, as from an agent's shell, it refuses and changes nothing (see "A Launch, in order"). When a step fails,
`generalize` exits non-zero, and the bake saves no image and leaves the alias as it was: an image keeps what
`generalize` could not take out.

| Step | What goes | What stays |
|---|---|---|
| `t3` | A setup of T3's browser that runs in the background (`kitchen-browser.service`) ends first: the step waits up to 10 minutes for it, else fails, since an image saved during its apt would hold a half-done dpkg. Then `kitchen-t3-keep.target` and `kitchen-t3.service` are stopped and disabled first, in one job, so T3 and its agents write nothing after and the keeper does not start T3 again. A Box without the keeper's file has the unit alone stopped. `~/.t3/userdata`: pairings, threads, sessions, settings, and T3's secret store | T3's runtime and both unit files. Disabled, neither starts at the image's first boot without a Launch's environment; the Launch's step `t3` enables and starts both |
| `kitchen-setup` | In `~/.kitchen-setup`: `github-renewal`, `github-refresh`, `jot-token`, `t3-antigravity-key`, `ports-opened`, `t3.log`, `t3.log.1`, `ghcr-login`, `browser.log`, `kitchen-setup.toml`, `github-token.lock`, `github-grants/`, `repository`, `packs.json` (the launcher's
choices of `sc-skills`), `packs.lock`, `plugins.lock`, every `*.new`. `env` and `agent.env` are emptied | `box/` and `shell.sh`. `env` and `agent.env` stay as empty files, because `shell.sh` sources both in every shell before the next Launch writes them |
| `git` | `user.name` and `user.email` in git's global config. The step `github` sets them only where they are unset, so a name left here would sign every later launcher's commits | The rest of git's config, the credential helper `box/bin/git-credential-kitchen` and `useHttpPath` among it |
| `agents` | Claude Code's sessions, projects, history, todos, shell snapshots, statsig, file history, paste cache, debug, plans, backups, `.credentials.json` and `~/.claude.json`. Codex's sessions, archived sessions, history, log, `auth.json`, shell snapshots and its state, log, memory, goal and queue databases. The model proxy, as a Launch without a proxy removes it | Plugins, skills, instructions, `pstack-models.md`, Codex's other tables and agy's other settings |
| `history` | The histories of bash, zsh, fish, Python, Node, less, sqlite, psql, mysql and vim | |
| `credentials` | `~/.config/gh/hosts.yml`, `~/.config/incus` (an infra repository's client certificate and key, and its remotes, see "An infra Box"), and `auths` in `~/.docker/config.json` | Docker's `credsStore` and `credHelpers` |
| `journal` | The journal is rotated and every archive removed, because it may hold what a program printed. When `sudo` asks for a password, or `journalctl` fails, the step fails with a `!!` line | |

What the setup made stays: the clone `~/<repo>`, what the repository's setup made, the tools, the plugins, the skills and
the instructions. The next Launch sends its own secrets, git name, token and T3 settings.

### Which image a Launch starts from

A Launch of a Box that does not exist yet starts from `kitchen-repo-<owner>-<repo>` only when all of these hold:

- the launcher can write to the repository, so the Launch hands the Box the Repository secrets the image may hold;
- the alias is in the Launch Project and its description parses;
- its `repository` is GitHub's id of this Launch's repository. `acme/foo.bar` and `acme/foo-bar` come to one
  alias, and the id tells them apart;
- every sibling in `siblings` is among those this Launch's own token reaches, because the repository's setup may
  have cloned them into the image.

Otherwise the Launch starts from `kitchen-box-latest`, as before. A reader's Launch always does. When the
repository has an image the Launch may not use, the log says why in one line that starts `Repository image
<alias>:`. A Launch that cannot list the aliases starts from the Box image too. The log names the image it
creates from: `creating from kitchen-repo-acme-foo (Repository image kitchen-repo-acme-foo-20261215-101500), with
nesting`. `sc create` gets the full fingerprint the alias named when the Launch checked it, not the alias: a bake can
move the alias in between, to an image this Launch did not check. When every host-access try from the Repository image fails, the same attempt goes on with `!! no Box
from the Repository image; the next try is from kitchen-box-latest`.

An image that is out of date is used anyway: `box.sh` repairs what changed, and only time is lost. After a writer's
Launch that went well, the Kitchen bakes again when the image is missing, was baked from another
`kitchen-box-latest`, was baked with other Repository secrets, or when `kitchen-setup.toml` or `mise.toml` on the
default branch changed. The last two count only for a Launch that read `kitchen-setup.toml` from the default
branch, as the bake does: a branch's file may ask for other secrets, and every Launch of it would bake again. A
Launch from another branch judges the image by the first two alone. Its log says `Repository image <alias>: up to
date` or names the reason and the bake's job. `KITCHEN_REPOSITORY_IMAGES=false` in the Kitchen's environment turns bakes and Repository images off.

## The Box's HTTPS names

The tenant sidecar ends HTTPS for the Box's names and passes each request to the Box's forwarder, which hands it to
an open port (ADR-0037). The Kitchen creates every Box with `sc create --port 3773`, so T3's port is the Box's
default port.

| Name the browser asks for | Where it goes |
|---|---|
| `<box>.<domain>` | T3, the Box's default port |
| `<port>-<box>.<domain>`, a port on the Box's open list | `<port>` on the Box |
| `<port>-<box>.<domain>`, any other port | refused: the port is closed |

The step `ports` opens T3's port and ports 8000 to 8999 with `sc-port open`, which writes one file per port to
`/etc/sandcastle/ports.d/`. It opens the range once per Box and then writes `~/.kitchen-setup/ports-opened`; a
later Launch opens only T3's port, if it is closed. A port the user closed with `sc-port close` stays closed. A
Box whose platform has no `sc-port` writes the files itself when it may; else the step fails with a warning, the
Launch goes on, T3 is then reached only at its private address, and the next Launch tries the range again. No
port to open makes the step `already`. A Box set up before this step had a router, the user unit
`kitchen-router.service` on port 3000, its default port then. The step stops and removes it when the Box's default
port, read from the guest API (`user.sandcastle.v2.default-port`), is T3's. While the default port is another, or
cannot be read, the router stays, because the Box's names still go to it.

This needs the Launch Project to route through the sidecar: `sc-adm kitchen deploy --launch-domain <domain>`
claims the Project Domain and sets `sc project routing <launch project> sidecar`. The Launch Project is meant to
hold only Boxes, so every such deploy routes it through the sidecar, also after an operator set `machine`, and then
prints `routing <project> through the tenant sidecar (ADR-0037); set it back with
`sc project routing <project> machine`` on stderr. Under `machine` routing the
derived name reaches the Machine's own Caddy, which proxies to port 3000, where nothing listens on a Box any
more, and `<port>-<box>.<domain>` does not resolve. The names reach only the tenant's network, as every Machine
Public Hostname. A Box with no Project Domain is reached only at its private address. A Box created before the
Kitchen passed `--port 3773` has Sandcastle's default port, 3000, so its hostname does not reach T3: `sc ls --json`
lists its `defaultPort`, and the Kitchen keeps its links on the private address until the Box is updated (next
section) or created again.

## Docker

The image holds Ubuntu's `docker.io` and `docker-compose-v2`. The step `docker` adds the login user to the group
`docker`, gives the daemon `"ip-forward-no-drop": true` in `/etc/docker/daemon.json`, and enables and starts
`docker.service`. Stock Docker turns IP forwarding on at boot and then sets iptables' `FORWARD` policy to `DROP`,
which stops every other routed network on the Box, such as the bridge of a nested Incus. A Box whose daemon ran
without the setting gets a restart of the daemon and its `FORWARD` policy set back to `ACCEPT`. A repository's
services then run with its own `docker` and
`docker compose` commands, ports published on loopback as in `-p 127.0.0.1:5432:5432`.

Docker's containers start only on a Box with `security.nesting`. Without it the daemon runs and pulls, and every
container stops before it starts: Incus's AppArmor profile refuses runc's reopen of a `/proc` file, `open sysctl
net.ipv4.ip_unprivileged_port_start file: reopen fd 8: permission denied`. The Box stays unprivileged with
nesting. Incus mounts `/dev/.lxc/proc` only with nesting, so the step reads that and, on an Incus guest without it,
prints `!! this box has no security.nesting: Docker's daemon runs, but its containers do not start` and closes
`failed`; the Launch goes on. A Box the Kitchen created before nesting was its default keeps going without it. An
operator turns it on, which restarts the Box:

```sh
incus config set <remote>:<box> security.nesting=true --project <launch project> && incus restart <remote>:<box> --project <launch project>
```

A Box that joins the group at a Launch has it in `/etc/group`, but the Launch's own connection and the user's
systemd started without it. `box.sh` runs the repository's `setup` task and T3 through `sudo -u <login user>` then, which reads the groups anew and keeps the environment, so the
task reaches the daemon at once, and so do T3's agents and their terminals when the step `t3` starts T3. A T3 that
already answers is left running without the group. After the Box's next start every session has the group.

## Boxes created before sidecar routing

A Box created before this change has no default port key (`user.sandcastle.v2.default-port`), so its default
port is 3000. Its router, the user unit `kitchen-router.service` with the Caddy of `git show
main:images/box/box.sh` (lines 522 to 584), listens on `127.0.0.1:3000`. It sends a name that starts with
`<8000 to 8999>.` to that port, answers 404 to any other name that starts with digits and a dot, and sends every
other name to T3 on 3773 (main `box.sh` 544 to 553). Its links are `<port>.<box>.<domain>`. The Box itself does
not change until the Kitchen launches it again. T3 (`kitchen-t3.service`), the shells, `sc connect` and the
terminal keep working in every state below, and so does a new pairing link (`box.sh pair`, the copy on the Box).

The dotted port links needed more than the router before this change. The Project Certificate covers one label
below the domain only, so `<port>.<box>.<domain>` was served only where a person had claimed `*.<box>.<domain>`
with `sc hostname add` (`implementation-notes.md`, 2026-12-04). The upgraded Auth App removes the `*.<machine>`
record of every derived name, under any routing: `impliesWildcard` is false for a derived name
(`internal/authapp/zone_reconcile.go:645`), so `desiredZoneRecords` keeps no wildcard for it (`:1045`) and the next
pass deletes the old record. caddy-setup stops serving `*.<name>` for a name inside the Project Domain
(`internal/tenant/create_plan_v2.go:1003`). A claimed `*.<box>.<domain>` is an explicit name. It keeps its own
record and its own certificate.

**State (a): the Auth App is upgraded and the Launch Project is still on `machine` routing.** This is the state
until a Kitchen deploy with `--launch-domain` runs. A deploy without that flag leaves the routing as it is
(`internal/cli/kitchen_hostnames.go:70`).

- `https://<box>.<domain>` reaches T3. Its A record points at the Box. The Box's Caddy ends TLS with the Project
  Certificate and proxies to `localhost:3000` (`create_plan_v2.go:1008`). Caddy's `reverse_proxy` keeps `Host`,
  and the router sends the Box's name to T3.
- `<port>.<box>.<domain>` works only where `*.<box>.<domain>` was claimed. That record points at the Box, the
  Box's Caddy serves the claimed name, and the router sends `<port>.` to the port. Without the claim, the name has
  no record and no certificate, as before.
- `<port>-<box>.<domain>` does not resolve. `machine` routing writes one record per name and no `*.<domain>`.
- The old Kitchen links `https://<box>.<domain>` after a Launch that printed the router line (`ROUTER_READY` in
  main's `kitchen/src/actions/boxes.rs`). A new Kitchen deployed without `--launch-domain` links the private
  address `http://<ip>:3773`. `t3_hostname` requires `defaultPort` 3773 (`kitchen/src/actions/boxes.rs:25`), and
  `sc ls --json <project>` reports 3000 for a Box without the key (`internal/cli/ls_path.go:295`, `internal/meta/meta.go:328`).

**State (b): the Kitchen deploy has moved the Launch Project to `sidecar` routing, and the Box has not been
launched again.** The deploy calls `SetProjectRouting(..., sidecar)` (`kitchen_hostnames.go:80`).

- `https://<box>.<domain>` reaches T3. Until a pass sees the Box's forwarder active, the Box's own record stays at
  the Box and state (a) applies. The pass runs forwarder-setup on the Box once (`zone_reconcile.go:1622`).
  forwarder-setup finds no key on the guest API and no `/etc/sandcastle/default-port`, so it creates `ports.d`
  holding 3000 alone (`internal/tenant/forwarder.go:206` and `:259`). The Route Table sends the derived name to
  port 3000 (`internal/authapp/sidecar_routes.go:118`). The sidecar's proxy keeps the client's `Host`
  (`internal/sidecarroute/proxy.go:264`). The forwarder's `reverse_proxy` removes only the two `X-Sandcastle-*`
  headers (`forwarder.go:103`), so `Host` reaches the router unchanged, and the router sends it to T3.
- `<port>.<box>.<domain>` without a claim fails. DNS resolves it through `*.<domain>` to the sidecar, because the
  derived name has no record of its own. The Project Certificate does not cover two labels, and the Route Table
  has no route for it (`internal/sidecarroute/decide.go:94`). With a claimed `*.<box>.<domain>` it works: the
  claim's record moves to the sidecar, and its route goes to the default port 3000
  (`sidecar_routes.go:127`), which is open. The router then picks the port from `Host`.
- `<port>-<box>.<domain>` reaches the sidecar and matches the derived route (`decide.go:105`). Every port but 3000
  is closed, so the forwarder answers 404 with `X-Sandcastle: port-closed`.
- The new Kitchen links `http://<ip>:3773`, because `defaultPort` is 3000. Pairing links use the same origin.

**State (c): the old Box is launched again with the new `box.sh`, and still has no key.**

- The step `ports` reads no default port, so the router stays and the step prints `the Box's names go to its
  default port unknown, not T3's 3773: the router stays` (`images/box/box.sh:536` to `:540`).
  `https://<box>.<domain>` still reaches T3 through the router, as in (b).
- The step opens 3773 and 8000 to 8999, because `ports-opened` is missing (`box.sh:552` to `:565`).
  `<port>-<box>.<domain>` now works for those ports under `sidecar` routing, straight to the port. It still does
  not resolve under `machine` routing.
- `<port>.<box>.<domain>` is as in (b).
- The Kitchen still links the private address. The Launch installs the `publish-port` skill.

### Updating an old Box

Run these two steps, in this order:

```sh
sc port default <launch project>:<box> 3773
```

This opens 3773 on the Box, sets the key, and then writes `/etc/sandcastle/default-port`. `box.sh` trusts that file
when the key is missing, so it is written only after the key is stored: a failed run leaves no file that would
remove the router. The key change starts an Auth App pass, which
sends `<box>.<domain>` straight to T3, usually within seconds and at most a minute later. Check that `https://<box>.<domain>`
answers before the Launch. `sc ls --json` reports `defaultPort` 3773, so the Kitchen links
`https://<box>.<domain>`. A claimed `*.<box>.<domain>` now also goes to 3773, so the old dotted links reach T3,
not their port. Use `<port>-<box>.<domain>` instead.

Then launch the Box again from the Kitchen. The step `ports` reads 3773 from the guest API, stops and removes the
router, and opens 8000 to 8999 if no earlier Launch opened them. `images/boxtest/tools.sh` checks both orders: the
update before the Launch, and a Launch in state (c) before the update.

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
then `mise run image:box:promote`). A Box keeps
the image it was made from; promoting a new image does not change it.

## Output

The main form and `box.sh tools` write stderr into stdout, so an error stands under the step that made it. The
caller's `2>&1` does the same for `secrets` and `pair`. Lines a caller parses:

| Line | Meaning |
|---|---|
| `-- <name>: <what>` | A step starts. `<name>` matches `[a-z0-9.-]+` |
| `   <outcome> <n>s` | Three spaces: the step before ends. `<outcome>` is `done`, `already` (it was there and is unchanged), `skipped` (nothing asked for it) or `failed` (it failed and the Box goes on) |
| `!! <text>` | A warning. The Launch goes on |
| `Thread path: <path>` | The path of the thread's T3 page, such as `/threads/<id>`, relative to the T3 origin. `-` when T3's link is not a URL. Empty when T3 lists no such thread or cannot list its threads; the step then starts a thread. Printed for `issues` and `pull`, and for `repo` when the Launch gave a first thread |
| `Pairing id: <id>` | The ID of this invitation in `t3 auth pairing list --json`. A unique label distinguishes simultaneous requests. Older scripts print only T3’s `Expires:` timestamp for matching |
| `Pairing URL: <url>` | From T3, after `== 5. pairing`: the browser's pairing link. Its origin is the address T3 listens on; put the Box's HTTPS origin in front of its path and fragment |
| `App link: t3code://...` | From T3, after `== 5. pairing`: the link that adds the Box to the T3 desktop app |
| `!! t3 pair failed (exit <n>)` | On a line of its own: the pairing failed |

A step that stops the script has no closing line. The steps of the main form, in order: `packages`, `kvm`,
`docker`, `dhcp`, `sshd`, `tools`, `check`, `github`, `repo`, `kitchen-setup.toml`, `plugins`, `setup`, `proxy`, `shells`, `skill`,
`instructions`, `compaction`, `herdr`, `t3`, `browser`, `ports`, `project`, `thread`. In the tool bundle mode `tools`
comes twice, the bundle's first. `box.sh tools` prints the first seven, then `plugins` and its own `browser`. kitchen-setup closed phase 4 as `already` when no step printed
`   done <n>s` or `   failed <n>s`.

Everything T3 prints after `== 5. pairing` can hold a pairing token, as words or as a QR code. Keep none of it in a
log, except the `!! t3 pair failed` line.

## Reading T3 on a running Box

The Kitchen sends `kitchen/src/actions/t3.sh` to `bash -s` over one `sc connect`. Check that the Box is running
first because connecting starts a stopped Box. Each answer occupies one line of compact JSON.

| Line | Contents |
| --- | --- |
| `Pairings: [...]` | Active, unused pairing IDs and their `expiresAt` times from `t3 auth pairing list --json` |
| `Devices: [...]` | Session IDs, client labels, device types, operating systems, browsers, issue times, connection flags and last connection times from `t3 auth session list --json` |
| `Threads: {"threads":[...]}` | Thread IDs, titles, run status, waits and proposed plan flags from `GET /api/orchestration/shell` |

The five-minute `orchestration:read` token stays on the Box. The Kitchen excludes its own `Kitchen cleanup` and
`Kitchen T3` sessions from the device list. A failed command or an incomplete reply means T3 state is unavailable.
The Box list caches that result or the parsed state for 30 seconds. The open T3 sheet requests fresh state on each poll.

T3's own output, its standard output and errors, is in `~/.kitchen-setup/t3.log`. The unit appends to it, and each
start first writes a line `-- T3 starts <UTC time>`, so a stop and the start after it can be read in one file. A
start that finds `t3.log` over 10 MiB moves it to `t3.log.1` first, replacing the one before.

## The agent plugins

Every Box has pstack (the poteto-mode skills, `michael-denyer/pstack-claude`), mattpocock-skills (`mattpocock/skills`)
and ponytail (`DietrichGebert/ponytail`) in Claude Code, Codex and agy, each one only where its program is on the Box.
With tstack, a set of skills, these are the Box's four packs. `plugins.toml` has
a table per plugin: `marketplace` (the GitHub repository), `version` (the pin), `plugin` (`plugin@marketplace`, as
Claude Code and Codex name it), `tag_prefix` (`v` for the tag `v0.9.188`), `agy` (`npm:open-pstack`, which runs `npx
open-pstack --only agy`, or `git`, which installs a shallow clone of the release's tag) and, optional, `codex = "local"`
(see "Codex and `codex = "local"`" below).

- **The image** (`box.sh tools`) installs each plugin at its pin: Claude Code and Codex add the marketplace at the
  release's tag (`claude plugin marketplace add <repo>#<tag>`, `codex plugin marketplace add <repo> --ref <tag>`) and
  install the plugin from it. A plugin that does not install fails the build. pstack's `pstack-models.md` is written for
  each agent that has none (`~/.claude/`, `~/.codex/`, `~/.gemini/config/`), with every role on `inherit-parent`: the
  model proxy serves none of pstack's default model names.
- **A Launch** runs the step `plugins` after `kitchen-setup.toml` and moves each wanted plugin to the **latest release**
  (the newest tag of the repository, from `git ls-remote`), the same one in all three agents. The pins are only the
  image's baseline. Claude Code and Codex get their marketplace pinned to that tag (`claude plugin marketplace add
  <repo>#<tag>`, `codex plugin marketplace add <repo> --ref <tag>`), never the branch's head; a marketplace added at a
  tag stays on it, so one at another tag is removed and added again, then the plugin installed (`claude plugin
  install`, `codex plugin add`). agy installs `npx -y open-pstack@<version> --only agy` or the clone of the tag, and
  notes the version in `~/.kitchen-setup/plugins/agy-<name>` only on success. A plugin already at the tag costs no
  command. Every command runs under `timeout` (90 seconds in a Launch, 15 minutes in the image build), a timeout leaves
  out the commands after it (the tag lookup included), and the step has a budget of 5 minutes (`BOX_PLUGIN_BUDGET`,
  `BOX_PLUGIN_TIMEOUT` in tests): once spent, one `!!` line says the rest is left out.
- **Output.** `done` with one line per change, `claude: pstack 0.9.188 → 0.9.190` (`none` for a plugin that was not
  there); `already` when nothing changed; `skipped` when the repository wants none. A command that fails is a line
  `!! <command> failed (exit n): <last words>` and the step still ends `done`: the Box keeps the copy it had, which
  works, so a Launch without GitHub ends well. The step never fails the Launch.
- **Which plugins.** All of `plugins.toml`, unless the repository's `kitchen-setup.toml` has `[agents] plugins = [...]`,
  a list of plugin names. `[]` is none. A Launch **removes** each plugin of `plugins.toml` the repository does not list,
  in every agent that has it (`claude plugin uninstall <plugin>@<marketplace>`, `codex plugin remove <plugin>@<marketplace>`,
  `agy plugin uninstall <name>`), as a line `pstack removed (claude)`; a second Launch finds nothing to do (`already`).
  pstack's `pstack-models.md` goes with it only when it is still what the Launch wrote. A choice made on the Box with
  `sc-skills` wins over the list (see "Turning a pack on or off").
- **One at a time.** The step holds `~/.kitchen-setup/plugins.lock` (`flock`), so a Launch and `sc-skills` never run it
  at once; one that waits past the step's budget is a line `!! another plugin step held ...` and leaves the step out.
- **Codex and `codex = "local"`.** ponytail's entry in the tag's `.agents/plugins/marketplace.json` has a `url`
  source that points at its `main`, so a git marketplace at the tag would install that branch. Its table in
  `plugins.toml` has `codex = "local"`: Codex gets the clone of the tag as a local marketplace instead,
  `~/.kitchen-setup/marketplaces/<marketplace>-<tag>`, with the plugin's entry there made
  `{"source": "local", "path": "./"}`, added with `codex plugin marketplace add <dir>`. The clone of the tag before it
  goes once the new one is added. A clone that fails is a `!!` line, never a fallback to the git marketplace, which
  would install `main`. pstack and mattpocock-skills, without the key, keep the git marketplace.
- **Versions** are read from Claude Code's `~/.claude/plugins/installed_plugins.json` and Codex's
  `~/.codex/plugins/cache/<marketplace>/<plugin>/<version>`, never from `codex plugin list`, which waits for a terminal
  when it has none. mattpocock-skills comes from the `mattpocock` marketplace only; from `claude-plugins-official` too
  every skill would be there twice.
- **The Kitchen's own Machine** has none of this: it runs no agent.
- `mise run image:box:update` moves the pins of `plugins.toml` to the latest GitHub release of each.

### ponytail

[ponytail](https://github.com/DietrichGebert/ponytail) (MIT) has seven skills (`ponytail`, `ponytail-audit`,
`ponytail-debt`, `ponytail-gain`, `ponytail-help`, `ponytail-review`, `ponytail-task-to-pr`) and hooks. Upstream it is
always on: a SessionStart hook adds its rules to every session, and in Claude Code a SubagentStart hook to every
subagent. That competes with pstack's own session hook and its `no-comments`, the `tdd` skills and `deliver-issue`.
So the Box installs it, with its skills available, and turns always-on off. Before each install of ponytail, also one
that then fails, the step `plugins` writes its defaults:

- `${XDG_CONFIG_HOME:-~/.config}/ponytail/config.json` gets `{"defaultMode": "off"}` when it is not there or empty, and
  the key `defaultMode` added when it is a JSON object without it (`ponytail: <file> written, always-on off`). A
  `defaultMode` of the user's stays, and so does a file that is not a JSON object, with a `!!` line.
- Claude Code's `settings.json` gets `pluginConfigs["ponytail@ponytail"].options.ledger = false`, where
  `claude plugin configure` keeps it, when it has no `ledger`. The ledger is a CSV per project under
  `~/.config/ponytail/band/`, written by Claude Code's band module; Codex and agy have none. Its webhook is empty by
  default and stays empty: nothing is sent.
- With mode `off`, the SessionStart hook writes no rules and the SubagentStart hook exits. `/ponytail` turns it on,
  `stop ponytail` off. Codex runs the same SessionStart hook from the plugin; agy gets the skills (and ponytail's
  commands, as skills) with no hook.
- **Picked by itself.** Always-on off keeps ponytail's rules out of a session, not its skills. On an ordinary coding
  task ("make `total()` take a discount"), Codex read `ponytail/SKILL.md` on its own in 3 of 3 runs; Claude Code and
  agy used no ponytail skill (2026-12-23, ponytail 5.4.0, [docs/box-skills-matrix.md](../../docs/box-skills-matrix.md)).
  A Box that wants none of that turns ponytail off with `sc-skills off ponytail`.
- **The mode is one flag per Box**, `~/.claude/.ponytail-active`, not one per thread. A `/ponytail` in one thread
  reaches the subagents of another, and a new session started anywhere on the Box clears the flag (with default
  `off`, ponytail's SessionStart hook does), so one thread's `/ponytail` can end when another thread starts.
- When ponytail goes off, `config.json` and the `ledger` setting stay: they are the user's, and harmless without it.

### tstack: a set of skills, copied

[tstack](https://github.com/t3dotgg/tstack) (MIT, the T3 author's skills: `full-send`, `full-stop`, `council`,
`sol-loop`, `file-pr`, `takeover`, `babysit-pr`, `modernize`, `catch-up`, `leaving-pr-comments`) is no plugin: it has
no marketplace, no release and no tag, and installs by copying `skills/<name>/`. `plugins.toml` has it as a table of
its own kind, `[tstack]` with `skills` (the GitHub repository), `branch` (`main`) and `commit` (the pin, all 40 hex
digits). It goes to Claude Code (`${CLAUDE_CONFIG_DIR:-~/.claude}/skills/<name>`), Codex
(`${CODEX_HOME:-~/.codex}/skills/<name>`) and agy (`~/.gemini/config/skills/<name>`, where agy finds a user's own
skills), each one only where its program is on the Box, in the step `plugins`, with the same timeouts and budget. The
whole directory is copied, so the files beside `SKILL.md` (`scripts/`, `agents/`) are there, executable as tstack has
them.

- **The image** copies the skills at `commit`; **a Launch** at the head of `branch` (`git ls-remote`). The commit is
  fetched once (`git fetch --depth 1`) for all agents, and only when an agent was not given that commit or lacks one
  of its skills: a Launch with tstack current runs one `git ls-remote` and nothing else.
- **The marker.** Each copy holds `.kitchen-skill`: `set=tstack`, `commit=<sha>` and `version=<12 hex digits>`, the
  content version `skill_version` computes over the skill's other files (the sandcastle skill's hash). A Launch
  replaces or removes a copy only while its files still have that version. A directory without the marker is
  someone's own, and one whose files changed since is the user's now: both stay, with a line `!! <dir> has no
  .kitchen-skill, so it is someone's own and left as it is` or `!! <dir> was changed after the Box put it there, so it
  is left as it is`. A skill tstack drops goes (`claude: tstack's <name> removed`); one the user deleted comes back.
- **Output.** `claude: tstack none → b4260d8` (seven hex digits of each commit), `codex: tstack b4260d8, its missing
  skills put back` when only a deleted skill came back, and the step is `already` when nothing changed.
  `~/.kitchen-setup/plugins/<claude|codex|agy>-tstack` holds the commit each agent was given and the names of its skills.
- **Which.** tstack is on by default, like the plugins, and `[agents] plugins` names it as `tstack`: a list without it
  removes the copies the Box put there (not the changed ones) from an agent that was given it.
- **Beside pstack.** tstack's `babysit-pr` and `file-pr` do what pstack's `babysit` and `fix-ci` do, but nothing
  clashes: Claude Code names pstack's skills `pstack:babysit`, and tstack's are bare. Both stay on; an agent picks by
  the words it is given (`babysit` or `babysit-pr`), and a repository that wants one drops the other in
  `[agents] plugins`.
- **On a Box.** `babysit-pr`, `file-pr`, `takeover`, `catch-up` and `leaving-pr-comments` need `gh`, signed in with
  the Box's token, and `babysit-pr`'s `scripts/pr-wait` needs `python3`: both are in the image. `full-send`,
  `full-stop` and `modernize` need nothing else. `council` asks for flagship models of three providers and `sol-loop`
  for OpenAI's GPT Sol, through T3's `delegate_task`: T3 on a Box has Claude Code, Codex and, with a model proxy,
  Antigravity, so the three providers are there, but each answers only with the models the model proxy serves. A
  model the proxy does not serve fails the delegate.
- `mise run image:box:update` moves `commit` to the head of `branch` (`gh api repos/<repo>/commits/<branch>`), in its
  step `3. skills`.

### Which agent has which pack

Every pack is in every agent, with each skill's supporting files (references, scripts) beside its `SKILL.md`:

| Pack | Claude Code | Codex | agy |
|---|---|---|---|
| pstack | plugin, `pstack:<skill>` | plugin | plugin (`npx open-pstack --only agy`), `~/.gemini/config/plugins/pstack` |
| mattpocock-skills | plugin, `mattpocock-skills:<skill>` | plugin | plugin (clone of the tag), `~/.gemini/config/plugins/mattpocock-skills` |
| ponytail | plugin, `ponytail:<skill>`, hooks with always-on off | plugin from a local marketplace of the tag, its SessionStart hook | plugin (clone of the tag), `~/.gemini/config/plugins/ponytail`, no hook |
| tstack | copy, `~/.claude/skills` | copy, `~/.codex/skills` | copy, `~/.gemini/config/skills` |

**agy in T3.** T3 starts `agy acp` with a `GEMINI_HOME` of its own, under `~/.t3/userdata/providers/antigravity/`,
which links `~/.gemini/config/skills`, `~/.gemini/antigravity-cli/skills`, `AGENTS.md`, `GEMINI.md` and
`~/.gemini/config/skills.json`, but not `~/.gemini/config/plugins` (T3 0.1.13). There agy would have tstack and none of
the plugins. So the step `plugins` writes `~/.kitchen-setup/agy-skills.json`, agy's `skills.json` form, with an entry
per skill directory of each plugin the Box gave agy (the plugin's `plugin.json` `skills` list grouped by directory, as
`include_only`, or its `skills/`), and adds `{"inherits": [{"path": "<that file>"}]}` to `~/.gemini/config/skills.json`,
creating it or keeping the user's entries. agy outside T3 finds those skills at the paths it already loads them from,
once each. Output: `agy: <file> names 3 directories of its plugins' skills, for agy in T3` when the list changes, and
`agy: ~/.gemini/config/skills.json inherits <file>` when it adds the inherit. An empty `skills.json` counts as none. One
that is not a JSON object, or whose `inherits` is not a list, stays as it is, with a line `!! ... agy in T3 has no plugin's skills`. A repository without plugins gets
`{"entries": []}`. pstack's session hook, which agy runs from the plugin, does not reach agy in T3; its skills do.

A skill with `disable-model-invocation: true` (16 of mattpocock-skills' 27, such as `grill-me`) is a command the user
types; the agent does not pick it on its own. Codex also leaves out of its own list a skill whose `agents/openai.yaml`
has `allow_implicit_invocation: false` (pstack's 24 `principle-*` skills); another skill or the user names them. `bash images/boxtest/skills-live.sh` checks a Box after a Launch: each
skill's files in each agent, the agents' own lists, and one skill of each pack used through a file beside its
`SKILL.md`. [docs/box-skills-matrix.md](../../docs/box-skills-matrix.md) records its last run.

### Turning a pack on or off

`sc-skills` (in `box/bin`, on every shell's PATH) turns one pack on or off on this Box, the same way for each of the
four and for Claude Code, Codex and agy, agy in T3 included:

```
sc-skills                  # every pack: on or off, why (default, kitchen-setup.toml or this Box), what each agent has
sc-skills off ponytail
sc-skills on ponytail
```

- The choice goes in `~/.kitchen-setup/packs.json`, `{"<pack>": "on" | "off"}`, written under
  `~/.kitchen-setup/packs.lock` (temp file and rename, mode 0644). A choice wins over `[agents] plugins`; a pack nobody
  chose follows it. Deleting a key, or the file, gives the pack back to the repository. A Launch replaces `box/` and
  `kitchen-setup.toml` but never this file, and `box.sh generalize` takes it out.
- Then `box.sh pack <name>` installs the pack at its latest release, or removes it, as a Launch would (a tstack skill
  the user changed stays), and rebuilds `~/.kitchen-setup/agy-skills.json` for agy in T3. Every Launch after keeps
  the choice: a new release of a pack turned off is never installed.
- **Sessions.** New agent sessions get the change. Sessions already running keep the skills they listed: Claude Code
  keeps a removed plugin's files for a while (`claude plugin uninstall` marks them orphaned), but Codex, agy and every
  tstack copy lose them at once, so a running session may fail to use one.
- `sc-skills` with no argument runs `box.sh packs`. An unknown name, or one that is not
  `^[A-Za-z0-9][A-Za-z0-9._-]*$` (`-epstack`), exits 2 before `packs.json` is written, with
  `unknown pack <name>; known: pstack, mattpocock-skills, ponytail, tstack`. A failed
  install or removal (no GitHub) keeps the choice and exits 1; the next Launch, or the same command, tries again.
- `kitchen.py packs <plugins.toml> <kitchen-setup.toml> <packs.json>` prints the same as four TAB fields: name,
  `on|off`, why, and `plugin@marketplace` (`-` for a set of skills). A `packs.json` that is not a JSON object, a name `plugins.toml` lacks, or a value that is not `on` or
  `off` is a warning and no choice, never a failed step. The Kitchen's relaunch preview and history read it too.

## Antigravity in T3

With a model proxy, and an `agy` on the Box (one other than `box/bin/agy`), the step `proxy` merges T3's provider
instance for Antigravity into `~/.t3/userdata/settings.json`, with the proxy's key:

```json
{"providerInstances": {"antigravity": {"driver": "antigravity", "enabled": true, "config": {"authMethod": "gemini-api-key", "apiKey": "<PROXY_API_KEY>"}}}}
```

T3 has the driver off by default. The key must be in the file: T3 removes `GEMINI_API_KEY` from the environment of
the `agy acp` it starts and sets it only from the instance's `apiKey` (T3 0.1.13). Without it T3's model picker shows
`Enter a Gemini API key in the Antigravity provider settings.` and starts no agy. `GOOGLE_GEMINI_BASE_URL` still
reaches agy from `agent.env`, so agy asks the proxy. The file gets mode 0600.

T3 watches the file. It moves the key into its secret store (`~/.t3/userdata/secrets/`) and leaves the mask `••••••`
in its place, so a T3 that runs already offers the provider. The Launch writes a SHA-256 of the key it handed over to
`~/.kitchen-setup/t3-antigravity-key`. A later Launch leaves the file alone when the instance is as written, apart
from the key, holds a key, and that hash is the hash of the proxy key of this Launch. A new proxy key is written
again. The merge keeps every other key. A settings file that is not a JSON object is left alone, with the line
`!! <file> is not a JSON object, so it is left alone and T3 offers no Antigravity until it is fixed`, and the Launch
goes on. A Launch without a proxy removes the instance only when it is the one above, with any key or mask, and
removes the hash; an instance a person changed stays.

In ACP mode agy asks the proxy for its own default model, `gemini-3.1-pro-preview`, or for base names such as
`gemini-4-neon` with the thinking level apart. ACP ignores `--model` and refuses `gemini-api://` ids in
`session/set_model` (agy 1.5.31). The deployed proxy serves those names as aliases (#397).

## Linked environments in T3 (#445, #612)

The step `t3` merges `"linkedEnvironmentsEnabled": true` into `~/.t3/userdata/settings.json`, so a person's
Workstation can link the Box (`t3 environment link`, `kitchen/docs/adr/0009-workstations-replace-the-t3-hub.md`). T3 takes a link
only with the flag on at both ends, and reads the file as it changes, with no restart (T3 0.1.13). The merge keeps
every other key and leaves a file that already has the flag alone, so a second Launch changes nothing. `generalize`
removes `~/.t3/userdata`, and the next Launch writes the flag again. A settings file that is not a JSON object is left
alone, with the line `!! <file> is not a JSON object, so it is left alone and T3 takes no Workstation link until it
is fixed`, and the Launch goes on.

## T3's built-in browser (#561)

T3's built-in browser is a headless Chrome. T3 downloads it on first use into
`~/.t3/tools/chrome-headless-shell/<platform>/<version>/` and uses it once `chrome-headless-shell` there is an
executable file. Each T3 version pins its Chrome, with the size and sha256 of its download (T3 0.1.17 pins
158.0.8127.88). `t3 browser setup`, which runs as root, readies the host for it in three parts, and each part
changes something only when that part is missing:

- An AppArmor profile, `/etc/apparmor.d/t3-chrome-headless-shell`, written and loaded only where
  `/proc/sys/kernel/apparmor_restrict_unprivileged_userns` is `1`. A container Box's kernel does not show that file,
  and an unprivileged Box makes user namespaces, so Chrome's sandbox works without the profile, with the sandbox on.
  Nothing on a Box turns the sandbox off (`T3CODE_SERVER_BROWSER_SANDBOX=0`).
- Chrome's libraries by apt, without recommends, from a list in T3, when `ldd` finds one missing in the first Chrome
  it finds under `~/.t3/tools`, whichever T3's Chrome that is. Before the first download it cannot tell.
- `fontconfig` and `fonts-liberation`, when `fc-match sans-serif` finds no font. No CJK font: such a page shows boxes.

It writes nothing under `~/.t3`, and a running T3 starts its next Chrome with the new libraries, so it needs no
restart.

### In the image

The image build's step `browser` (`box.sh tools`, last) makes the browser complete, and stops the build when it
cannot:

1. `browser_packages` in `box.sh`: the libraries and fonts of T3 0.1.17's setup, without recommends. The Kitchen
   base image (`images/kitchen-base/bootstrap.sh`) has the same list; `images/boxtest/tools.sh` compares them.
2. T3's runtime, `~/.t3/runtime/versions/<version>`, which the npm launcher downloads on its first run, as **Update
   T3** does. A Box from the image does not download it at T3's first start.
3. The Chrome that `browser.tsv` pins for the image's T3, from the address T3 downloads it from. Its size and sha256
   must be the pinned ones, as T3 checks its own download, and it is unpacked as T3 unpacks it into the place T3
   looks, as the login user. It must start (`--version` loads every library), or the build stops. A T3 newer than
   `browser.tsv`, as a build of the latest release often has, gets its Chrome's version, size and sha256 from its own
   runtime, where T3 keeps them, read as `scripts/t3-chrome-pins.sh ~/.t3/runtime/versions/<version>/t3` reads them.
   When neither names it, the build says `!! neither box/browser.tsv nor T3 <version>'s runtime names its Chrome: T3
   downloads it on first use` and goes on.
4. `t3 browser setup` of that T3, as below, which writes the note.

The note, `~/.kitchen-setup/browser-ready`, holds `packages <sha256 of browser_packages>`, and for each T3 whose setup
ran and found nothing missing `t3 <version>` and, when `browser.tsv` pins its Chrome, `chrome <path of its
executable>`. Only a setup run that went through writes it; each run removes it first, so a run that fails leaves
none, and the next Launch starts the setup again. `generalize` keeps it.

The image grows by about 586 MB uncompressed: 124 MB of packages (`libgbm1` brings Mesa and LLVM), 167 MB of Chrome
and 295 MB of T3's runtime. The build takes longer by the apt run (12 s in a test container), the Chrome download (21 s on a Kitchen Box) and T3's runtime download.

### At a Launch

The step `browser`, after `t3`, compares the note with the T3 that serves and the one installed, and the package
list, and checks that each Chrome the note names is an executable file. When all of it holds, the step is `already`
in about 15 ms and runs nothing. Otherwise, on a Box from
an older image or after T3 moved to another version, it starts `box.sh browser <port>` as the transient user unit
`kitchen-browser.service` and goes on, `done`, without waiting. That run installs `browser_packages` (its install waits up
to 5 minutes for dpkg's lock), downloads the runtime of the installed T3 when it has none yet, as Update T3 does, fetches the Chrome `browser.tsv` pins for each T3 as the image build does, runs the setup of
each T3, and writes the note when all of it went well. A unit that still runs is not started again.
Its output is appended to `~/.kitchen-setup/browser.log`, each run under a line `-- browser <UTC time>`. The next
Launch prints each `!!` line of the last run as `!! the last setup in the background: …` and starts it again.

The setup of each T3 runs as the user first, where it changes nothing. When it says `This needs root`, it runs under
`sudo`, then as the user again: what it still finds missing is a `!!` line. A file under `~/.t3` that the run as root
made not the user's goes back to the user; one that was another user's before, such as a worktree's Docker data,
stays, and a directory `find` cannot read stops nothing.

The version in the path comes from T3 and `mise current npm:t3`, not from `box.sh`. Two limits remain. The setup
checks the first Chrome it finds, so after T3 moves to a new Chrome its missing libraries show only once the old
Chrome is gone; until then `browser_packages` is what covers the new one. And `t3 browser setup` has no flag that
prints what it would do, so the step reads its words: a later T3 that says it in other words would be set up as
ready while something is missing. Check both when the T3 pin moves.

## Compaction in the thread

A thread stays one thread: no agent starts a new one because the context is large, a pull request merged or the issue
changed (`session.md`, "One thread"). A large context is replaced by a summary where it is, and the thread goes on.
`slice-handoff` starts a new thread only when the user asks.

| Agent | Compacts | The summary |
|---|---|---|
| Claude Code | near 367k tokens: 33k below its `autoCompactWindow`, which the Box sets to 400000 | a handoff, by `bin/compact-handoff` |
| Codex | by its own default for the model | a handoff, by Codex's own prompt (progress, decisions, constraints, next steps, references) |
| agy | on its own; the Box sets nothing | agy's own |

The step `compaction` (also `box.sh compaction` alone) writes to `${CLAUDE_CONFIG_DIR:-~/.claude}/settings.json`:

- **The hook.** `bin/compact-handoff` as a `PreCompact` hook. Claude Code takes what it prints as instructions for the
  summary: goal, checklist, decisions, state, next step and links. It runs for `/compact` too.
- **The window.** `autoCompactWindow` 400000, the value Claude Code's `auto` has for current 1M models since 2.1.334.
  The Box sets it because Claude Code 2.1.336 behind the model proxy still took 1M (`/context` showed `15.2k / 1m`).
  To change it, set `autoCompactWindow` in that file, or run `/autocompact 500k` in Claude Code for the current model.
  A window the user set stays, with the line `Claude Code's autoCompactWindow in <file> is the user's own, <n>, and
  stays`; the one the Box last set is in `~/.kitchen-setup/claude-compact-window`.

The user's own hooks and settings stay, and a second Launch is `already`. A settings file that is not JSON stays as it
is, with a `!!` line. The step also takes out what an earlier Launch installed as the context meter, which told agents to
hand off to new threads: its hooks for Claude Code, Codex (`hooks.json`) and agy (`kitchen-context-meter`), and
`~/.kitchen-setup/meter`. Codex trusts a hook by its place in the file, so where a hook of the user's comes after the
meter, an empty group keeps the place.

## The sandcastle skill

The step `skill` installs `box/skills/sandcastle/`, the `sandcastle` skill that teaches an agent to drive `sc` and
`sc-adm`, where `sc skill install` puts it: `${CLAUDE_CONFIG_DIR:-~/.claude}/skills/sandcastle` and
`${CODEX_HOME:-~/.codex}/skills/sandcastle`. Each copy has the marker `.sc-skill-version` that `sc skill install`
writes, with the same content version (`version=<12 hex digits>`, `cli=box.sh`), so an `sc` on the Box reports the
copy as managed and up to date. A Launch replaces a copy that differs from `box/skills/sandcastle/` or has another
marker, and is `already` when both copies match. A `sandcastle` directory without the marker is someone's own: it
stays, with the line `!! <dir> has no .sc-skill-version, so it is someone's own and left as it is`. The step also
copies the platform payload's `publish-port` skill for Claude Code when the Box has the payload, and the four Box
skills `github-access`, `deliver-issue`, `slice-handoff` and `quiet-wait`, each the whole of `box/skills/<name>/`, to
`skills/<name>/` for Claude Code (`${CLAUDE_CONFIG_DIR:-~/.claude}`), Codex (`${CODEX_HOME:-~/.codex}`) and agy
(`~/.gemini/config`, where agy and agy in T3 find user skills). A file that differs is replaced, a missing one put
back; a file of the user's beside them stays.

## An infra Box

An infra repository deploys to other Sandcastle installs from a Box, with `sc-adm` and `incus` (#429). The Box image
has the clients: `incus` from apt, `op` from mise, and `sc` and `sc-adm` from the `sandcastle` release pinned in
`mise.toml` (`github:moyn-dev/sandcastle-incus`, with `matching = "sandcastle"`, because the release also carries
the Kitchen's tarballs). `box/bin/sc` and `box/bin/sc-adm` run that binary under their own name, which is how it
picks its role. The Kitchen adds nothing else: the credential is two Repository secrets, and the repository's own
setup task installs them.

1. The repository's `kitchen-setup.toml` asks for the Incus admin client certificate, by name:

   ```toml
   [secrets.INCUS_CLIENT_CRT]
   description = "PEM client certificate trusted as admin on the target Incus remotes"
   required = true

   [secrets.INCUS_CLIENT_KEY]
   description = "its private key, PEM"
   required = true
   ```

2. The values come from the Kitchen's 1Password vault (kitchen ADR-0002): the item titled `<owner>/<repo>`, with
   the field `github-repository-id` and one field per secret, labelled `INCUS_CLIENT_CRT` and `INCUS_CLIENT_KEY`.
   A stored value on the repository's secrets page works too. Each value is the whole PEM, line breaks included. A
   Launch quotes a value of several lines as one bash word (`kitchen/src/actions/launch/secrets.rs`), and
   `box.sh secrets` writes it to `~/.kitchen-setup/env` unchanged; the test
   `a_pem_value_survives_box_sh_secrets` runs the real `box.sh secrets` on one.

3. The repository's `mise run setup` writes `~/.config/incus` from the two variables and adds the remotes it
   deploys to. The setup task runs with the Launch's secrets, after the clone. An example, `mise-tasks/setup` with
   a file `incus-remotes` beside `mise.toml` (one `<name> <url>` a line):

   ```bash
   #!/usr/bin/env bash
   #MISE description="Install the Incus admin client certificate from the Launch's secrets and add the remotes"
   set -euo pipefail
   : "${INCUS_CLIENT_CRT:?kitchen-setup.toml asks for INCUS_CLIENT_CRT; the Launch did not send it}"
   : "${INCUS_CLIENT_KEY:?kitchen-setup.toml asks for INCUS_CLIENT_KEY; the Launch did not send it}"
   for pem in "$INCUS_CLIENT_CRT" "$INCUS_CLIENT_KEY"; do
     # 1Password keeps a field's line breaks; a value pasted as one line lost them.
     [ "$(printf '%s\n' "$pem" | wc -l)" -ge 3 ] || { echo "setup: a PEM value is one line; store it with its line breaks" >&2; exit 1; }
   done

   conf=${INCUS_CONF:-$HOME/.config/incus}
   umask 077
   mkdir -p "$conf"
   chmod 700 "$conf"
   printf '%s\n' "$INCUS_CLIENT_CRT" > "$conf/client.crt"
   printf '%s\n' "$INCUS_CLIENT_KEY" > "$conf/client.key"
   chmod 600 "$conf/client.crt" "$conf/client.key"

   # The certificate is trusted on each remote already, so no token is asked for. Run again, it moves a URL.
   while read -r name url; do
     case $name in '' | '#'*) continue ;; esac
     if incus remote list --format json | jq -e --arg n "$name" 'has($n)' >/dev/null; then
       incus remote set-url "$name" "$url"
     else
       incus remote add "$name" "$url" --accept-certificate --auth-type tls
     fi
     incus info "$name:" >/dev/null
     echo "incus remote $name: $url"
   done < incus-remotes
   ```

   Then `incus list <name>:` works, and `sc-adm` takes the remote from `SANDCASTLE_REMOTE` (or `admin_remote` in
   `~/.config/sandcastle/config.yml`): `SANDCASTLE_REMOTE=<name> sc-adm kitchen deploy ...`. `sc-adm` uses the
   global `~/.config/incus`, the user `sc` its own per-remote directory. A later built-in step of `box.sh` can do this
   when a second infra repository appears; until then there is no new `kitchen-setup.toml` table for it.

4. The Box must reach each target's Incus API, and its Auth App for an `sc-adm` command that calls it. A target on
   the tailnet only needs the Box to be a tailnet node (`TAILSCALE_AUTH_KEY`). A Machine cannot reach the sidecar of
   its own tenant through the host route, so check the reach of a target in the Box's own install before relying on
   it.

`box.sh generalize` removes `~/.config/incus`, so a Repository image baked from an infra Box holds no key. The next
Launch's setup writes it again.

**Accepted risk.** The certificate is admin on every target: root on those hosts, in effect. Every member of the
Shared Tenant can `sc incus exec` into any Box as root and read it (#278), and anyone who can write to the
repository gets it on their Box. Deleting the Box does not revoke it, because it is the one shared certificate: to
revoke it, remove it from each target's trust store (`incus config trust remove <remote>:<fingerprint>`) and put a
new one in the vault. This is accepted for internal tooling, as kitchen ADR-0003 accepted launcher tokens. Closing
#278 part 1 (an operator-only project) narrows it. Federation, a certificate per Box and a narrower deploy role are
out of scope.

## The git cache

Bare mirrors on the Launch Project's `/workspace` volume, which every Box of the project mounts, make clones take
seconds. The Kitchen turns the cache on by default; `sc-adm kitchen deploy --git-cache=false` turns it off. Every Box
of the Launch Project can read every mirror, so the cache is for a Launch Project that one team uses (ADR-0040).

Every `git clone` on the Box takes the cache, with no change in the repository: the step `repo`'s (`gh repo clone`
runs git from `PATH`) and every clone the repository's setup task or a person runs. `box/bin/git` is first on
`PATH` (box.sh's and every shell's, through `~/.kitchen-setup/shell.sh`), and runs the real git, the next `git` on
`PATH` after itself that is not mise's shim, else `/usr/bin/git`. With `KITCHEN_GIT_CACHE=1` it turns

```sh
git [-c <k=v>]... [-C <dir>]... clone [<options>] <url> [<dir>]
# into
git [-c <k=v>]... [-C <dir>]... clone --reference-if-able <mirror> --dissociate [<options>] <url> [<dir>]
```

with the mirror from `kitchen-git-cache [-c <k=v>]... <url>`, given every `-c` before and after `clone`. It passes
the command to the real git with its arguments as they were, and asks for no mirror, when anything is unusual:

- `KITCHEN_GIT_CACHE` is not `1`, or the command is not `clone`.
- An option before `clone` other than `-c` and `-C`.
- A clone option other than `-q`, `--quiet`, `-v`, `--verbose`, `--progress`, `-n`, `--no-checkout`, `-b`,
  `--branch`, `-o`, `--origin`, `--depth`, `--shallow-since`, `--single-branch`, `--no-single-branch`, `--no-tags`,
  `--filter`, `-c`, `--config`, `--template`, `-j`, `--jobs` and `--`. So `--reference`, `--mirror`, `--bare`,
  `--shared`, `--local`, `--separate-git-dir` and `--recurse-submodules` are git's alone. A partial clone
  (`--filter`) takes the full mirror on purpose: skipping the cache made 7os-home's setup 366 s instead of 109 s
  to 121 s (`docs/spec/box-caches.md`), though the clone then holds every blob.
- Not exactly one URL and at most one directory, or a URL that is not `https://`, `http://`, `ssh://` or
  `user@host:path`: a local path or `file://` is on this disk already.
- A target that is there and is not an empty directory: git refuses it either way.
- No mirror from the helper.

A clone that fails with the mirror, into a target that was not there, is removed and run once more as given, after
the line `box/bin/git: the clone with the git cache's <mirror> failed; cloning without it`. Into an empty directory
that was there, the failure is git's. The helper's own output goes nowhere, so stdout, stderr and the exit code are
git's. The helper and the clone run with `KITCHEN_GIT_WRAPPED=1`, which makes the wrapper step aside at once.

`box/bin/kitchen-git-cache` is the engine. It prints nothing unless `KITCHEN_GIT_CACHE` is `1`, and it always
exits 0, so a clone without a mirror runs as before. It:

1. Finds the mirror from the URL: `https://[user@]host[:port]/path`, `[user@]host:path` or `file:///path` becomes
   `/workspace/.kitchen/git/<host>/<path>.git` (`KITCHEN_GIT_CACHE_DIR` moves the root). The host is lower case,
   a port becomes `<host>_<port>`, and a trailing `.git` goes. A URL with any other part (`..`, a query, a name
   that ends in `.git` or `.lock` inside the path) has no mirror.
2. Takes `<path>.lock` with `flock`, waiting up to `KITCHEN_GIT_CACHE_WAIT` seconds (600). Past that it prints
   nothing.
3. Fetches origin's branches and tags into the mirror (`git fetch --prune`, `refs/heads/*` and `refs/tags/*`, not
   GitHub's `refs/pull/*`). A missing mirror, or one that cannot be updated, is built again beside it with
   `git init --bare` and the same fetch, and moved into place whole. When origin cannot give a new one, an old
   mirror stays for later and the call prints nothing.
4. Touches `<mirror>/kitchen-used` and prints the mirror's path.
5. Removes every mirror whose `kitchen-used` is older than `KITCHEN_GIT_CACHE_DAYS` days (30), each only when its
   lock is free.

The mirror's config holds origin's URL without user info and `gc.auto=0`, and never a credential. Credentials come
from the `-c` arguments, which reach git's command line only, or from the caller's own git config: on a Box,
`box/bin/git-credential-kitchen` for GitHub; `gh repo clone` hands git its own credential helper as a `-c`, which reaches the helper
too. `--dissociate` copies what the clone needs, so the clone does not depend on the mirror afterwards.

## Exit codes

| Form | 0 | Not 0 |
|---|---|---|
| `secrets` | written | the files could not be written |
| main form | the Box is set up. The repository's `setup` task may have failed (step `setup` closes `failed`) | 1: a pull request from a fork, `kvm` required and missing, a base command or T3 missing (`box.sh: missing on this box: <tools>`), neither the new nor the old T3 answering after an update (see "When T3 moves"), an sshd that refuses its configuration or keeps the `noauth` penalty (see "sshd"), T3 not answering after its restart, a missing argument, a missing `~/.kitchen-setup/env`, or a `<proxy-url>` without `PROXY_API_KEY` (bash's `unbound variable`, inside the step `proxy`). Any other command that fails, such as `gh repo clone`, ends the script with its own code |
| `pair` | links printed | T3's own code, after `!! t3 pair failed (exit <n>)`; 1 without `~/.kitchen-setup/env` |
| `tools` | every tool of `mise.toml` answers, sshd has no `noauth` penalty, and every plugin is at its pin | 1 with `box.sh: a plugin did not install (above)`, or `box.sh: missing on this box: <tools>`, `box.sh: sshd refuses its configuration: <why>` or `box.sh: sshd penalises connections that never authenticate (noauth)`, or the failing command's code |

## Publish with jot

The Box gets jot's latest release from the [public release repository](https://github.com/moyn-dev/homebrew-jot/releases),
as every tool of `mise.toml` ("The tools"). mise checks the download against GitHub's sha256 digest of the asset. The
image build and each Launch run `jot version`.
The Kitchen itself needs no jot binary.

When the launcher has configured an automation token in the Kitchen, run `jot ls --mine` to list their deploys
or `jot push <path>` to publish as them. No `jot login` is needed on the Box. The wrapper reads the file on each
call, so a new Launch updates the token even for an agent already running in T3. It sets `JOT_TOKEN`,
`JOT_SERVER=https://jot.moyn.dev` and `JOT_DISABLE_KEYRING=1` for jot alone. With a different `--server` or
without a launcher token, jot uses the caller's own credentials and settings. The wrapper sets
`JOT_NO_AUTO_UPDATE=1` so updates come by the step `tools`.

Anyone who can run code on the Box can read the token, including repository setup tasks. Removing a token
from the Kitchen takes effect on a Box at its next Launch. Revoke the token in jot to invalidate existing
copies immediately.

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
for every repository on the GitHub host. `kitchen.py` checks the table with the Kitchen's words (a key in `[github]` other than `repositories` and `packages` is left out with a warning, and
`repositories` is still checked) and
`kitchen.py plan` prints the names (`github     the box's token also reaches, where its launcher may: ...`). It
cannot tell which of them the token reaches; the launch log does. A sibling the token does not reach answers
`git clone` with GitHub's "Repository not found". A Box that asked for siblings is open to its launcher only in
the Kitchen, and that is fixed when the Box is made: a Box that was made without siblings gets no token for
them, and its next Launch says to delete it and launch again (`docs/usage.html`, "Sibling repositories").

In a Kitchen in launcher mode (`KITCHEN_BOX_TOKEN=launcher`, #409, `kitchen/docs/adr/0003-launcher-token-boxes.md`)
a new Box gets its launcher's own GitHub App user token (`ghu_`, eight hours) as `GH_TOKEN` instead. It reaches
every repository the launcher can reach where the Kitchen's App is installed, and pushes and pull requests are the
launcher's. The Box gets no refresh token: the Kitchen keeps it, and the Box renews as below, with the same renewal
secret and the same two-line answer. All of a launcher's Boxes share one grant, so when it nears its end the first
renewal refreshes it at GitHub and every Box moves to the new token; a process that read the old token right before
fails once. After the launcher signs out or is cut off, a renewal answers `403` until they sign in again. Such a Box
is open to its launcher only in the Kitchen. A Box that existed before, and that others could reach, keeps the
App's token until it is deleted and launched again. `[github] repositories` is not needed and is ignored.

### A read-only Box (#407)

A Box whose token cannot push to its repository is read-only. The Launch decides it once: in app mode when the
launcher can only read the repository, and in launcher mode also when the Kitchen's App is not installed for it,
since a `ghu_` token writes only where the App is. When the Kitchen cannot look the installation up, it logs the
error and does not call the Box read-only. A read-only Launch sends `GH_PUSH=0` and says in its log
`github: <login> can read <owner>/<repo> but not push to it: the Box is read-only. …`, which ends with the outlet.

**The outlet (#458)** is where a change goes instead, decided by the same Launch:

| Outlet | When | The Launch sends | The agent is told |
|---|---|---|---|
| The launcher's fork | Launcher mode, the launcher's account has a repository of the Box repository's name that is a fork of it (`fork`, and `parent` or `source` is the repository, without case), and the App's installation covers it | `GH_FORK=<owner/name>` | `git push fork HEAD`, then give the person `https://<host>/<owner>/<repo>/compare/<base>...<launcher>:<branch>?expand=1`, which opens the pull request |
| A fork first | Launcher mode, no such repository, and the App's installation would cover one: it is installed on the launcher's account for all its repositories | `GH_FORK_FIRST=1` | give the person `https://<host>/<owner>/<repo>/fork` and say the next Launch gives the Box the fork; a patch until then |
| A patch | Everything else: app mode (an installation token never reaches the launcher's account), the App not installed on the launcher's account, a repository of that name that is no fork of the Box's repository. Also when the lookup fails, which is logged | neither | `git format-patch origin/HEAD..` or a `git bundle`, for the person to apply where they can push |

**Installing the App (#407).** In launcher mode, when the Box is read-only because the Kitchen's App is not
installed for the repository, or its outlet is a patch because the App is not installed on the launcher's own
account (a fork it does not cover, or no fork), the Launch also sends `GH_APP_INSTALL_URL`, the App's install link
`https://<host>/apps/<slug>/installations/new`. The section then says, before the patch, that the person can install
the App there and launch again: on the repository's owner if they can push to the repository, which lets the Box
push there, else on their own account, which lets it push to their fork. Every other read-only Box, and every Box
that can push, gets no such line.

Only the repository of the same name in the launcher's own account is looked at: a fork under another name, or in
another account, is not found. The Kitchen creates no fork, which needs the App permission `administration: write`
that every launcher-mode Box's token would then carry, and opens no pull request. `<host>` is `GH_HOST`, else
`github.com`; `<base>` is the repository's default branch, from `origin/HEAD`.

With `GH_FORK` the step `fork` (after `repo`) adds the remote `fork`, `https://<host>/<GH_FORK>.git`, to the Box's
repository, moves it when the fork's name changed, and is `already` when it is there. git's credential helper hands
the Box's own token for it. A remote `fork` stays when a later Launch sends no `GH_FORK`. The step `instructions`
appends `read-only.md`, the outlet's part (`read-only-fork.md` or `read-only-fork-first.md`), `read-only-install.md`
with `GH_APP_INSTALL_URL`, and `read-only-patch.md`,
with the placeholders replaced, to the Launch's section of `~/.claude/CLAUDE.md` and `~/.codex/AGENTS.md`, and the
step `thread` opens the first thread's prompt (the default `please read issue <n>` and a launcher's own message alike)
with one sentence that fits the outlet and points at the section. A Launch after the launcher gained write access
sends none of the three and the section goes. A thread that exists keeps its first prompt.

`git` on the Box asks `bin/git-credential-kitchen`, which asks `bin/gh` for every repository the Box holds no grant
for (see "Grants"); `gh` is `bin/gh`, which asks `github-token.sh grant` for the repository it names and
`github-token.sh get` when the Box holds no grant for it. With a renewal secret, `get` renews 10
minutes before `GH_TOKEN_EXPIRES_AT`: it POSTs `secret=<secret>` (form-encoded) to `GH_RENEWAL_URL`. The Kitchen
answers 2xx with two lines, `access_token=<token>` and `expires_at=<seconds since 1970>`. Any other answer leaves
the files as they were; a non-2xx answer's body is printed. The renewal rewrites `github-renewal`, then `GH_TOKEN`
in `env`. A renewal does not end the token before it.

What counts as a token is one rule, the same in the script (`token_shaped`) and in the Kitchen
(`InstallationToken::PATTERN`, which is also what the Kitchen removes from a transcript): it starts with `ghs_`, or
`ghu_` for a launcher's token, has 20 or more characters after that from `A-Z a-z 0-9 . _ ~ + / = -` (base64 and a JWT), and is at most 4096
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

### Temporary personal access tokens

The injected instructions direct agents to the `github-access` skill when a task needs extra GitHub access.
When a Kitchen grant is unavailable, the agent requests a narrowly scoped PAT with an `sc-eph-` name and a
one-day expiration by default. The creation link prefills the supported settings. The user selects the
repository on GitHub and supplies the token through the harness's secure input.

The agent saves the PAT in `~/.sc-secrets`, like every other secret.

### Secrets the user gives in a session

`session.md` has one rule for every secret, GitHub PATs included: the agent saves it in `~/.sc-secrets`, mode `0600`,
and looks there before it asks, so every later session on the Box reuses it. The file stays on the Box. The agents
write it: no Launch writes or loads it, and a new Launch of the same Box keeps it. Every process of the Box's user can
read it. Machine deletion loses it and revokes nothing at the provider. Snapshots and shared homes can retain
additional copies. `box.sh generalize` removes it before saving a Repository image, and also `~/.kitchen-setup/.env`,
where agents kept PATs before 2026-12-22.

### Grants

A grant is a second token, for one more repository or one more permission, that an agent asks for when GitHub
refuses it, without a relaunch (#435). The Box's repository approves it on its default branch, in
`kitchen-setup.toml`:

```toml
[[github.grants]]
repository = "studio-next"            # a name in the Box repository's owner, or "owner/name"
permissions = ["workflows:write"]     # name:level; workflows:write brings contents:write
```

The Kitchen owns the list of permissions a grant may name; its refusal of any other names the ones it grants. It
grants nothing until the default branch of the Box's repository requires a reviewed pull request, since a grant is
approved by what lands there; the refusal quotes what to set. The skill `github-access` tells an agent when and how
to ask.

`github-token.sh ask <repository> <name:level>...` POSTs `secret`, `repository` and `permissions` (the
permissions space-separated) to `<GH_RENEWAL_URL>/grants`, form-encoded, the secret off the command line. It
checks neither shape: a malformed ask gets the Kitchen's `400` sentence. The
Kitchen answers 200 with four lines, `access_token=`, `expires_at=`, `repository=` (`owner/name` as GitHub names it
now) and `permissions=` (what the token may do, the implied permissions included). The script checks the token
with `token_shaped`, writes `~/.kitchen-setup/github-grants/<owner>__<name>` (the repository GitHub named, in lower
case; mode 0600, one rename, under `github-token.lock`) with `GRANT_REPOSITORY`, `GRANT_PERMISSIONS`, `GRANT_TOKEN`
and `GRANT_EXPIRES_AT`, and prints `granted <permissions> on <repository> until <date>`. An ask for a repository the
Box holds a grant for asks for the held permissions too, each at the higher level, so the new token replaces the
old one without losing any. A name alone is in the owner of the Box's repository, which `box.sh <owner>/<repo> ...`
writes to `~/.kitchen-setup/repository` at every Launch, as the Kitchen reads it; a grant for the same name in
another owner is not merged in. Any other answer prints the Kitchen's sentence and exits 1, and a grant held for the
repository stays as it was; the script tries three times on `503` and on no answer, as a renewal does. When the
default branch does not approve the ask, the sentence quotes the `[[github.grants]]` entry to add.
`github-token.sh grants` lists each held grant's repository, permissions and expiry.

`github-token.sh grant <owner/name>` prints the grant's token and asks again with the held permissions 10 minutes
before `GRANT_EXPIRES_AT`; it exits 1 with no output when the Box holds no grant for that repository. A `403` to
the renewal removes the grant file: the repository gets the Box's own token again. A grant for the Box's own
repository is minted with the permissions of the Box's own token as well, so using it there loses nothing. The step
`github` makes `bin/git-credential-kitchen` git's credential helper for `github.com`, `gist.github.com` and
`GH_HOST`, and sets `credential.https://<host>.useHttpPath true`, so git sends the repository's path. For `get` on
`github.com` or `GH_HOST`, the helper reads the repository from the first two parts of the path (`owner/name`,
`owner/name.git`, and Git LFS's `owner/name.git/info/lfs`) and asks `github-token.sh grant` for it; where that
prints a token, it answers `username=x-access-token` and `password=<the token>`. Every other request, and `store`
and `erase`, go to `bin/gh auth git-credential` with the same input and without `GH_REPO`, which would make `bin/gh`
hand git the grant of another repository. `bin/gh` uses a grant's token when `-R owner/name`, `--repo owner/name`,
`--repo=owner/name` or `GH_REPO` names a held grant.

The Kitchen checks every ask, the renewal of a grant too: the Box's renewal secret, the launcher's membership,
an approval on the default branch of the Box's repository, read with the Kitchen's App at every ask, and the
launcher's own access to the repository at every level asked. A Box in launcher mode gets no grant, and a grant
for a repository other than the Box's own goes only to a Box its launcher alone reaches. Removing the entry from
the default branch revokes a grant within an hour: the next renewal is refused, and the token before it expires.
Deleting the Box ends its renewal secret and every grant with it. `box.sh secrets` removes `github-grants/` at
every Launch, since a Launch may change who reaches the Box, and `box.sh generalize` removes it too.

### Container packages

The token may also carry `packages: read` (#381). GHCR does not honour it: a pull of a private image of the
organization with the token answers `DENIED: installation not allowed to Read organization package`, even when the
token reaches the package's source repository (seen on gutemine with v0.32.0). Such an image is pulled with the
Kitchen's pull token (below). `kitchen-setup.toml` decides what the Box's own token carries:

```toml
[github]
packages = "read"
```

| `packages` | The token |
| --- | --- |
| not set | reads packages where the Kitchen's GitHub App installation on the owner has granted `packages: read`. Where it has not, the token is minted without it and the launch log says `github: the token reads no container packages: ...` |
| `"read"` | must read packages. Where the installation has not granted it, the Launch stops before a Machine is created and names the permission and where an organisation owner accepts it |
| `"none"` | reads no packages |

Any other value stops the Launch with `[github] packages must be "read" or "none", got 'write'`. The Kitchen keeps
the value with the Box, and every renewal mints with it again. The token never writes packages: a Box pushes no
image with it. `kitchen.py plan` prints it (`packages   default: ...`, `read: ...` or `none: ...`).

**The Kitchen's pull token.** An operator can deploy the Kitchen with a classic GitHub token whose only scope is
`read:packages` (`sc-adm kitchen deploy --ghcr-pull-token-file`). Every Launch then sends `GHCR_PULL_USER` and
`GHCR_PULL_TOKEN` into `~/.kitchen-setup/env`, and every Box pulls the organization's private images from `ghcr.io`
with it. A repository may not ask for these names.

`box.sh`'s `docker` step names `bin/docker-credential-kitchen` in `~/.docker/config.json` under `credHelpers` for
`ghcr.io`, keeps the file's other keys, and links the helper into `/usr/local/bin` so Docker finds it wherever
`PATH` lacks `box/bin`. On `get` the helper answers, in this order:

1. a `docker login ghcr.io` made on the Box: `store` keeps it in `~/.kitchen-setup/ghcr-login` (mode 0600),
   `erase` (`docker logout ghcr.io`) removes it. A login Docker kept in the file itself, under `auths`, moves
   there on the next `docker` step;
2. the Kitchen's pull token from `~/.kitchen-setup/env`;
3. "credentials not found in native keychain", and Docker pulls without credentials, which works for a public
   image.

Everyone who can reach a Box can read the pull token, and it reads every package its account can read.

A renewal that fails makes `get` fail, so `gh` and git get no token until a renewal succeeds or a Launch sends a
new one, even in the last 10 minutes the old token is still valid. kitchen-setup behaved the same.

### `[image]` (#472)

`[image]` names the Dockerfile a fresh Box's software is to be built from, and the build files beside it:

```toml
[image]
dockerfile = ".kitchen/Dockerfile"   # from the repository's root
files = ["packages.txt"]             # from the Dockerfile's directory; without it, the Dockerfile alone
```

Only the default branch's file selects an image, so the two readers have three projections. The whole file
(`KitchenSetup::parse`, `kitchen.py plan`) checks `[image]` with everything else, for a config check. A branch's
setup (`KitchenSetup::parse_branch`, and `kitchen.py box`, `plugins`, `skills`, `secrets` and `features`, which
`box.sh` and a Launch use) skips `[image]` whatever it holds: no refusal and no warning, and `kitchen.py box`
assigns nothing for it. `[image]` alone (`ImageConfig::parse_default`, `kitchen.py image`) reads only `[image]` of
the default branch's file and prints one line of JSON, `null` without it:

```json
{"dockerfile": ".kitchen/Dockerfile", "context": ".kitchen", "files": [{"path": "packages.txt", "repository_path": ".kitchen/packages.txt"}]}
```

Each path is refused, in this order, when it is empty, has a control character, a backslash, starts with `/`, ends
with `/`, has a `:` in its first component (a drive or a URL), an empty, `.` or `..` component, a `.git` component in
any case, or a glob character (`*?[]`). `files` must not name a path twice or the Dockerfile itself. Case and
Unicode are kept as written. A key of `[image]` the reader does not know is left out with a warning, like any other.
A Launch of a new Box whose repository has `[image]` on its default branch starts from the verified Dockerfile
image of that branch's pinned commit, never from the stock or the Repository image (#472, `kitchen/AGENTS.md`,
"Dockerfile images"). The final stage starts `FROM sandcastle/kitchen-base:1`, the Kitchen base of
`images/kitchen-base`, which the builder builds under that tag. `VOLUME` is refused: a Box's storage is its own
root and the Launch Project's mounts. After boot the Box runs every step of this README as on a stock Box: tools,
GitHub, the checkout of the requested target, setup, agents, T3. A Box that exists keeps its disk.

## Files on the Box

Everything a Launch writes is under `~/.kitchen-setup`: `box/`, `kitchen-setup.toml`, `env`, `github-renewal`,
`github-grants/` (a file per grant, see "Grants"), `repository` (the Box's repository, `owner/name`), `agent.env` (the proxy's variables for Claude Code and agy; empty without a proxy), `shell.sh` (sourced from the top of
`~/.bashrc`; a caller that needs the Box's environment sources it too), `t3.log` (T3's output, a dated
`-- T3 starts` line at each start) and `t3.log.1` (the log before the start that found it over 10 MiB), `github-token.lock`, `ghcr-login` (a `docker login ghcr.io` made on the Box), `ports-opened` (empty: the step `ports` opened 8000 to 8999 once), `browser-ready` (the note of T3's browser), `browser.log` (the background setup's runs), `latest.tsv` (the Kitchen's table of releases, see "The tools") and `t3-next` (the newest T3, installed and not yet serving, see "When T3 moves"). Outside it: T3's runtime and the pinned Chrome under `~/.t3` from the image build, the clone `~/<repo>` (a Link Box has `~/link` with its `AGENTS.md` and `CLAUDE.md` instead), `~/.bashrc` (one line at its top),
`~/.codex/config.toml` (with a proxy, its provider, and what Codex writes for its plugins; every top-level `model_provider` of the user's is replaced by the proxy's, a profile's own stays), `~/.gemini/antigravity-cli/settings.json` with a proxy (a file that is not JSON is left alone, with a `!!` line), `providerInstances.antigravity` in `~/.t3/userdata/settings.json` with a proxy and an `agy`, `skills/sandcastle/` and `skills/publish-port/` in `~/.claude`, `skills/sandcastle/` in `~/.codex`, `skills/github-access/`, `skills/deliver-issue/`, `skills/slice-handoff/` and `skills/quiet-wait/` in `~/.claude`, `~/.codex` and `~/.gemini/config`, `~/.claude/plugins/`, `~/.codex/plugins/`, `~/.gemini/config/plugins/` and each agent's `pstack-models.md`, `skills/<name>/` of tstack in `~/.claude` and `~/.codex` (each with `.kitchen-skill`), `~/.kitchen-setup/plugins/` (the versions agy was given, and the tstack commit each of Claude Code and Codex was given), `~/.kitchen-setup/packs.json` (the choices of `sc-skills`) with `packs.lock` and `plugins.lock`, `~/.kitchen-setup/marketplaces/` (Codex's local marketplace of ponytail's tag), `~/.config/ponytail/config.json` and `pluginConfigs` in `~/.claude/settings.json` (ponytail's defaults), the section between `<!-- kitchen-box: begin, written by box/box.sh -->` and
`<!-- kitchen-box: end -->` in `~/.claude/CLAUDE.md` and `~/.codex/AGENTS.md`, the global git config, `credHelpers` in `~/.docker/config.json`, the user unit
`~/.config/systemd/user/kitchen-t3.service` and its keeper `~/.config/systemd/user/kitchen-t3-keep.target`, `~/.config/mise/config.toml` (the exact version of each tool, which `box.sh` owns), `~/.t3/userdata.before-<old>` and `~/.t3/userdata.failed-<new>` (see "When T3 moves"), `~/.config/herdr/config.toml` when it had none and herdr's hooks (see "herdr"), and, with `sudo`,
`/etc/systemd/network/10-netplan-eth0.network.d/kitchen-setup-dhcp.conf` and `/etc/ssh/sshd_config.d/10-kitchen-box.conf`, `/etc/docker/daemon.json` and the link `/usr/local/bin/docker-credential-kitchen`.
The step `ports` adds a file per open port to `/etc/sandcastle/ports.d/`, through `sc-port`.
With the git cache on, every `git clone` on the Box, the step `repo`'s first, writes mirrors and their locks under
`/workspace/.kitchen/git/`, which the Box shares with every other Box of the Launch Project.
