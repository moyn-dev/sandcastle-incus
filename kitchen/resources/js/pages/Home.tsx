import { Link, usePage } from '@inertiajs/react';

import GoForm from '@/components/GoForm';
import JobStateTag from '@/components/JobStateTag';
import AppLayout from '@/layouts/AppLayout';
import type { JobSummary, Target } from '@/types/boxes';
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
}

interface Props {
    version: string;
    org: string | null;
    simulated: boolean;
    /** The signed-in person's Boxes; absent for a guest. */
    boxes?: BoxRow[];
    /** Set when Sandcastle did not answer, so the states are unknown. */
    sandcastle_error?: string | null;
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
                            </tr>
                        ))}
                    </tbody>
                </table>
            )}
        </section>
    );
}

export default function Home({ version, org, simulated, boxes, sandcastle_error }: Props) {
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
