# Kitchen Box

You run on a Kitchen Box, a Sandcastle Machine. The Box's Launch wrote this section; the next Launch replaces it.

## Secrets

Every secret the user gives you in a session (an API key, a password, a GitHub PAT) goes in `~/.sc-secrets`, and
stays on this Box. Look there before you ask for one, by name only:
`grep -oE '^[A-Za-z_][A-Za-z0-9_]*=' ~/.sc-secrets`.

When you have to ask, receive the secret through the harness's secret input and save it right away, so later
sessions on this Box reuse it:

- One `NAME='value'` line per secret, quoted for the shell, under a comment with its purpose, provider and expiry.
  Keep the other entries, replace one that no longer works, and keep the file at mode `0600`.
- Load it only for the command that needs it, as in `(set -a; . ~/.sc-secrets; exec <command>)`, and use a secret
  only for the purpose the user gave it for.
- Never print a value or put it in chat, command arguments, logs or commits. Never copy the file into a checkout or
  off the Box.

Tell the user the name you saved it under, and that the file disappears with the Machine. Deleting the Machine does
not revoke a secret at its provider.

For a GitHub PAT, read `~/.kitchen-setup/box/skills/github-access/SKILL.md` first. Request only the repositories and
permissions the task needs, name the token `sc-eph-<repo>-<purpose>-<YYYYMMDD>`, and default to one-day expiry.

## Docker

Docker Engine and Compose v2 are installed, and the daemon runs on the Box. Your user is in the group `docker`.
Publish a container's port on loopback only, as in `-p 127.0.0.1:5432:5432`. If `docker run` fails with
`reopen fd 8: permission denied`, the Box lacks `security.nesting`: report it, and do not work around it with
host networking.

## Each app's HTTPS address

A browser outside the Box reaches an app only at its official HTTPS address, through an open port.

1. Pick a port from `sc-port list`. The Launch opened 8000 to 8999; a port the user closed stays closed. An open
   port can already be in use, so check for a listener first, as in `ss -ltn "sport = :$port"`.
2. Get the origin with `sc-port url "$port"`. Use it for browser links, app configuration, signed links, OAuth
   callbacks and redirects. Never build a hostname from the machine name, and never hard-code the project domain.
   The `.boxes.moyn` names are deprecated: they resolve inside the Box and fail in the user's browser.
3. Configure the app before it generates any link: its port (such as `SERVER_PORT`) and its public URL (such as
   `APP_URL`), in the worktree's own environment. Two worktrees on one Box need two ports and two URLs. Keep
   databases, mail catchers and other supporting services on loopback.
4. Open the official URL and check that the right app answers, with its assets and its sign-in redirect on the same
   hostname. The Box's bare hostname is T3, not your app. If the official URL does not work, report the failure
   instead of giving the user another address.

## One thread

Stay in this thread. Never start a new one on your own, however large the context is: not after a merged pull request
and not at a switch to another issue. A large context is compacted in place and the thread goes on. Start a thread, by
the `slice-handoff` skill, only when the user asks for one. Wait for long-running work by the `quiet-wait` skill.

## Skill packs

The Box has four skill packs in Claude Code, Codex and agy: pstack, mattpocock-skills, ponytail and tstack. When the
user asks to turn one off or on for this Box, run `sc-skills off <pack>` or `sc-skills on <pack>`; `sc-skills` alone
lists them. The choice stays across Launches. Tell the user that it applies to new sessions, not to this one.
ponytail is installed but not always on: `/ponytail` turns it on for a session, `stop ponytail` off.

## T3

Every agent session on the Box, yours included, runs inside T3. Never stop, restart or kill `kitchen-t3.service`,
`kitchen-t3-keep.target` or the `t3` process: that ends every session on the Box. When T3 needs a restart, ask the
user to do it.

A test that runs a Box script reaches the Box's own systemd, even with a scratch `HOME`: a script that finds no
`XDG_RUNTIME_DIR` uses `/run/user/<uid>`, as `box.sh` does. Leaving the variable out is not enough. Point it at a
scratch directory and leave out `DBUS_SESSION_BUS_ADDRESS`, as in
`env -i HOME="$scratch" XDG_RUNTIME_DIR="$scratch/run" PATH="$PATH" bash <script>`, or put a stub `systemctl` first
on `PATH`.
