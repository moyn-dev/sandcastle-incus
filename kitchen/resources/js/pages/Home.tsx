import { usePage } from '@inertiajs/react';

import { unfinished } from '@/components/BoxJobState';
import BoxList from '@/components/BoxList';
import DeletedArchives from '@/components/DeletedArchives';
import GoForm from '@/components/GoForm';
import usePollWhile from '@/hooks/usePollWhile';
import AppLayout from '@/layouts/AppLayout';
import type { ArchiveSummary, JobSummary, Target, Work } from '@/types/boxes';
import type { ListedBox } from '@/types/lists';
import type { SharedProps } from '@/types/shared';

interface BoxRow {
    id: string;
    machine: string;
    target: Target;
    title: string | null;
    /** Whether the issue or pull request is open, as GitHub's last webhook said. */
    target_state: 'open' | 'closed' | 'merged' | null;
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

export default function Home({ version, org, simulated, boxes, sandcastle_error, deleted }: Props) {
    const { user } = usePage<SharedProps>().props;
    usePollWhile(
        (boxes ?? []).some((box) => unfinished(box.job)),
        ['boxes', 'deleted', 'sandcastle_error', 'running_jobs', 'status'],
    );

    return (
        <AppLayout wide={!!user}>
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
                        <GoForm from="/" />
                    </section>
                    <BoxList
                        from="/"
                        heading={<h2>Your Boxes</h2>}
                        boxes={(boxes ?? []).map((box): ListedBox => ({
                            ...box,
                            reach: true,
                            mine: true,
                            path: '',
                            launcher: null,
                            issue_state: box.target_state,
                            launch_job: box.job?.kind === 'launch' ? box.job.id : null,
                            paired_at: null,
                            herdr_link: null,
                        }))}
                    >
                        {sandcastle_error && <p role="alert">{sandcastle_error}</p>}
                        {!boxes?.length && (
                            <p className="text-muted">
                                You have no Box yet. Paste a GitHub URL above, or open{' '}
                                <code>/{org ?? '<org>'}/&lt;repo&gt;/issues/&lt;n&gt;</code> here.
                            </p>
                        )}
                    </BoxList>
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
