import { router, usePoll } from '@inertiajs/react';
import { useEffect } from 'react';

import { unfinished } from '@/components/BoxJobState';
import BoxList from '@/components/BoxList';
import DashboardAttention from '@/components/DashboardAttention';
import DeletedArchives from '@/components/DeletedArchives';
import usePollWhile from '@/hooks/usePollWhile';
import AppLayout from '@/layouts/AppLayout';
import type { ArchiveSummary, ListPage } from '@/types/boxes';
import type { DashboardAttention as Attention, ListedBox } from '@/types/lists';

type View = 'active' | 'mine' | 'others' | 'deleted';

interface Props {
    view: View;
    /** How many Boxes each view holds; `others` and `deleted` are `null` without a GitHub token. */
    counts: Record<View, number | null>;
    boxes: ListedBox[];
    /** The Deleted view: the deleted Boxes whose archives the person may read. */
    archives: ArchiveSummary[];
    /** Set when Sandcastle did not answer, so the states are unknown. */
    sandcastle_error: string | null;
    github_error: string | null;
    /** Whether herdr links are on. */
    herdr: boolean;
    /** The person's own Boxes at a glance, reloaded alone every 15 seconds. */
    attention: Attention;
}

/** Reloads `attention` alone every 15 seconds while the tab is visible and `on` holds. */
function useAttentionPoll(on: boolean) {
    const { start, stop } = usePoll(15_000, { only: ['attention'] }, { autoStart: false });

    useEffect(() => {
        const follow = () => (on && document.visibilityState === 'visible' ? start() : stop());
        follow();
        document.addEventListener('visibilitychange', follow);
        return () => {
            document.removeEventListener('visibilitychange', follow);
            stop();
        };
    }, [on, start, stop]);
}

const VIEWS: { view: View; label: string; empty: string }[] = [
    {
        view: 'active',
        label: 'My active Boxes',
        empty: 'No active Box. Type a GitHub URL or owner/repo#12 in the launch field and press Enter.',
    },
    { view: 'mine', label: 'All my Boxes', empty: 'You have no Box yet.' },
    { view: 'others', label: 'Others’ Boxes', empty: 'Nobody else has a Box in a repository you can read.' },
    { view: 'deleted', label: 'Deleted', empty: 'No deleted Boxes.' },
];

/** The Sandcastle Path of the tenant the listed Boxes live in: the first two labels of a Box's path. */
function tenantPath(boxes: ListedBox[]): string | null {
    const labels =
        boxes
            .find((box) => box.path)
            ?.path.split('/')
            .filter(Boolean) ?? [];
    return labels.length >= 2 ? `/${labels[0]}/${labels[1]}` : null;
}

export default function Dashboard({
    view,
    counts,
    boxes,
    archives,
    sandcastle_error,
    github_error,
    herdr,
    attention,
}: Props) {
    const current = VIEWS.find((entry) => entry.view === view) ?? VIEWS[0];
    const from: ListPage = view === 'active' ? '/' : `/?view=${view}`;
    usePollWhile(
        boxes.some((box) => unfinished(box.job)),
        ['boxes', 'counts', 'archives', 'sandcastle_error', 'github_error', 'running_jobs', 'status'],
    );
    useAttentionPoll(view !== 'deleted');

    const filter = (
        <div className="flex flex-wrap items-center gap-3">
            <label htmlFor="view" className="sr-only">
                Which Boxes
            </label>
            <select
                id="view"
                value={view}
                onChange={(event) =>
                    router.get('/', event.target.value === 'active' ? {} : { view: event.target.value })
                }
                className="mt-0 inline-block w-auto rounded-lg border border-border bg-card px-3 py-1.5 text-sm"
            >
                {VIEWS.map((entry) => (
                    <option key={entry.view} value={entry.view}>
                        {entry.label}
                        {counts[entry.view] === null ? '' : ` (${counts[entry.view]})`}
                    </option>
                ))}
            </select>
        </div>
    );

    return (
        <AppLayout wide>
            {view !== 'deleted' && <DashboardAttention attention={attention} />}
            <BoxList
                boxes={view === 'deleted' ? [] : boxes}
                from={from}
                heading={
                    <div className="flex w-full flex-wrap items-center justify-between gap-3">
                        <h1 className="mb-0">My Boxes</h1>
                        {filter}
                    </div>
                }
            >
                {sandcastle_error && <p role="alert">{sandcastle_error}</p>}
                {github_error && <p role="alert">{github_error}</p>}
                {view === 'deleted' ? (
                    <DeletedArchives archives={archives} />
                ) : boxes.length === 0 ? (
                    <p className="rounded-xl border border-dashed border-border p-7 text-center text-muted">
                        {current.empty}
                    </p>
                ) : null}
            </BoxList>
            {view !== 'deleted' && (
                <footer className="mt-6 space-y-1 text-sm text-muted">
                    <p>
                        These buttons need a small handler on your computer (Linux or macOS). Download it and install it
                        once:
                    </p>
                    <ul className="list-disc pl-5">
                        <li>
                            &ldquo;Open in your terminal&rdquo;: <a href="/sc-connect">sc-connect</a>, then{' '}
                            <code>bash sc-connect install</code>. The button also copies the command.
                        </li>
                        {herdr && (
                            <li>
                                &ldquo;Add to herdr&rdquo;: <a href="/herdr-add">herdr-add</a>, then{' '}
                                <code>bash herdr-add install</code>.
                            </li>
                        )}
                    </ul>
                    <p>
                        They reach a Box with <code>sc connect</code>, so <code>sc</code> on your computer must know the
                        Boxes&rsquo; tenant. Run <code>sc cd {tenantPath(boxes) ?? '<the tenant’s path>'}</code> once.
                    </p>
                </footer>
            )}
        </AppLayout>
    );
}
