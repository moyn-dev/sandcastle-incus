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

`sc kitchen job list, show`. Not built yet.

## Repository secrets

`sc kitchen secret list, set, unset`. Not built yet.

## Cleanup

`sc kitchen cleanup show, set-mode, run`. Not built yet.

## Status, sign-in and the GitHub App

`sc kitchen status, sign-in, github-app`. Not built yet.

