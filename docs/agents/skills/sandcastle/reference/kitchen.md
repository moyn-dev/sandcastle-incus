# The Kitchen from the shell: `sc box` and `sc kitchen`

The Kitchen launches a Box for a GitHub repository, issue or pull request.
Everything its pages offer has an `sc` command (issue #302). `sc box` holds
what belongs to one Box. `sc kitchen` holds what belongs to the whole Kitchen.

**Built slice by slice.** `sc box --help` and `sc kitchen --help` list the
commands that are built. A command whose slice is not merged yet is hidden,
prints `` `sc box list` is not built yet (issue #302) `` and exits 1.
`sc connect <target>` and `sc kitchen sign-out` work today.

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
- `sc stop <machine>` and `sc delete <machine>` act on the Machine through
  Incus, with no work check and no archive. `sc box stop` and `sc box delete`
  ask the Kitchen, which checks the Box's work and archives its sessions.

## Box list, show and log

`sc box list, show, log`. Not built yet.

## Stop, delete and launch

`sc box launch, stop, delete`. Not built yet.

## Pairing

`sc box pair`. Not built yet.

## Live sessions

`sc box session list, show`. Not built yet.

## Archives

`sc box archive show, session, download`. Not built yet.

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

`sc kitchen secret list, set, unset`. Not built yet.

## Cleanup

`sc kitchen cleanup show, set-mode, run`. Not built yet.

## Status, sign-in and the GitHub App

`sc kitchen status, sign-in, github-app`. Not built yet.

