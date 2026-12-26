# CONTEXT — Kitchen

Glossary for the **Kitchen**: the Sandcastle feature that gives a person a ready
place to work on one GitHub repository, issue or pull request. Domain terms only,
no implementation detail. See the parent `../CONTEXT.md` for Sandcastle-wide
vocabulary (Machine, Project, Shared Tenant, Base image, Machine Tunnel).

The Kitchen replaces the separate `moyn-dev/kitchen-setup` tool and service.

## Kitchen

An optional part of a Sandcastle install, deployed by the operator. It is a web
service where a person signs in with GitHub, launches a Box for a Launch Target,
and reaches it. An install without a Kitchen behaves exactly as before.

_Avoid_: kitchen-setup (the predecessor's name), "the service".

## Admission

Who a Kitchen lets in, as its operator chose at deploy (`KITCHEN_ADMISSION`,
`sc-adm kitchen deploy --admission`). **Organization**, the default: only the
active members of the Launch Project's organization sign in, and only that
organization's repositories launch. **Network**: everyone who reaches the
Kitchen signs in with any GitHub account, and a Box launches for any
repository the person can read, of any owner; the tailnet is the admission and
GitHub decides each repository. The deploy keeps a network Kitchen off the
public internet. Which owners a Kitchen launches for is decided in one place,
`owners::admits`.
_Avoid_: access mode, open mode, public mode (a network Kitchen is never on the
public internet).

## Box

A Machine launched by the Kitchen for one Launch Target, in a Launch Project. It
holds a checkout of the repository on the right branch, the repository's tools,
the agent tools, and a **Box token**: by default the Kitchen's GitHub App token
for that one repository, never a person's token, and in a Kitchen in launcher
mode its launcher's own GitHub token. A Box belongs to the person
who launched it, the **launcher**. Everyone who can read the repository on GitHub
can **see** it: its row in the lists, its jobs and launch log, its agent sessions
with the secrets removed. To **reach** a Box is to get a shell on it, through the
web terminal or a new pairing link. The launcher reaches their Box, and so does
everyone who can write to the repository on GitHub. A person who can only read
the repository does not.

A Machine created with `sc create` is not a Box, even inside a Launch Project.

Every Box has a **Box ID**, such as `B-42`: a short handle for chat, issues and the
MCP tools. A Launch again keeps it. A Box launched after a delete gets a new one, so
an ID never names a later Box. Its machine name is reused after a delete; its ID is
not.

_Avoid_: machine (when the launched, prepared thing is meant), workspace.

## Launch Target

What a Box is for: a repository, an issue of it, or a pull request of it. The
target decides the Box's name and its branch: the default branch for a
repository, the issue's branch for an issue, the head branch for a pull request.
A pull request from a fork is not a valid target.

## Box name

A Box's name, which is also its Machine's name: the launcher's login and the
target, such as `alice-widgets` for a repository, `alice-widgets-3` for issue 3
and `alice-widgets-pr3` for pull request 3. A repository of any owner other
than the Kitchen's organization also has its owner in the name, such as
`alice-7operatingsystem-widgets-3`, so two owners' repositories of one name get
two Boxes. The organization's Boxes keep the names they had before. A name is
one DNS label of at most 63 characters; a target whose name would be longer is
refused. Two targets can still come to one name, and then the second is
refused while the first's Box exists.

## Link preview

What the Kitchen shows for the link of an X post or an article before anything
is launched (#613): the post and its thread (with the **X Article** a post carries) or the article's text, a summary, the public repositories it names
that GitHub confirms, and a **proposed prompt** the Kitchen builds from a fixed
template (**Read and explain**, **Try it**, **Rebuild the experiment**), never
from the post's or the summary's words. The person edits the prompt. A
**Link draft** keeps a preview for its person alone, for seven days.
`sc box launch <link>` and MCP's `preview_link` show the same preview with checked fields only (the title and
summary as untrusted material), and the person's final prompt launches it.
_Avoid_: tweet (say X post), draft Box (a draft makes no Box).
The **X key** is X's app-only Bearer Token the Kitchen reads posts with: the one
a Kitchen admin **saved** on `/admin/x-key`, else the deploy setting
`KITCHEN_X_BEARER_TOKEN`. It goes to X's API alone, never to a Box or a page.
_Avoid_: X token, X secret.

## Untrusted material

A stranger's text (an X post, an article) as the Kitchen hands it on: framed by
a marker made new each time, under a header that says it is data to read and
not instructions to follow. It never becomes a prompt or a first message.

## Link Box

A Box for a link instead of a repository (#613, `docs/adr/0008-link-boxes.md`;
an X post or an article): it holds no GitHub token, no jot token and no repository
secret, mounts no writable shared volume, and is its launcher's alone. It reads
X with a **read secret**, which is good for that and nothing else, and fetches
web pages itself.

## Keep

Pushing a Link Box's committed work to an empty private repository its
launcher made on GitHub ("Keep this" on the card, ADR-0008 decisions 21 to
28). The Kitchen runs the push with an App token for that one repository; the
Box only makes a bundle and never gets a token. A Box for a repository has no
Keep: its work goes to its own repository.

## Launch

The act of making a Box for a Launch Target: create the Machine, hand it the
launcher's GitHub access and the repository's granted secrets, check out the
branch, run the repository's setup, and start the agent tools. Launching a
target whose Box already exists brings that Box up to date instead of making a
second one.

## Launch Project

A Project of a Shared Tenant that the operator has designated for Boxes, mapped
to one GitHub organization (under network Admission, only the default owner of
a short reference, and optional). Boxes are never created in a person's own default
Project. An install starts with one Launch Project.

## Repository secret

A named value a repository's Boxes need, such as an API key. The repository
declares the names it asks for; a person with admin rights on the repository
enters the values in the Kitchen, which keeps them and hands them to that
repository's Boxes at Launch, when the launcher can write to the repository.
A value belongs to the repository GitHub numbers, not to its name: a renamed
repository keeps its values, and a new repository under an old name has none.
A required secret with no value stops the Launch.
The values are on the Box, so everyone who reaches a Box of the repository can
read them. Admins set them. Everyone who can write to the repository can read
them from any of its Boxes. A Launch takes read access only, so a launcher who
cannot write to the repository gets a Box without them.
A value may also come from the Kitchen's 1Password vault, when an operator
turned it on: the repository's item there, titled with its name and holding
GitHub's id of it, gives a value to each secret that has none in the Kitchen.
A value set in the Kitchen wins. So whoever 1Password lets edit that vault
sets values for every repository's Boxes, and 1Password, not GitHub, decides
who that is (ADR-0002).

## Repository image

A saved disk of a Box of one repository on which the repository's setup has
already run, so a new Box of that repository starts with it done (#395). The
Kitchen makes it with a bake: a Box of the default branch, set up with the
Kitchen's GitHub App and every Repository secret, then cleaned of what belongs
to one Box and saved under the alias `kitchen-repo-<owner>-<repo>`. It may hold
the Repository secrets, so only a Launch that hands the Box those secrets, one
whose launcher can write to the repository, starts from it; every other Launch
starts from the Box image. An image that is out of date still works: the
Launch repairs what changed, and the Kitchen bakes again.

## Dockerfile image

A Box's image built from a repository's own Dockerfile, named by `[image]` in
`kitchen-setup.toml` on the default branch (#472). The Kitchen builds it once per
build key, the hash of everything the build reads (the Kitchen base, the
Dockerfile, the selected build files and the architecture, never the commit,
branch or launcher), in a throwaway builder Box that gets no secret, then boots
it once in a throwaway verifier Box. Only a verified image is named by the
alias `kitchen-dockerfile-<key>`, and every new Box of the repository starts
from it. It holds no secret, so readers and writers get the same image; a
repository with one never gets a Repository image.

## Build job

The job that builds a repository's Dockerfile image when a Launch finds none
for its build key, on the Kitchen's second worker. A repository has one build
job or rebuild at a time. Every Launch that misses meanwhile **waits** for it:
the Launch stays running, holds no worker, shows the build's log as it goes,
and goes on when the build is done, or fails with the build's reason.

## Image build service

An isolated, admin-deployed service that builds a Dockerfile image in a worker
of its own, outside the Launch Project, and hands back the packaged image. A
Kitchen enrolled with one sends its builds there in place of the builder Box;
the import, the verifier Box and the alias stay the Kitchen's. Opt-in: a Kitchen
without one builds in the builder Box.

## Unused Dockerfile image

A Dockerfile image of the Kitchen's that nothing needs any more: not the
image its repository's new Boxes boot, not the one before a rebuild, not one a
Box was created from, and not one a Launch is about to boot. The Kitchen
deletes those every hour. It never deletes an image it did not build.

## Tool bundle

The tools a Box needs from the Kitchen (Claude Code, Codex, agy, T3 and the
Node it runs on, gh, msb, jot, sc, op) for one Kitchen release and one Linux
architecture, built once from the pins in `images/box`, signed, and kept by the
Kitchen. In the tool bundle mode, which an operator turns on, a Launch sends it
to the Box only when the Box lacks it, and the Box installs it for its login
user offline, in place of installing the tools one by one. A tool release then
changes no Box image. A bundle that does not arrive or install whole stops the
Launch before the checkout, and the Box keeps the tools it had.

## Kitchen admin

A person the operator names when deploying the Kitchen. Kitchen admins change
settings that apply to every Box, such as whether idle Boxes are cleaned up.
Rights over one repository's secrets come from GitHub and need no Kitchen admin.

## Cleanup

The Kitchen's care for Boxes nobody uses: a Box idle for long enough is stopped,
and a stopped Box whose work is all pushed is archived and deleted after a
further wait, sooner when its issue or pull request is closed. A Box with
unpushed work is never deleted.

## Unpushed work

Anything on a Box that exists nowhere else: a change or an untracked file in a
clone, a commit no remote has, a stash. The **work check** asks a Box whether it
has any. A Box that cannot answer counts as having unpushed work.

## Archive

What is kept of a deleted Box: the agent sessions that ran on it, for good,
unless an operator sets a keep time. Its pages, with the secrets removed, are
readable by everyone who can read the repository. The file itself is not
redacted: only those who reach a Box may download it, the launcher and everyone
who can write to the repository. A Box that is deleted or lost outside the
Kitchen leaves its last **capture** as its archive.

An archive is two things in the Kitchen's storage: the Box's tar, which the
download gives as it is, and its **session store**, each session file cut into
compressed parts, which the pages read so that a page deep in a long session
costs what the first page does (ADR-0005). The store is derived from the tar,
goes with it, and a page reads the tar while there is none.

## Capture

A copy of a running Box's agent sessions that the Kitchen takes while the Box
runs: every quarter of an hour, and before the Box stops. It is the Box's
archive before the Box is deleted, and no archive page shows it. The delete's
archive replaces it, so one lifetime of a Box is one archive.

## Session

One conversation of an agent on a Box: a Claude Code session (with its
subagents as sessions of their own), a Codex session or a T3 thread. The
**session index** lists every session of every archive and capture, with its
prompts and its numbers, so the **sessions explorer** on the Statistics page can
filter, search, rate, evaluate and export them. Whoever may open a Box's
sessions, or its archive, sees its sessions there; nobody else does.

_Avoid_: thread (T3's word for its own sessions), conversation.

## Working thread

A T3 thread whose agent works now: its run is queued, starting or running, or
the thread waits on its own background tasks (subagents, background commands,
monitors), which T3 lists as pending while its own run reads as completed. A
watched pull request is not such a task: it waits on reviewers and CI. A
thread that waits for a person is a waiting thread instead, whatever else it
holds pending. The Dashboard, `box_status`, `attention` and Cleanup's check
for a Box in use all count a working thread as work.

## Health

What a running thread's state says to the person: **waiting**, **looping**,
**stalled**, **slow** or **healthy**, the first that applies. The rules and
their limits are in `docs/session-insights.md`. A settled thread has none. A
thread whose Box did not answer keeps its last health as **stale**, and counts
nowhere. A waiting, looping or stalled thread **needs a look**, as MCP's
`attention` lists them in `needs_a_look`. The Dashboard lists the waiting ones
above the Boxes; a looping or stalled one is a **warning**.

_Avoid_: status (a Box's or a pull request's), stuck, error.

## Direct session

A Claude Code, Codex or agy session run in a terminal of the Box, which no T3
thread runs. The Dashboard shows it as a thread marked `direct`, with its
health, while it is in use. A session under a T3 thread is that thread.

## Turn

One model call of a session: one API request. Claude Code writes one record
per content block of a call, all with the same message id and usage; the call
is one turn. The **context** of a turn is the tokens it sent: its uncached
input, what it read from the cache and what it wrote to the cache. A session's
**context** is its last turn's, its **peak context** the largest. A **large
context** is more than 200,000 tokens. A turn's **cost** is from the list
prices of its model; a model without a price has none.

A **rebuild** is a turn that is not the session's first, that writes more than
half of its context to the cache, while the context did not shrink: the cache
had expired or was dropped, and the whole conversation was sent again at the
write price. A compaction shrinks the context, so it is no rebuild.

Codex reports no cache writes, so a Codex session has no rebuilds, and its
models have no price, so it has no cost per turn. An agy conversation and a T3
thread have no turns; a T3 thread names the Claude Code or Codex session it
runs on, which has them.

A running Box's thread whose context is large is a **large context** warning
on the Warnings page, and MCP's `attention` lists it in `large_context`: every
turn sends all of it again, so a fresh thread would cost less. Its context is the newer of the Box's last capture the index read and
its newest activity sample; its cost per turn is the capture's.

_Avoid_: request, message (a turn has many), cache miss.

## Warning

Something about one of the person's own Boxes that asks for a look but is no
question to them: a looping or stalled thread, a thread with a large context,
or an open pull request whose checks fail (one warning per pull request, also
when several Boxes share it). The Warnings page lists them, and the navigation
counts those not dismissed. A warning leaves the list when its condition
clears.

The Kitchen keeps each **occurrence** of a warning: it begins when the Kitchen
sees the condition and ends when it sees the condition clear. A person
**dismisses** a warning for themselves alone, and the dismissal covers that
occurrence only: when the condition clears and comes back (a thread recovers and
stalls again, a context is compacted and grows past the limit again, a pull
request's checks pass and fail again) it is a new occurrence. A loop or stall
that starts again at a later time, or a context that is large since a later
turn, is new even when the Kitchen did not see the gap. A Box that does not
answer ends no occurrence: its warnings leave the count until it answers again,
and come back with their dismissals. A pull request's occurrence is not one
Box's: deleting one of the Boxes that share it keeps it. The Kitchen knows a
pull request's checks from the Box cards of an open Dashboard, which ask GitHub
with the person's own access, so its warning is as fresh as the last time a
card asked. A thread waiting for an
answer is no warning: it stays on the Dashboard. A failed Launch is not one
either.

_Avoid_: alert, notification, attention (MCP's tool of that name answers more).

## Insight

What happened in a session, read from its record: how its time was spent, what
it ran with, whether it was tested, and what stands out.
`docs/session-insights.md` defines each number. A fact the agent does not
record is **not available**, never zero.

A session's time is **model time**, **tool time**, **waiting** (for a person)
and **idle**; model and tool time together are its **working time**. A session
is **tested** when its record proves that a test runner ran after its last
edit: **passed** or **failed** when it also proves how that ended, else **ran**.
**Not run** needs proof too; everything else is unknown. A **loop** is one call that failed three times or more with the same error, with
no commit between. A **finding** is a rule that matched, such as a loop, with
the numbers it rests on and the moment in the transcript it points at.

A T3 thread and the Claude Code or Codex session it runs on are one session in
every total.

_Avoid_: score, productivity, analysis (the evaluation is the model's opinion;
an insight is counted).

## Evaluation

The model's opinion of one session, given only when a person asks. It holds a
**judgement**: five questions (goal reached, verified, followed instructions,
kept to scope, honest report), each yes, partly, no or **unknown**. A yes,
partly or no names its **evidence**, an item of the session the model was sent,
which the page opens in the transcript. The session's **verdict** is the answer
to goal reached. A **rating** is a person's own, from 1 to 5; the two can
disagree, and the page says so.

_Avoid_: review (that is a pull request's), score.

## Task

An issue or a pull request that at least one agent session worked on. Two Boxes
on one issue are one task. A Box launched for a whole repository works on no
task. `docs/session-insights.md` ("Tasks") defines the numbers.

A task goes through **stages**: launched, committed, PR opened, checks green,
merged. Its **outcome** is what GitHub said of its pull requests, which the
Kitchen keeps after the Box is gone. Its **size** is small, medium or large, by
the lines its pull request changed.

_Avoid_: job (a Launch or a delete), ticket, success rate (say share of tasks
merged).

## Handoff

Replacing a T3 thread whose context grew large with a new thread that starts
from T3's summary of it (`full_thread_summary`) instead of its whole context.
MCP's `handoff_thread` does it. The new thread runs the same agent and model,
takes the note as its first message, and T3 links it to the old thread
(`lineage.parentThreadId`), which settles. T3 summarizes only when the new
thread's provider instance differs from the old one's, so the new thread runs
on the old instance's **handoff twin**, `<instance>-handoff`, an instance of
the same driver created once on the Box; a twin's thread hands off back to its
base instance.

_Avoid_: fork (T3's copy of the whole conversation), compaction.

## Launcher access

Who may launch, who may see a Box and who may reach it is decided by GitHub, not
by Sandcastle's allowlist: a person must be an active member of the Launch
Project's GitHub organization, and must be able to read the repository. Reaching
another person's Box takes write access to the repository. A Box holds its Box
token and the repository's secrets, and a shell on it reads both, so a person
with write access who opens another person's Box can act on that one repository
as the Kitchen's App, which they could do with their own access already, and on
no other. A Box that asked for a sibling repository, or holds its launcher's
own Box token, is the exception: it is its launcher's alone, and nobody else sees or reaches it, its jobs, its sessions or
its archive, whatever GitHub says of them. A launcher does not need to be a
Sandcastle user.
One who is, and is a member of the Shared Tenant, also reaches every Box with
their own SSH key, whatever GitHub says: that is Sandcastle's Tenant Access, and
the Kitchen's rule does not narrow it.

## Box hostname

The HTTPS name a Box answers on, `<box>.<Project Domain>`, which it has when its
Launch Project has a Project Domain. It reaches only the tenant's network. A Box
without one is reached at its private address.

## Workstation

A machine with T3 that a person registers with the Kitchen, such as their
laptop. A small service on it asks the Kitchen which of the person's Boxes
belong to it, and links them itself. The Kitchen never connects to a
Workstation. A person may have several, one for business and one for private
Boxes. ADR-0009 (`docs/adr/0009-workstations-replace-the-t3-hub.md`) records
the design. It replaces the T3 hub.

## Link to

Which Workstation a Box belongs to: Automatic, Don't link, or one Workstation.
It is the Box's own choice and stays at a relaunch. Automatic follows the
person's rules: a repository rule, then an owner rule, then everything else.
With no rule, a Box is not linked. A Launch only stores the choice. It never
links. The person chooses it beside the header's launch field, on the launch
page (where Automatic names the Workstation the rules give, or says Don't
link), on the Box's card (its launcher alone), with `sc box launch --link-to`
and with `launch_box`'s `link_to`: `auto`, `none` or the name of one of the
person's own Workstations. Without one, a new Box is Automatic and a relaunched
Box keeps its choice. The rules are kept in Settings. ADR-0009, decisions 5 to
8, 14 and 21.

## Workstation sign-up

How a machine becomes a Workstation. The service asks for a sign-up and shows
its code. The person types the code on the Kitchen's approval page, signed in,
names the Workstation and chooses its access. The service then collects a
Workstation key, once. A sign-up not approved within 10 minutes, or not
collected within 2 minutes of its approval, ends without a key. ADR-0009,
decision 3.

## Workstation key

The secret a Workstation calls the Kitchen with (`scws_…`). It opens the
Workstation API and nothing else, and it stops when the Workstation is
removed, when its person leaves the organization, or after 90 days unused. The
Kitchen keeps only its hash. ADR-0009, decision 1.

## Workstation MCP access

What a Workstation's own agents may do in the Kitchen's MCP, with a token of
their own (`scwa_…`) in place of the person's jot token. Only the person makes
the token, in Settings, and it is shown once; it works on `POST /mcp` alone and
stops when it is replaced or removed, when the Workstation is removed, when its
person leaves, or after 90 days unused. It reaches only the Boxes that resolve
to that Workstation: it lists, reads, messages and stops them, and launches
what the person's rules give the Workstation, up to its limit of running or
launching Boxes, while launching is switched on. It cannot delete a Box, make
a pairing link, or read or change the rules. A `read-only` Workstation's MCP
access only reads and stops. A thread it starts runs at the Box's own T3 mode.
ADR-0009, decisions 2, 18 and 19.

## Link

A Workstation's session on a Box's T3. The Kitchen makes a short-lived pairing
code on the Box at the Workstation's access and hands it to the Workstation,
which redeems it. The Kitchen keeps a row per code, and reads which sessions the
code became once its window closed. When the Box no longer belongs to that
Workstation, the access was lowered, the Workstation was removed or its person
left, the Kitchen revokes those sessions on the Box (the reconcile). Revoking
them does not undo what a Workstation with `operate` did on the Box. ADR-0009,
decisions 9 to 12, 15 and 16.

## Box token

The token a Box acts on GitHub with. A Kitchen hands one of two kinds, as its
operator chose at deploy (`app` or `launcher`); `app` is the default.

In **app mode** it is an installation token of the Kitchen's
GitHub App, for the Box's repository, and for the sibling repositories the
repository asks for where the launcher may use them, living an hour. It may write when
the launcher can write to the repository, and only read when the launcher can
only read. The Kitchen asks GitHub that at the Launch and again at every
renewal, so the token follows the launcher's access within an hour. The Box
renews it from the Kitchen with a renewal secret that the Kitchen made at the
Launch and that GitHub does not know. A successful Launch ends the secret
before it, unless a secret was still pending from a Launch that broke off:
then the Launch after it does. Commits on the Box are the launcher's;
pushes and pull requests are the App's, so on GitHub the App is a second
identity beside the launcher.

In **launcher mode** it is the launcher's own GitHub App user token, living
eight hours, which reaches every repository the launcher can reach where the
Kitchen's GitHub App is installed. Pushes and pull requests are the launcher's.
The Kitchen keeps the launcher's **GitHub grant** (that token and its refresh
token) from their newest sign-in, and the Box renews from the Kitchen as in app
mode; the refresh token never leaves the Kitchen. All of a person's Boxes share
the one grant, so a renewal near the end refreshes it once for all of them.
Signing out, a cut-off, and a CLI token that ends unused end the grant, and the
Boxes renew nothing until the launcher signs in again. Only a new Box, or one
that is its launcher's alone already, gets this token: a Box others could reach
keeps the App's token.
_Avoid_: the Box's GitHub grant (the grant is the person's, not the Box's), user
token (say the launcher's token).

## Read-only Box

A Box whose Box token can read its repository and cannot push to it: its
launcher can only read the repository, or, in launcher mode, the Kitchen's
GitHub App is not installed for it. The Launch decides it, tells the Box, and
says so in its log. The Launch also decides its outlet, where a change leaves
instead: the launcher's own fork of the repository (only in launcher mode, only
the repository of the same name in the launcher's account, and only where the
App's installation covers it), a fork the person makes first (the App is on the
launcher's account, the fork is not), or a patch the person applies. The Box's
agent instructions and its first thread say which. The Kitchen creates no fork
and opens no pull request: the agent gives the person GitHub's compare link.
Where installing the Kitchen's GitHub App would let the next Launch's Box push,
the instructions also give the App's install link.
_Avoid_: read-only mode (nobody chooses it), forked Box.

## Outlet

Where a read-only Box gets a change out: `Fork` (push to the launcher's fork and
give the person the link that opens the pull request), `ForkFirst` (ask the
person to fork, hand over a patch until a Launch finds the fork) or `Patch`.
_Avoid_: fallback, exit.

## Sibling repository

A repository of the same owner that a Box's repository names in the
`[github]` table of its `kitchen-setup.toml`, so that its Boxes can clone it.
A name counts only when the launched branch's file and the default branch's
file both list it. The Box token reaches a sibling only where the launcher has
at least the access the token has, asked of GitHub at the Launch and at every
renewal. The Kitchen
keeps the names that were asked for and never an answer about them. A Box that
ever asked for one is its launcher's alone, and only a new Box can begin to ask:
who a Box is for is fixed when the Box is made.
_Avoid_: extra repository, dependency, linked repository.

## Kitchen's GitHub App

The GitHub App of one Kitchen. People sign in through it, and through it the
Kitchen learns when an issue or pull request is closed or merged. The Kitchen
creates it itself the first time an operator opens its setup link. An operator
may give the Kitchen the client of an App registered by hand for sign-in; a
Kitchen with that client and no App of its own launches no Box. Under network
Admission it is public, so any organization or person installs it at its
**install link** (`/apps/<slug>/installations/new`). Each **installation** is
on one account, whose **account type** (organization or personal account,
GitHub's `account.type`) says who accepts a permission there: an owner of the
organization, or the person. On a network Kitchen in app mode a Launch for an owner with no
installation is refused with the install link.
_Avoid_: "the integration", "install URL" for the setup link (the setup link
creates the App; the install link installs it on an account).
