import { Link, router, usePage } from '@inertiajs/react';

import GoForm from '@/components/GoForm';
import JobStateTag from '@/components/JobStateTag';
import AppLayout from '@/layouts/AppLayout';
import type { ArchiveSummary, JobSummary, Target, Work } from '@/types/boxes';
import type { SharedProps } from '@/types/shared';

interface BoxRow {
    machine: string;
    target: Target;
    title: string | null;
    /** What Sandcastle says: `running`, `stopped`, `absent` when it lists no such Machine, or `unknown`. */
    state: 'running' | 'stopped' | 'absent' | 'unknown';
    launched_at: string;
    last_launch: 'done' | 'failed' | null;
    /** The newest job of the Box. */
    job: JobSummary | null;
    /** What the last stop through the Kitchen found. */
    work: Work | null;
}

interface Props {
    version: string;
    org: string | null;
    simulated: boolean;
    /** The signed-in person's Boxes; absent for a guest. */
    boxes?: BoxRow[];
    /** Set when Sandcastle did not answer, so the states are unknown. */
    sandcastle_error?: string | null;
    /** The deleted Boxes whose archives the person may read; absent for a guest. */
    deleted?: ArchiveSummary[];
}

const STATE_WORDS: Record<BoxRow['state'], string> = {
    running: 'running',
    stopped: 'stopped',
    absent: 'not on Sandcastle',
    unknown: 'unknown',
};

/** Opens the Box's terminal in a window named for the Box. A second click goes back to that
 * window without reloading it, which would start a new shell. */
function TerminalLink({ machine }: { machine: string }) {
    const name = `${machine}-terminal`;

    return (
        <a
            href={`/boxes/${machine}/terminal`}
            target={name}
            className="ml-2 text-sm"
            onClick={(event) => {
                try {
                    const opened = window.open('', name);
                    if (!opened) {
                        return;
                    }
                    if (opened.location.href === 'about:blank') {
                        opened.location.href = event.currentTarget.href;
                    }
                    opened.focus();
                    event.preventDefault();
                } catch {
                    // A window the page may not touch: the link itself opens the terminal.
                }
            }}
        >
            Terminal
        </a>
    );
}

function Boxes({ boxes, error, org }: { boxes: BoxRow[]; error: string | null; org: string | null }) {
    return (
        <section>
            <h2>Your Boxes</h2>
            {error && <p role="alert">{error}</p>}
            {boxes.length === 0 ? (
                <p className="text-muted">
                    You have no Box yet. Paste a GitHub URL above, or open{' '}
                    <code>/{org ?? '<org>'}/&lt;repo&gt;/issues/&lt;n&gt;</code> here.
                </p>
            ) : (
                <table>
                    <thead>
                        <tr>
                            <th>Box</th>
                            <th>For</th>
                            <th>State</th>
                            <th>Last launch</th>
                            <th />
                        </tr>
                    </thead>
                    <tbody>
                        {boxes.map((box) => (
                            <tr key={box.machine}>
                                <td>
                                    <code>{box.machine}</code>
                                </td>
                                <td>
                                    <Link href={box.target.path}>{box.target.label}</Link>
                                    {box.title && <div className="text-sm text-muted">{box.title}</div>}
                                </td>
                                <td>
                                    {STATE_WORDS[box.state]}
                                    {box.state === 'running' && <TerminalLink machine={box.machine} />}
                                </td>
                                <td>
                                    {box.job ? (
                                        <Link href={`/jobs/${box.job.id}`}>
                                            {box.job.kind} <JobStateTag state={box.job.state} />
                                        </Link>
                                    ) : (
                                        (box.last_launch ?? 'none')
                                    )}
                                </td>
                                <td>
                                    <BoxActions box={box} />
                                </td>
                            </tr>
                        ))}
                    </tbody>
                </table>
            )}
        </section>
    );
}

const WORK_WORDS: Record<Work, string> = {
    clean: 'work all pushed',
    not_pushed: 'work not pushed',
};

function BoxActions({ box }: { box: BoxRow }) {
    const busy = box.job !== null && (box.job.state === 'queued' || box.job.state === 'running');

    return (
        <div className="flex flex-wrap items-center gap-2">
            {box.state === 'running' && (
                <button type="button" disabled={busy} onClick={() => router.post(`/boxes/${box.machine}/stop`)}>
                    Stop
                </button>
            )}
            <button
                type="button"
                disabled={busy}
                onClick={() => {
                    if (
                        window.confirm(
                            `Delete ${box.machine}? Its agent sessions are archived first. Commits that are not pushed are lost.`,
                        )
                    ) {
                        router.delete(`/boxes/${box.machine}`);
                    }
                }}
            >
                Delete
            </button>
            {box.work && <span className="text-sm text-muted">{WORK_WORDS[box.work]}</span>}
        </div>
    );
}

function size(bytes: number): string {
    if (bytes < 1024 * 1024) {
        return `${Math.max(1, Math.round(bytes / 1024))} KB`;
    }
    return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
}

function Deleted({ archives }: { archives: ArchiveSummary[] }) {
    return (
        <section>
            <h2>Deleted Boxes</h2>
            {archives.length === 0 ? (
                <p className="text-muted">No deleted Box has an archive you can read.</p>
            ) : (
                <>
                    <table>
                        <thead>
                            <tr>
                                <th>Box</th>
                                <th>For</th>
                                <th>Launcher</th>
                                <th>Deleted</th>
                                <th>Archive</th>
                            </tr>
                        </thead>
                        <tbody>
                            {archives.map((archive) => (
                                <tr key={archive.id}>
                                    <td>
                                        <code>{archive.machine}</code>
                                    </td>
                                    <td>
                                        <a href={archive.target.github_url}>{archive.target.label}</a>
                                        {archive.title && <div className="text-sm text-muted">{archive.title}</div>}
                                    </td>
                                    <td>{archive.login}</td>
                                    <td>{archive.deleted_at}</td>
                                    <td>
                                        <Link href={`/archives/${archive.id}`}>Sessions</Link> &middot;{' '}
                                        <a href={`/archives/${archive.id}/download`} download>
                                            Download
                                        </a>{' '}
                                        <span className="text-sm text-muted">{size(archive.bytes)}</span>
                                    </td>
                                </tr>
                            ))}
                        </tbody>
                    </table>
                    <p className="text-sm text-muted">
                        The agent sessions of a Box, archived when it was deleted: Claude Code&rsquo;s{' '}
                        <code>~/.claude/projects</code>, Codex&rsquo;s <code>~/.codex/sessions</code> and T3&rsquo;s
                        database, as a <code>.tar.zst</code>. Kept for {archives[0].keep_days} days.
                    </p>
                </>
            )}
        </section>
    );
}

export default function Home({ version, org, simulated, boxes, sandcastle_error, deleted }: Props) {
    const { user } = usePage<SharedProps>().props;

    return (
        <AppLayout>
            <h1>Kitchen</h1>
            <p>The Kitchen launches a Box for a GitHub repository, issue or pull request, and gives you a way in.</p>
            {user ? (
                <>
                    <p>
                        Signed in as <strong>{user.login}</strong>.
                    </p>
                    <section>
                        <h2>Launch a Box</h2>
                        <p className="text-muted">
                            Paste the GitHub URL of a repository, an issue or a pull request, or a reference such as{' '}
                            <code>owner/repo#12</code>.
                        </p>
                        <GoForm />
                    </section>
                    <Boxes boxes={boxes ?? []} error={sandcastle_error ?? null} org={org} />
                    <Deleted archives={deleted ?? []} />
                </>
            ) : simulated ? (
                <p>
                    This Kitchen simulates GitHub. Sign in by posting the simulate token and a login to{' '}
                    <code>/auth/simulate</code>.
                </p>
            ) : (
                <>
                    <p className="text-muted">
                        {org
                            ? `For members of ${org} on GitHub.`
                            : 'For members of the Launch Project’s GitHub organization.'}
                    </p>
                    <p>
                        <a
                            href="/auth/github/redirect"
                            className="inline-block rounded-lg bg-accent px-4 py-2 font-semibold text-accent-fg no-underline"
                        >
                            Sign in with GitHub
                        </a>
                    </p>
                </>
            )}
            <p className="text-sm text-muted">
                Version <code>{version}</code>
            </p>
        </AppLayout>
    );
}
