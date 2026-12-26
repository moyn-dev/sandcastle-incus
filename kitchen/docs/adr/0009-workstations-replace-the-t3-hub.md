# ADR-0009: Workstations replace the T3 hub, and a Workstation asks the Kitchen

Date: 2026-12-25. Status: accepted for #612, after a security review in three rounds and a final check by reviewers who did not write it. Replaces the T3 hub's
rules (#445, #447, #454) in `AGENTS.md` ("The T3 hub") and `CONTEXT.md` ("T3
hub", "Hub link"). Those entries are removed with the hub's code.

The T3 hub was one Box per person. Its T3 linked the person's other Boxes, and
the Kitchen made each link itself: it minted a pairing code on the Box and ran
`t3 environment link` on the hub through `sc connect`. A person's own machines
cannot be hubs. They are in another tenant, the Kitchen cannot reach them, and
it must not hold a key to them. People also need more than one: business Boxes
on the business machine, private Boxes on the private one.

A **Workstation** is any machine with T3 that a person registers with the
Kitchen. A small service on the machine asks the Kitchen which Boxes belong
to it and links them itself. The Kitchen never connects to a Workstation.

## Facts this design rests on

Measured on 2026-12-25 with T3 0.1.17 (the issue's table, and two scratch T3
servers on loopback in this Box).

- `t3 environment link <url> --pairing-code <code> --access <level>` makes a
  session on the Box, valid for 30 days. Its `subject` is `mcp-client`, and
  its `client.label` is `T3 Code · <the linking machine's hostname>`. The
  label is the linking machine's choice. The session does not record the
  pairing code it came from. Its scopes follow the access level:

  | Access | Scopes of the session |
  |---|---|
  | `read-only` | `orchestration:read` |
  | `approval-required`, `auto-accept-edits`, `auto` | `orchestration:read`, `orchestration:operate` |
  | `full-access` | the two above, plus `settings:write` and `source-control:write` |
- **A pairing code from `t3 pair` without `--scope` carries all 16 default
  scopes**, `terminal:operate`, `filesystem:write` and `access:write`
  among them. Whoever holds such a code can redeem it as a browser session,
  not as a link. That gives a 30-day session with subject `one-time-token`
  that can mint more pairing tokens (security review of this ADR, on a
  scratch server). `t3 pair --scope ..` limits a code. T3 enforces the
  limit: a code with `orchestration:read` and `orchestration:operate`
  links at `auto` and is refused at `full-access` ("That pairing code cannot
  grant this access").
- `t3 environment link --from -` reads `<url> <code>` lines on stdin, so the
  code is in no process's arguments.
- Linking the same Box again replaces the link in place. **The earlier session
  on the Box is revoked at once.** Threads started over the earlier session
  can no longer be changed (`capability_denied`). A renewal is a new link, so
  it loses control of those threads in the same way.
- `t3 environment unlink` forgets the link on the linking machine and ends its
  session on the Box when the Box answers.
- Both ends need `linkedEnvironmentsEnabled`. It takes effect without a
  restart.
- At access `auto-accept-edits`, a delegated task waited for an approval
  that only the Box showed. At `auto` it finished. **Corrected on 2026-12-25
  (#626):** the sending thread of that measurement ran at `full-access`, and
  the result depends on the sending thread's mode. The Box's thread is never
  broader than the parent's mode or the access: a broader named `runtimeMode`
  is refused (`runtime_mode_escalation_denied`), and without one the parent's
  mode is the ceiling, which the Box's project default or provider can narrow. A parent at `approval-required`
  sends a supervised task at every access that operates (`read-only` sends
  none, decision 10). T3
  0.1.17 does not relay the remote child's approval. With `mode: "wait"` the
  result returned at the timeout says `workState: working`,
  `pendingApproval: null` and `waitTimedOut: true`,
  where a local child returns `pendingApproval` at once. A Codex child on the
  Box may refuse a delegated task as coming from another agent. A phone paired
  with the Workstation may list linked Boxes and show their threads; answering
  an approval takes the Box's own T3.

## Decisions

### The two credentials

1. **The Workstation key** belongs to the service on the machine. It is
   `scws_` followed by 48 random characters (`str::random`). The Kitchen keeps
   only its SHA-256 (`workstations.key_hash`, unique). Its guard,
   `WorkstationKeys`, applies to the `/api/workstation/*` routes and to nothing
   else. The CLI token guard and the jot guard do not accept it, and it is not
   accepted on any web route. The key can do three things:
   - read its own Workstation's list (decision 9)
   - get a pairing code for a Box on that list (decision 10)
   - report what it did (decision 11)

   It cannot launch, stop or delete a Box, read sessions or threads, see
   another Workstation, or read or change rules. Its guard looks up the row on
   every request, with no cache, and checks the owner's membership the way
   `CliTokens` does (`membership::standing`; `Left` cuts the person off,
   decision 16). A key unused for 90 days stops working. The Workstation stays
   in Settings, marked "key expired", until the person signs the machine up
   again or removes it.
2. **The Workstation's MCP access** (second part, its own pull request)
   belongs to the agents on the machine. It is a separate secret, `scwa_`
   followed by 48 random characters, kept as a SHA-256 in
   `workstations.mcp_token_hash`. Only the person can make it, in Settings in
   the browser, and it is shown once. The Workstation key cannot obtain it.
   It is accepted only on `POST /mcp` (decision 18).

   The split limits what each secret can do over the network. It does not
   stop an agent that runs as the same user on the machine from reading the
   service's key file. Agents on a Workstation already drive every Box linked
   to it through T3, so the key adds little to what they can do. The
   documentation says this plainly.

   The row also keeps `mcp_token_created_at` and `mcp_token_last_used_at`.
   Making a new token in Settings replaces the old hash, so the old token
   stops at its next request; removing it clears the three columns. A token
   unused for 90 days stops working, as the key does, and Settings marks it
   "expired". Removing the Workstation and `membership::cut_off` delete the
   row, and the token with it.

### Sign-up

3. **One command on the machine**: `sc workstation sign-up --kitchen <url>`.
   It follows the CLI sign-in's shape (`actions::cli`), with its own tables
   and routes, so that a CLI token and a Workstation key can never stand in
   for each other.
   - `POST /api/workstation/sign-ups` (no credential, 10/min per address)
     returns a user code `XXXX-XXXX`, a secret for polling, the approval URL
     and an interval. The Kitchen stores the user code and the secret's
     SHA-256. The request carries the machine's hostname and T3 version. Both
     are untrusted and shown only as labels, escaped.
   - The machine prints the URL and the code. **There is no URL with the code
     filled in.** The person signs in and types the code at
     `/settings/workstations/approve`. The CLI sign-in offers a filled-in URL.
     A Workstation sign-up must not, because its result is a machine that can
     drive the person's Boxes. Someone who sends a person a filled-in link must
     not get a Workstation by one click (device-code phishing).
   - The approval page says, before the button, what the machine will be able
     to do: drive every Box that the person's rules give it, with the chosen
     access. It also says that the Kitchen cannot check who controls the
     machine. The person names the Workstation (the hostname is the default)
     and chooses the access level. The default is `auto`, and the other
     levels are T3's own: `read-only`, `approval-required`,
     `auto-accept-edits`, `full-access`. Approving takes the signed-in
     session, its CSRF token and membership, as `cli_approval` does. It
     expires 10 minutes after the sign-up began.
   - `POST /api/workstation/sign-ups/poll` with the secret answers
     `pending`, then `approved` once with the key and the approving login,
     then `410`. The service prints that login, so the person sees whose
     Workstation the machine became. **The key is made in one write
     transaction**: its first statement is a conditional `DELETE` of the
     approved, uncollected sign-up (no row deleted: `410`), followed by the
     insert of the `workstations` row with the key's hash. The plaintext key
     exists only in the response. The approval is a conditional `UPDATE`
     (pending, not expired). A sign-up that is approved and not collected
     within 2 minutes expires without a key. `membership::cut_off` deletes
     the person's sign-ups first and their Workstations second, each in its
     own write. A poll either commits before the cut-off's write, and the
     cut-off then deletes the Workstation it made, or finds no sign-up. Unlike
     the CLI poll (`membership.rs`: "A poll that claimed its sign-in a moment
     ago can still mint one"), no key outlives the cut-off. A test holds the
     two in both orders.
   - The approval page and the Workstation's row in Settings show the
     sign-up's source address and time. Typing the code is limited to 10
     tries a minute per browser session. A person has at most 10
     Workstations. The hostname label is cut to 63 characters, the version
     to 32.
   - **A new Workstation gets no Box.** The rules' "everything else" starts as
     Don't link (decision 6). The person has to make a rule or choose the
     Workstation for a Box before anything is linked. A phished approval
     therefore links nothing until the person acts again on the Workstation's
     own row.
4. The machine keeps the key in `~/.config/sandcastle/workstation/key`, mode
   `0600`. It also keeps the Kitchen URL and the Workstation's id in
   `config.json`, and its own link records in `state.json`. Signing up again
   on the same machine makes a new Workstation, and the old one stays until
   the person removes it. It never takes over another Workstation's row.

### Rules: which Box belongs to which Workstation

5. **A Box's choice** is `boxes.link_choice`: `auto`, `none` (Don't link) or
   `workstation`, with `boxes.link_workstation_id`. The type is
   `LinkChoice::{Automatic, DontLink, Workstation(WorkstationId)}`. It belongs
   to the Box and stays at a relaunch. Only the Box's launcher sets it,
   through the launch's **Link to**, the Box's card, `sc box launch
   --link-to` or the person's own `launch_box`. A Workstation's MCP launch
   sets it only on a Box it creates (decision 19). `Workstation(id)` must
   name a Workstation of `boxes.user_id`. A name given to `--link-to` is
   looked up among the caller's own Workstations alone, because names are
   not unique across people.
6. **Rules** are `workstation_rules(user_id, scope, subject,
   workstation_id NULL)`, unique on `(user_id, scope, subject)`. The scope is
   `repository` (subject `owner/repo`), `owner` (subject `owner`) or
   `everything_else` (subject empty). A `NULL` Workstation means Don't link.
   Subjects are stored in lower case, because GitHub's names are not case
   sensitive. With no `everything_else` row, everything else is Don't link.
   A repository rule also stores GitHub's id for the repository, resolved
   when the rule is saved (`github::resolve`), and matches a Box by
   `boxes.github_repository_id`, as repository secrets do (#325). A
   repository renamed after the rule or the Box still matches. A Box without
   an id (one from before its first renewal handover) matches by name until
   its next Launch writes the id.
7. **Resolution** is one pure function:
   `resolve(box, rules) -> Option<WorkstationId>`. The most specific choice
   wins: the Box's own choice when it is not Automatic, then a repository
   rule, then an owner rule, then everything else. **Only the rules of the
   Box's launcher (`boxes.user_id`) apply**, and a Workstation answers only
   for its own person's Boxes. `resolve` returns a Workstation only when its
   `user_id` is the Box's `user_id`, the Box's own choice included. A Box of
   another launcher is therefore never on a Workstation's list, whatever any
   row says. Each request computes the list again from the stored rows, and
   nothing caches it. A rule matches the repository's name as GitHub last
   answered it for the Box's record (`ResolvedRepository` at the Launch),
   never a name a caller typed, which GitHub may redirect after a rename.
8. **Removing a Workstation never moves a Box to another one.** The rules
   that named it become Don't link (`workstation_id` set to `NULL`), and so do
   the Boxes whose own choice named it. If such a rule were deleted instead,
   the Box would fall through to a broader rule, which could name the other
   Workstation: a business Box would end up on the private machine.

### What the Kitchen answers

9. **`GET /api/workstation/boxes?after=<version>`** (Workstation key) holds
   the request open for up to 50 seconds. It answers as soon as the list
   differs from `version`, or with the same list when the 50 seconds end.
   The list holds:
   - `version`, a hash of the list
   - the Workstation's `access` level
   - for each Box on the list, `box` (`B-<id>`), `name`, `url` (its HTTPS T3
     origin, as the hub took it from `https_origin`), `running`, and
     `link_until` as the Kitchen last recorded it

   It holds no pairing code, no session and no other person's Box. The
   service asks again at once after each answer. After an error it waits
   with backoff, from 5 seconds up to 5 minutes. The request checks the
   Kitchen's stored rows every 3 seconds and sends no `sc` call. Its
   `running` comes from the Kitchen's latest machine list, as the
   Dashboard's does. Each Workstation can hold 2 requests open at once and
   make 30 a minute.
10. **`POST /api/workstation/boxes/{box}/pairing`** with `{"renew": bool}`
    answers `{"url", "code", "expires_at"}`.
    - The Box must be on this Workstation's list at this moment. A Box that
      does not exist, is not on the list, or belongs to another person
      answers the same `404`, so the answer does not tell whether the Box
      exists.
    - The Box must be running, asked of a fresh `sc ls` (`States::Asked`),
      and have an HTTPS origin. Otherwise the answer is `409 not_running`.
      Every `sc connect` starts a stopped Box, so no `/api/workstation` call
      may reach a Box that this listing does not show as running. The key
      cannot start a Box.
    - Before minting the code, the Kitchen turns `linkedEnvironmentsEnabled`
      on, on the Box (`sc::allow_linked_environments`).
    - **The code is scoped to the Workstation's access** (the table under
      "Facts"). The Kitchen does not rely on the Box's own `box.sh`, because
      a Box keeps the script of its last Launch, and the script before this
      release drops any argument after the label. The Kitchen sends its own
      script over `bash -s`, as `t3.sh` is sent. The script runs
      `t3 auth pairing create --ttl 2m --label "Workstation W-<id>" --scope ..
      --json`, which returns the pairing's `id`, its `scopes` and the code,
      and then reads that `id`'s `createdAt` and `expiresAt` from
      `t3 auth pairing list --json`. Nothing is matched by label. **The
      Kitchen hands the code out only when the pairing's scopes are within
      the access.** Otherwise it revokes the pairing and answers
      `409 relaunch_needed`. The output's `credential` and code are scrubbed
      from anything but the answer. The pairing's `createdAt` and
      `expiresAt`, in the Box's own clock, are the window of decision 12. The code cannot become a session with more
      than the access the person chose, whatever the machine asks for.
    - **The access levels differ in what the Box enforces only at the
      ends.** `read-only` cannot operate, and `full-access` adds
      `settings:write` and `source-control:write`. `approval-required`,
      `auto-accept-edits` and `auto` give the same scopes. Between them,
      only the Workstation's own T3 decides how far its agents go, so
      against a hostile machine they are one level. The approval page and
      Settings say so beside the choice.
    - **Windows on one Box never overlap.** While any earlier row for the
      Box has an open window, this Workstation's own included and a removed
      Workstation's (`workstation_id` `NULL`) included, a code request
      answers `409 window_open` with `retry-after`. Otherwise a new session
      would fall inside the earlier window and be recorded, and revoked, with
      the earlier row: after a move to another Workstation, or after the
      person lowered the access.
    - Between the fresh `sc ls` and the mint, a Box can be stopped by its
      person. The mint's `sc connect` then starts it again. This is
      accepted: the Box was running a second before, and nothing else
      follows from it.
    - The code comes from `sc`'s output and goes only into this response
      body, with `Cache-Control: no-store`. It is never in a command line, a
      log line, a stored row, a flash, a prop or an error. On a failure the
      answer is a fixed sentence, and `sc`'s output is scrubbed of the code,
      as the hub did with `[code]`.
    - **A renewal waits while a thread runs.** With `renew: true`, the Kitchen
      reads the Box's threads, as `list_threads` does, after the fresh
      `sc ls` has shown the Box running and before the mint. When a thread is
      running, or the threads cannot be read, and the link has more than 24
      hours left, it answers `409 busy`, and the service asks again later. In
      the last 24 hours it renews anyway, because the link's expiry would end
      control of those threads too, and it records that in the link's last
      report. **The wait is only for a renewal that keeps or raises the
      access.** A lower access is enforced by the reconcile (decision 15),
      not by the service's renewal, so it never waits for a thread.
    - Limit: 10 codes a minute per Workstation, and at most 4 `sc` calls
      from `/api/workstation` at once across the Kitchen. A busy limit
      answers `429` with `retry-after`.
    - **Each code leaves its own row** in `workstation_links`, never
      replaced: Workstation, Box, the T3 pairing id (from
      `t3 auth pairing create --json`), the code's scopes, its window and
      later the sessions it became (decision 12). With `window_open`, a Box
      has at most one open code.
11. **`POST /api/workstation/reports`** with `{"box", "result": "linked" |
    "unlinked" | "failed", "link_until"?, "message"?}` records what the
    service did. The card and Settings show it. The message is shortened to
    300 characters and escaped, and is treated as untrusted. The service
    replaces the code in T3's output with `[code]` before sending. A report
    on a Box that is not on the list answers `404` and changes nothing. The
    Kitchen trusts a report for display only. Revoking never depends on one
    (decision 12).

### How the service links

12. **The Kitchen finds the session itself.** A session's label and subject
    are the redeemer's choice, so they prove nothing. When a code has
    expired, a queued job reads the Box's sessions raw (`t3 auth session
    list --json`, not `t3::read`, which leaves out sessions labelled
    "Kitchen cleanup" and "Kitchen T3"). It records in
    `workstation_links.box_session_ids` **every session, whatever its
    subject or label**, that was issued between the pairing's `createdAt`
    and `expiresAt` (both in the Box's own clock, read at the mint, so no
    clock of the Kitchen is compared) and whose scopes are within the
    code's. That includes the Kitchen's own short `Kitchen T3` read sessions
    of that window. Revoking one of them is harmless, and none may be left
    out by its label, which anyone with `access:write` can choose. A
    scoped code cannot make a wider session, so that covers whatever the
    code became. When a person links or pairs the same Box by hand inside
    that window, the Kitchen records that session too, and may later revoke
    it. A revocation that reaches too far is preferred over one that misses
    a session. The job checks `sc ls` first. When the Box is stopped, the
    job waits until it runs, and the window still applies. Until the job has
    run, the row counts as an **open window**, and the reconcile of decision
    15 treats it as a session it must end.
13. **The service** is `sc workstation run`, in `sc` (Go). It runs as a user
    service: `sc workstation service install` writes a systemd user unit on
    Linux and a launchd agent on macOS, and `scripts/workstation.sh` calls it
    for a Sandcastle machine. It turns `linkedEnvironmentsEnabled` on in the
    machine's own T3 settings, with the same `jq` and `flock` write that
    `box.sh` uses. On each answer it brings the machine's links in line with
    the list:
    - **Link** a running Box on the list that the machine has not linked: ask
      for a code, run `t3 environment link --from - --access <access>` with
      the line `<url> <code>` on stdin, so the code is in no process's
      arguments, and report.
    - **Change access** when the list's access differs from the link's. This
      is a renewal (decision 10, `renew: true`).
    - **Renew** a link with less than 7 days left (`renew: true`).
    - **Unlink** a link that this service made for a Box that is no longer on
      the list: `t3 environment unlink <id>`, then report.

    **The service touches only links it made.** It records each link's
    environment id in `state.json`, and it never unlinks a link that is not
    there. Links a person made by hand stay as they are. The service holds a
    lock file while it works (`flock`), so a second copy waits. Its state is
    the machine's T3 links and `state.json`, so running it twice, or after a
    restart of the machine or of the Kitchen, converges on the same links.
14. **A link never delays or fails a launch.** A launch only stores the Box's
    choice. The Workstation sees the new Box on its next answer and links it
    once the Box runs. When the Workstation is off, the link follows when it
    comes back.

### How a link ends

15. **The Kitchen revokes, and the service cleans up.** Revocation is one
    stateless **reconcile**, `workstation_links::reconcile(box)`, and not a
    comparison of before and after. A link row is **stale** when its
    Workstation is gone, when `resolve(box)` is no longer that Workstation,
    when the person's membership is not `Served`, or **when its code's
    scopes exceed the Workstation's current access** (the person lowered
    it). For each stale row the reconcile revokes the row's unused pairing
    (`t3 auth pairing revoke`). It reads the window's sessions itself when
    they are not recorded yet, and does not wait for the window's job. It
    then revokes every session of the row (`t3 auth session revoke`). A
    stale row whose window is still open is revoked again when its window
    closes. Only then is the row removed. So a code
    redeemed after a rule change, a removal or a cut-off still loses its
    session. The reconcile runs:
    - when a window closes (decision 12)
    - after every change of a rule or a Box's choice, for each of the
      person's Boxes
    - at a Workstation's removal and at a cut-off
    - in the sweep, every 5 minutes, for every Box with a stale row
    - when a Launch or a start makes a Box run, before anything else talks
      to it

    Two changes saved before the job runs give the same result as one. An
    offline, broken or hostile Workstation therefore loses its link
    sessions on the Box whatever it does. The service's unlink only tidies
    the machine.

    **Revoking the sessions is not containment.** Every level but
    `read-only` grants `orchestration:operate`, which runs agents and shell
    commands on the Box. A hostile Workstation can use them to make its own
    pairing or session on the Box (`t3 pair`, `t3 auth session issue`) that
    no window covers. Threads it started keep running after the revocation.
    So when a Workstation is removed, or its access drops from `operate`,
    Settings says that only relaunching or deleting the Box clears what the
    Workstation may have left there. The Box's card names each Box that was
    linked to it at an `operate` level.

    The reasons, and what follows from each:
    - **A changed rule or a Box's changed choice.** The new Workstation links
      the Box on its next answer, and the old one's rows are stale.
    - **The Workstation removed.** The row is deleted, so its key fails on
      the next request (`401`). Rules and Box choices that named it become
      Don't link (decision 8). Its link rows stay, without the Workstation
      (`workstation_id` set to `NULL` and `was_workstation` kept), and are
      stale. The reconcile ends their sessions on every running Box at
      once.
    - **A Box deleted.** Its sessions go with the Machine. The service sees
      the Box leave its list and unlinks.
    - **A Box stopped.** It stays on the list, and its link stays. T3 shows
      the link as waiting until the Box runs again.
    - **Expiry.** The service renews before the 30 days end (decision 13).
      If it does not, the session on the Box expires by itself.
    - **The person leaves the organization.** See decision 16.

    A revocation that cannot run because the Box is stopped stays pending,
    and nothing starts the Box for it. A stopped Box serves no session. When
    a Launch or a start makes it run, the reconcile runs first. A Box
    started some other way (`sc start` by hand) runs it at the next sweep,
    so the old session can live up to 5 minutes there. The reconcile drops
    the rows of a Box that is gone.
16. **A person who leaves the organization** loses their Workstations as if
    they had removed each one. `membership::cut_off` deletes their
    Workstation sign-ups and Workstations, and queues the revocations of
    decision 15. The Workstation guard calls `membership::standing` on each
    request, so the next request from the machine finds out. The sweep also
    asks `membership::standing` for every person with a Workstation, so a
    machine that never asks again still loses its links on the Boxes.
17. **Pairing a phone** with a Workstation is done on the machine itself
    (`t3 pair`), because the Kitchen cannot reach the machine. Settings shows
    that command next to each Workstation.

### The Workstation's MCP access (second part)

18. `POST /mcp` accepts the Workstation's MCP token beside the jot token. Its
    guard runs first. The jot guard refuses any bearer that starts with
    `scws_` or `scwa_` before it asks jot, because `jot::caller` sends a
    token it does not know to jot's server. A Kitchen secret never leaves the
    Kitchen. The caller becomes `Caller::Workstation { user, workstation }`.
    Its guard
    reads the row on every request, so a removed Workstation, a cut-off
    person, or launching switched off takes effect at the next request.
    **Every tool is decided by one exhaustive match** over the tool name:
    - allowed for this Workstation's Boxes only: `list_boxes`, `box_status`,
      `box_stats`, `box_changes`, `box_history`, `job_log` (jobs of those
      Boxes), `stop_box`, `list_sessions`, `read_session`,
      `search_sessions`, `session_prompts`, `session_export`,
      `list_threads`, `show_thread`, `start_thread`, `send`,
      `handoff_thread`, `attention`, `tool_versions`
    - allowed, with no Box: `whoami`, which answers the Workstation's
      `W-<n>`, name and access and the person's login, and nothing of the
      person's GitHub grant
    - allowed within limits: `launch_box` (decision 19)
    - refused: `delete_box` and `pair_link`. A pairing link would be a full
      T3 session, more than the link's scopes.
    - refused: `preview_link` (#613), which makes the Kitchen fetch a
      stranger's page for the person and keeps a draft in their name.

    **The match also takes the Workstation's access.** A `read-only`
    Workstation's MCP access reads, and stops its Boxes. It refuses
    `start_thread`, `send`, `handoff_thread` and `launch_box` (whose
    `message` starts a thread), because a thread that the Kitchen starts
    runs at the Box's own T3 mode and would get around the level the person
    chose. This narrows "message" and "launch" of the issue's second part
    for a `read-only` Workstation alone. For the levels that operate, the
    tools above are allowed. Settings says beside the MCP access that
    threads started through it run at the Box's own mode, not at the
    Workstation's level. That holds for `approval-required` and
    `auto-accept-edits` too, which decision 10 already counts as `auto`
    against a hostile machine.

    Tool names are an enum (`McpTool`), parsed once from the request; an
    unknown name is the protocol's unknown-tool error. The Workstation's
    dispatcher matches the enum exhaustively, and `tools/list` lists for a
    Workstation caller only the tools and inputs it allows (no `delete_box`,
    `pair_link`, `link_to`, `view=others|deleted` or `boxes=others`).
    The guard answers `Caller::{Person(User), Workstation { user,
    workstation }}`. The Workstation arm has its own dispatcher, which gates
    first and then calls the inner functions; nothing turns a
    `Caller::Workstation` back into a bare `User` for the person's tool path.

    **The gate runs before any tool code.** It resolves `box` (`B-<n>` or
    the Machine's name) to a record of the Workstation's person, which must
    `resolve` to this Workstation, and otherwise answers one "No Box
    `<name>` of yours", whatever the reason (no record, another person's,
    another Workstation's, launched by someone else). So `stop_box` never
    reaches `launchers_box`, whose `403` and `404` would differ, and
    `box_stats` never reaches a deleted archive by a `B-<n>`.

    A new tool does not compile until the match says what it may do. "This
    Workstation's Boxes" is `resolve` (decision 7), computed for each request.
    A Box that a rule or the person moves away is out of reach on the next
    call. Any other Box, including one that does not exist, answers the same
    "No Box `<name>` of yours", so the answer does not tell whether it
    exists.

    Several tools are not about one Box, so a check of a `box` argument is
    not enough:
    - `list_boxes` takes `view=mine|active` only. `others` and `deleted` are
      refused.
    - `search_sessions`, `session_export`, `attention` and `tool_versions`
      compute over this Workstation's Boxes, so `total`, `pages` and every
      count leave other Boxes out. They never filter after the query: the
      sessions explorer starts from the current captures of the Boxes that
      resolve here, so a `box`, `repo` or `launcher` filter finds nothing for
      another Box, as for one that does not exist.
    - `list_sessions`, `read_session` and `session_prompts` accept an
      archive handle (`A-<n>`) only for the current capture of a record that
      resolves here (`deleted_at` and `unreadable` unset). A deleted archive,
      a record's earlier lifetime and the `gone_to_archive` fallback are
      refused, with the same sentence.
    - `job_log` needs the job's `box_id`, whose record resolves here. A
      Build or Rebuild job, and a job without a `box_id`, are refused.

    The tools that talk to a Box's T3 (`list_threads`, `show_thread`,
    `start_thread`, `send`, `handoff_thread`) refuse a Box that a fresh
    `sc ls` does not show as running, because `sc connect` would start it.
    That would get around both the launch switch and the limit. A test lists
    every tool and asserts its rule.
19. **`launch_box` from a Workstation.**
    - The target's repository goes through the person's rules: repository
      rule, then owner rule, then everything else. A Box has no choice yet.
      The target must resolve to this Workstation.
    - When the person already has a Box for that target (the Box that
      `launch_box` without `new` would return or relaunch), that Box's own
      resolution must also be this Workstation.
    - Launching must be switched on for this Workstation:
      `workstations.mcp_launch`, a switch in Settings, on by default.
    - This Workstation must have fewer running or launching Boxes than its
      limit, `workstations.box_limit`, which defaults to 5.
    - A target whose `kitchen-setup.toml` names sibling repositories is
      refused when a sibling resolves to another Workstation or to Don't
      link. The Box's token would otherwise reach a repository that the
      rules send elsewhere. `check` reads both files (the branch's and the
      default branch's, as `Siblings::also_in` counts them) and resolves each
      sibling by GitHub's id. The job checks again in `with_siblings` from
      its own read and fails, before the second mint, when a sibling now
      resolves elsewhere: the job row notes that a Workstation's MCP access
      started it (`box_jobs.via_workstation`, and `box_jobs.workstation_id`
      with `ON DELETE SET NULL`). Before its first phase and again in
      `with_siblings`, such a job fails when its Workstation is gone (the id
      is `NULL`) or launching was switched off.

    The rules match the repository's canonical name, from GitHub's answer
    (`ResolvedRepository`), never the typed name, which GitHub may redirect
    after a rename: `automatic` is called with `github::resolve`'s id and
    name, never with a typed name. When any check fails, the answer is a
    refusal, and no job and no Box row are made. `link_to` is refused when it
    is given, not ignored. The `Picked::ByRequest` Box (a `request_id` used
    before) must resolve here too. **The count is read from the database alone**:
    Boxes that resolve to this Workstation and have an unfinished job, or
    that the launch's own `sc ls` shows as running. It is taken in one write
    transaction whose first statement is
    `UPDATE workstations SET launch_seq = launch_seq + 1 WHERE id = ?`. That
    takes SQLite's write lock before the read, as the Kitchen's patched
    claim does, so launches that arrive together, a relaunch of a stopped
    Box included, cannot exceed the limit. After the `UPDATE` the same
    transaction reads `mcp_launch` and `box_limit` again, resolves the rules
    again, checks the Box that `First` or `ByRequest` returns, counts, and
    inserts the record and the job row (`jobs::start`). `LaunchBox` is
    dispatched with `db::after_commit`, so the worker never waits on this
    transaction's lock or reads an uncommitted row. The `sc ls` is asked just
    before the transaction; a failed ask refuses ("try again"). A Box started
    outside the Kitchen between that ask and the transaction can slip past
    the count once; every start through the Kitchen is a job and is counted.
    Only a Box this launch creates gets this Workstation as its choice
    (`LinkChoice::Workstation`), written in the record's insert: a record the
    person made meanwhile keeps its own choice, and the launch checks that
    record's resolution like any existing Box. A relaunch of an
    existing Box leaves the choice as it is, so a Box on Automatic keeps
    following the rules. The tool takes no input that names a Workstation or
    a rule. Its other inputs are unchanged, and none of them widens what a
    Box holds.
    A link to an X post or an article (#613) as `target` is refused with one
    sentence: it names no repository, so no rule can give its Box to a
    Workstation.

### The hub goes, with no compatibility

20. The page `/t3-hub`, its menu item, its routes, `actions::t3_hub`,
    `t3_hub_rows`, the model `T3Hub`, its sweep, the launch's
    `link_to_hub`, the card's hub field and `tests/t3_hub.rs` are removed in
    the same release. There is no redirect and no data migration. On
    2026-12-25 no Box visible to thieso2 was a hub. **The `t3_hubs` table
    stays, empty, until the next release drops it**, because the release
    before this one still reads it after a rollback. The new tables and the
    new `boxes` columns are additions that the release before ignores.

### Launch

21. **Link to** (Automatic, each of the person's Workstations, Don't link) is
    beside the header's launch field and on the launch page. Automatic shows
    the Workstation the rules give for the target. `sc box launch --link-to
    auto|none|<workstation name>` and the MCP tool `launch_box` (the
    person's jot access) take the same option, and without it they use
    Automatic. The choice can be changed on the Box's card. A Workstation's
    own MCP access cannot choose it: a Box it creates is always its own
    (decision 19).

## Consequences

- The Kitchen holds no key to any Workstation and opens no connection to one.
  A Workstation's links depend on the machine asking. The Kitchen's own
  revocation on the Box is what ends a Workstation's access, so the Kitchen
  does not need the machine to cooperate.
- A Workstation's T3 controls every Box linked to it, at its access level.
  The Kitchen cannot check who controls the machine, as it could check that
  only the hub's owner reached the hub. The sign-up page says this. A new
  Workstation starts with no Box. Removing it revokes its sessions on every
  running Box.
- Revocation is by time window, not by label, and can over-reach into a
  person's own hand-made link or pairing to the same Box made within the
  same two and a half minutes. A hand-made link is otherwise never touched.
- A Workstation's codes carry its access's scopes, checked on the Box
  before a code is handed out. A stolen key gets at most what the person
  chose, and its link sessions end at the reconcile after the Workstation
  is removed. What an `operate` agent did on the Box in the meantime stays
  until the Box is relaunched or deleted.
- The key has no rotation of its own: to rotate, the person signs the
  machine up again and removes the old Workstation. The 90-day expiry
  covers a key whose machine is gone, not a running one.
- A renewal or an access change loses control of threads still running from
  the earlier link. The Kitchen postpones it while a thread runs, except in
  the link's last 24 hours.
- A Workstation's agents use the limited MCP access in place of the
  person's jot MCP entry. `docs/usage.html` says how to replace the entry on
  the machine with the `scwa_` token, and that an agent with the person's
  jot token keeps the person's whole access.
- `/api/workstation/*` and the sign-up are new public surfaces: a long poll,
  a code mint and a report. Each is rate-limited per Workstation or per
  address. The mint is one `sc connect` per call.

## Alternatives considered

- **Keep the Kitchen-side linking of the hub, for Boxes only.** It cannot
  reach a person's own machine. Rejected by the issue.
- **Give the Workstation a bearer session issued on the Box**
  (`t3 auth session issue`) in place of a pairing code. The Kitchen would then
  know the session id exactly. `t3 environment link` takes only a pairing
  code, and the issue decides on a two-minute pairing code.
- **Identify the session by its label** (`T3 Code · <host>`), as the hub's
  sweep did. The label is the Workstation's own choice, so a Workstation could
  take another's label, or a label no rule matches.
- **Reuse `cli_sign_ins` with a kind column.** That puts two credentials of
  different power behind one table and one poll, and the filled-in URL that
  the CLI offers would have to be switched off by a flag. Separate tables keep
  the CLI sign-in as it is.
- **Server-sent events in place of the long poll.** They give the same
  answer. A plain request-and-answer loop is simpler to make safe against a
  restart of the Kitchen and of the machine.
