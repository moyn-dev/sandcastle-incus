import { Link, usePage } from '@inertiajs/react';

import BoxButtons from '@/components/BoxButtons';
import BoxJobState, { unfinished } from '@/components/BoxJobState';
import DeletedArchives from '@/components/DeletedArchives';
import GoForm from '@/components/GoForm';
import SessionsLink from '@/components/SessionsLink';
import TerminalLink from '@/components/TerminalLink';
import usePollWhile from '@/hooks/usePollWhile';
import AppLayout from '@/layouts/AppLayout';
import type { ArchiveSummary, JobSummary, MachineState, Target, Work } from '@/types/boxes';
import type { SharedProps } from '@/types/shared';

interface BoxRow {
    machine: string;
    target: Target;
    title: string | null;
    /** Whether the issue or pull request is open, as GitHub's last webhook said. */
    target_state: 'open' | 'closed' | 'merged' | null;
    state: MachineState;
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
                                    {box.target_state && box.target_state !== 'open' && (
                                        <div className="text-sm text-muted">{box.target_state} on GitHub</div>
                                    )}
                                </td>
                                <td>
                                    <BoxJobState box={box} />
                                    {box.state === 'running' && <TerminalLink machine={box.machine} />}
                                    {box.state === 'running' && <SessionsLink machine={box.machine} />}
                                </td>
                                <td>
                                    {box.last_launch ?? 'none'} (<Link href={`/boxes/${box.machine}/log`}>log</Link>)
                                </td>
                                <td>
                                    <BoxButtons box={box} from="/" />
                                </td>
                            </tr>
                        ))}
                    </tbody>
                </table>
            )}
        </section>
    );
}

export default function Home({ version, org, simulated, boxes, sandcastle_error, deleted }: Props) {
    const { user } = usePage<SharedProps>().props;
    usePollWhile(
        (boxes ?? []).some((box) => unfinished(box.job)),
        ['boxes', 'deleted', 'sandcastle_error', 'running_jobs', 'status'],
    );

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
                    <DeletedArchives archives={deleted ?? []} />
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
