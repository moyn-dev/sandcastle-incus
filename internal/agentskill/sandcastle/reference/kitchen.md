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

`sc kitchen cleanup show, set-mode, run`. Not built yet.

## Status, sign-in and the GitHub App

`sc kitchen status, sign-in, github-app`. Not built yet.

