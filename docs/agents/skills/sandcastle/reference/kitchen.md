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

`sc kitchen cleanup show, set-mode, run`. Not built yet.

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

