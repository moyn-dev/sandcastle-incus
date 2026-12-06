# The Kitchen from the shell: `sc box` and `sc kitchen`

The Kitchen launches a Box for a GitHub repository, issue or pull request.
Everything its pages offer has an `sc` command (issue #302). `sc box` holds
what belongs to one Box. `sc kitchen` holds what belongs to the whole Kitchen.

## What every command does

- `<box>` is a Box name as `sc box list` prints it, such as `alice-widgets-3`.
- A command finds the Kitchen as `sc connect <target>` does. It signs in
  through the browser on first use: it prints a link and a code on stderr, and
  waits until a person types the code into the Kitchen's page. An agent
  without a person at a browser cannot complete that step.
- When the Kitchen needs the person's GitHub access again, sc prints
  `The Kitchen needs your GitHub access once more.` and waits for the same
  approval. A person's own Boxes and jobs never need it.
- No Tenant Access is needed. Only `sc connect` needs it.
- `--json` and `--output json` print the Kitchen's answer. A command that
  follows a job prints the job as it ended. Progress goes to stderr.
  In a job, `failure` and a phase's `outcome` are absent while the Kitchen
  has none, and a log line outside every phase has `phase` 0.
- A refusal exits 1 with the Kitchen's sentence on stderr and nothing on
  stdout. A command that asks first refuses without a terminal unless `--yes`
  is given.
- `sc stop <machine>` and `sc delete <machine>` act on the Machine through
  Incus, with no work check and no archive. `sc box stop` and `sc box delete`
  ask the Kitchen, which checks the Box's work and archives its sessions.

## Box list, show and log

- `sc box list` lists your own Boxes. `--others` lists other people's Boxes
  in repositories you can read; `--deleted` lists the archives of deleted
  Boxes, with the id `sc box archive` takes. `--json` gives
  `{"view","boxes":[row],"archives":[…],"sandcastle_error","github_error"}`.
  A row has `machine`, `path` (the Sandcastle Path), `target.label`,
  `title`, `issue_state`, `launcher`, `mine`, `reach`, `state`
  (`running|stopped|absent|unknown`), `work` (`clean|not_pushed|null`),
  `job` and `herdr_link`.
- `sc box show <box>` is one row plus `launch_job` (an id or null) and
  `pairing` (`{"pairing_url","app_link","minutes_left"}` or null). `pairing`
  holds only links you asked for with `sc box pair`, and only when `reach` is
  true. The text form also prints the web terminal URL when `reach` is true.
- `sc box log <box>` prints the newest launch's log by phase on stdout and
  exits 0 however the launch ended; the last line says how. `--follow`
  streams it to stderr until the launch ends and exits 1 if it failed.
- A Box you may not see answers `404`, the same as no Box.

## Stop, delete and launch

```bash
sc box launch <target> [--detach]       # owner/repo#n, owner/repo, a GitHub URL, or n in a clone
sc box stop <box> [--detach]            # your own Box; notes whether its work is pushed
sc box delete <box> [--yes] [--detach]  # your own Box; archives its sessions, then deletes
```

- Each starts a job on the Kitchen and follows it: the log goes to stderr,
  and `--json` prints the job as it ended (`{"id","kind","state",...}`).
  `--detach` prints `{"job","kind","machine"}` and returns.
- `sc box launch --json` prints the launch answer instead:
  `{"state":"ready","machine","path","url","job"}`. Pass `path` to
  `sc connect` for a shell. A Box that is ready is not launched again. A new
  Box uses up sc's GitHub grant, so a later launch asks for the browser again.
- If the Box has an unfinished job already, sc follows that job instead and
  says so on stderr.
- `sc box delete` asks with what the last stop found (`work all pushed`,
  `work not pushed`, or no check since the launch). An agent has no
  terminal: without `--yes` the command refuses and exits 1. Run
  `sc box stop` first to get a fresh work check, read it with
  `sc box show <box> --json` (`work`), and pass `--yes` only when unpushed
  work may be lost.
- Only the launcher stops or deletes: someone else who sees the Box gets
  `the Kitchen answered 403`, anyone else `404`.
- Do not use `sc stop`/`sc delete <machine>` for a Box: they skip the work
  check and the archive.

## Pairing

`sc box pair <box>` asks a running Box for a new T3 pairing link, as the
Box's pairing page does. It prints the browser link and the `t3code://` app
link, valid for 15 minutes; `--json` prints
`{"pairing_url", "app_link", "minutes_left"}`.

- Who may: the launcher, and anyone who can write to the Box's repository.
  Anyone else gets `404`. Your own Box needs no GitHub access.
- Exit 1, nothing on stdout: `409` (not running, or an unfinished job: wait
  for it, `sc box log <box>`), `503` (Sandcastle did not answer), `502` (the
  Box gave no link: try again, then launch the Box again).
- The link holds a secret token. Hand it to the person who asked; never write
  it to a log, a file in a repository, an issue or a PR.

## Live sessions

```bash
sc box session list <box> [--json]
sc box session show <box> <session> [--from <offset>] [--follow] [--json]
```

- `list` prints the Claude Code sessions on a running Box, newest first, each
  followed by its subagents (indented). Take a session id from it.
- `show` prints the transcript's end (at most 512 KiB) unless `--from` names a
  byte offset; `--from 0` reads from the start. Texts are redacted.
- `--follow` asks again every three seconds and prints what is new, until the
  Box stops or the process is ended. It does not end on its own while the Box
  runs: an agent runs it with a timeout or in the background. With `--json`
  each read with new entries is one line of JSON.
- To poll without `--follow`, read `.chunk.to` from a `--json` answer and pass
  it as `--from` next time.
- Both exit 1 when the Box is not running or did not answer (stderr says
  which), and on `404`: no such Box or session, or the person may not read the
  repository. A read never starts a stopped Box.

## Archives

A deleted Box's archive, as the Kitchen's archive pages show it. The archive
is named by its number, which `sc box list --deleted` prints.

```bash
sc box archive show 12 --json                # the archive, its sessions, may I download it
sc box archive session 12 0b9c-session       # one Claude Code session, redacted
sc box archive download 12 -o box.tar.zst    # the Box's own files, a .tar.zst
```

- The launcher and everyone who reads the repository read an archive. Only
  the launcher and those who write to the repository download it:
  `.archive.download` in `show --json` says which. Anyone else gets `404`.
- `session` prints the end of the transcript (8 MB at most) with tokens and
  private addresses replaced. `--json` has `clipped` and `entries`.
- `download` never replaces a file. Without `-o` it writes the Kitchen's file
  name in the current directory and refuses if that name is taken. With `-o`
  it refuses an existing file unless `--force` is given. A failed download
  leaves no file.

## Jobs

Launches, stops and deletes are jobs. `sc kitchen job` shows the jobs the
Kitchen's job pages show the person: their own, and those in repositories
they can read.

```bash
sc kitchen job list --json            # {"running": [JobRow], "past": [JobRow], "github_error": null|"..."}
sc kitchen job show 42 --json         # the job with its whole log: id, kind, state, machine, exit, failure, phases, lines, links
sc kitchen job show 42 --follow       # log to stderr until the job ends, then the job on stdout
```

- A `JobRow` is `id`, `kind` (`launch`, `stop`, `delete`), `state` (`queued`,
  `running`, `done`, `failed`), `machine`, `repository`, `login`,
  `started_at` and `seconds`. The list looks at the newest 500 jobs.
- `job show` without `--follow` is a read: a failed job exits 0, with its
  `failure`. With `--follow` a failed job exits 1.
- `links` is there only for the starter of a launch whose pairing link is
  still valid.
- A job the person may not see answers `There is no such thing, or you may
  not see it.` and exits 1.
- To follow one Box's launch, `sc box log <box> --follow` finds the job for
  you.

## Repository secrets

`sc kitchen secret list, set, unset`. What the repository's secrets page does,
for an admin of the repository on GitHub only: others get `403` (they read it)
or `404` (they do not, or the repository is outside the Kitchen's
organization). `--repo owner/repo` defaults to the clone's `origin`.

```bash
sc kitchen secret list --json                         # names, required, who set each value when; never a value
printf %s "$VALUE" | sc kitchen secret set API_KEY    # value from stdin; --from-file <path> also works
sc kitchen secret unset API_KEY --yes                 # --yes is required without a terminal
```

- Never pass a value as an argument; `set` takes none. Pipe it or use
  `--from-file`. sc drops one trailing newline and never prints the value.
- A refused name or value exits 1 with the Kitchen's reason (`422`, a
  `field` of `name` or `value`): a reserved or non-shell name, more than
  64 KiB, or a line shorter than 8 characters.
- `list --json`: `{"repository","file":{"state":"read"|"none"|"invalid","reason"?},
  "asked":[{"name","description","required","value":{"set_by","set_at"}|null}],
  "others":[{"name","value"}]}`.

## Cleanup

Cleanup stops idle Boxes and deletes stopped Boxes whose work is all pushed.
Everyone reads it. Only a Kitchen admin changes it; anyone else gets
`the Kitchen answered 403: Only a Kitchen admin may change Cleanup's mode or run it.`

```bash
sc kitchen cleanup show [--json]                # mode, rules, runs, what happens next to each Box
sc kitchen cleanup set-mode off|report|act [--yes]
sc kitchen cleanup run [--yes]                  # start a run now and return
sc kitchen cleanup run <box> [--yes]            # ask a Box again that Cleanup gave up reading
```

- `show` names your own Boxes and those of repositories you can read. Without
  a GitHub grant it names only your own and asks for no browser trip.
  `--json` is the Cleanup page's props (`mode`, `can_administer`, `runs`,
  `boxes[].{machine,action,due,why,needs_person}`, …).
- `report` runs the rules and changes nothing. `act` stops and deletes.
- `set-mode act`, and `run` while the mode is `act`, ask first. Without a
  terminal they refuse unless `--yes`. Pass `--yes` only when the person asked
  for Boxes to be stopped and deleted.
- `run` does not wait. It prints `started` as `run`, `off` (nothing ran) or
  `busy` (a run is going on). Read the outcome with `show`.
- `run <box>` takes a Box that `show` lists with `needs_person`. Any Box `show`
  does not name to you is a `404`.

## Status, sign-in and the GitHub App

```bash
sc kitchen status --json      # {"login","kitchen_admin","github":"ready"|"needed","version","org"}
sc kitchen sign-in            # sign in, or renew GitHub access; a no-op when access is at hand
sc kitchen github-app --json  # Kitchen admins: the GitHub App page's props plus "setup_url"
```

- Run `sc kitchen status --json` first to learn who sc acts as. It asks
  GitHub nothing and never opens a browser for a renewal. `"github":"needed"`
  means the next command that reads someone else's Box asks for a browser
  approval; `sc kitchen sign-in` does that approval up front.
- `sc kitchen sign-in` with a working token and GitHub access prints
  `Already signed in to the Kitchen as <login>.` and does nothing. To act as
  someone else, run `sc kitchen sign-out` first.
- `sc kitchen github-app` is for Kitchen admins; anyone else gets exit 1 and
  `the GitHub App status is for Kitchen admins, and you are not one`. Read
  `missing` for what an admin has to fix. Setting up a new App needs a
  browser: hand the person `setup_url`.

