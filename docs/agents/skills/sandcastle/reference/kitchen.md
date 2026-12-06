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

`sc kitchen job list, show`. Not built yet.

## Repository secrets

`sc kitchen secret list, set, unset`. Not built yet.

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

`sc kitchen status, sign-in, github-app`. Not built yet.

