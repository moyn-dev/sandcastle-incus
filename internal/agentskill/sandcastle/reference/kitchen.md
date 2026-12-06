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

`sc box pair`. Not built yet.

## Live sessions

`sc box session list, show`. Not built yet.

## Archives

`sc box archive show, session, download`. Not built yet.

## Jobs

`sc kitchen job list, show`. Not built yet.

## Repository secrets

`sc kitchen secret list, set, unset`. Not built yet.

## Cleanup

`sc kitchen cleanup show, set-mode, run`. Not built yet.

## Status, sign-in and the GitHub App

`sc kitchen status, sign-in, github-app`. Not built yet.

