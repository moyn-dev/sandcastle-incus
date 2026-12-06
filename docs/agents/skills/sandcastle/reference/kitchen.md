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

`sc box archive show, session, download`. Not built yet.

## Jobs

`sc kitchen job list, show`. Not built yet.

## Repository secrets

`sc kitchen secret list, set, unset`. Not built yet.

## Cleanup

`sc kitchen cleanup show, set-mode, run`. Not built yet.

## Status, sign-in and the GitHub App

`sc kitchen status, sign-in, github-app`. Not built yet.

