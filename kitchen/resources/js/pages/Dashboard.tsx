import { router, usePoll } from '@inertiajs/react';
import { useEffect } from 'react';

import Age from '@/components/Age';
import { unfinished } from '@/components/BoxJobState';
import BoxList from '@/components/BoxList';
import DashboardAttention from '@/components/DashboardAttention';
import DeletedArchives from '@/components/DeletedArchives';
import useNow from '@/hooks/useNow';
import usePollWhile from '@/hooks/usePollWhile';
import AppLayout from '@/layouts/AppLayout';
import type { ArchiveSummary, ListPage } from '@/types/boxes';
import type { DashboardAttention as Attention, ListedBox } from '@/types/lists';

type View = 'active' | 'mine' | 'others' | 'deleted';

interface Props {
    view: View;
    /** How many Boxes each view holds; `others` and `deleted` are `null` without a GitHub token. */
    counts: Record<View, number | null>;
    /** When others' Boxes and archives were counted; `null` while their counts are the rows shown or not known. */
    counts_as_of: string | null;
    boxes: ListedBox[];
    /** The Deleted view: the deleted Boxes whose archives the person may read. */
    archives: ArchiveSummary[];
    /** Set when Sandcastle did not answer, so the states are unknown or old. */
    sandcastle_error: string | null;
    /** When Sandcastle gave the states; `null` before it ever did. */
    states_as_of: string | null;
    /** The Kitchen asks Sandcastle for the states behind the page. */
    states_refreshing: boolean;
    github_error: string | null;
    /** Whether herdr links are on. */
    herdr: boolean;
    /** The person's own Boxes at a glance, reloaded alone every 15 seconds. */
    attention: Attention;
}

/** Reloads `attention` and the counts every 15 seconds while the tab is visible and `on` holds, so an idle tab's counts still age. */
function useAttentionPoll(on: boolean) {
    const { start, stop } = usePoll(15_000, { only: ['attention', 'counts', 'counts_as_of'] }, { autoStart: false });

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

/** The props of the Box list, which a poll reloads. */
const LIST = [
    'boxes',
    'counts',
    'counts_as_of',
    'archives',
    'sandcastle_error',
    'states_as_of',
    'states_refreshing',
    'github_error',
    'running_jobs',
    'status',
];

/** States older than this have their age shown: `box_list::STATES_OLD_SECONDS` on the Kitchen. */
const STATES_OLD_MS = 45_000;

/** The age of the Box states once they are old, by the page's clock, so a list that is not reloaded still ages. */
function StatesAge({ at }: { at: string }) {
    const now = useNow();
    if (now - new Date(at).getTime() < STATES_OLD_MS) return null;

    return (
        <p className="text-sm text-muted">
            Box states as of <Age at={at} /> ago
        </p>
    );
}

/** Counts older than this have their age shown: they are counted again behind the page after 30 seconds. */
const COUNTS_OLD_MS = 60_000;
/** Counts older than this are not shown: `others_counts::USABLE_SECONDS` on the Kitchen. */
const COUNTS_USABLE_MS = 5 * 60_000;

/** The age of the counts of others' Boxes once they are old, by the page's clock. */
function CountsAge({ at }: { at: string }) {
    const now = useNow();
    if (now - new Date(at).getTime() < COUNTS_OLD_MS) return null;

    return (
        <span className="text-xs text-muted">
            others counted <Age at={at} /> ago
        </span>
    );
}

/** The props a follow-up reloads: the rows, their states and the counts, read from the Kitchen's cache alone. */
const STATES = ['boxes', 'counts', 'counts_as_of', 'sandcastle_error', 'states_as_of', 'states_refreshing'];
/** How often the page reloads its rows while the Kitchen asks Sandcastle for the states behind it: for 36 seconds, past `sc ls`'s 30-second timeout. */
const FOLLOW_UPS = 12;

/** While the Kitchen asks Sandcastle for the states behind the page, reloads the rows every three seconds, twelve times at most. */
function useStatesFollowUp(refreshing: boolean) {
    useEffect(() => {
        if (!refreshing) return;
        let left = FOLLOW_UPS;
        let timer: number | undefined;
        const follow = () => {
            timer = window.setTimeout(
                () =>
                    router.reload({
                        only: STATES,
                        onSuccess: (page) => {
                            left -= 1;
                            if (page.props.states_refreshing && left > 0) follow();
                        },
                    }),
                3000,
            );
        };
        follow();
        return () => window.clearTimeout(timer);
    }, [refreshing]);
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
    counts_as_of,
    boxes,
    archives,
    sandcastle_error,
    states_as_of,
    states_refreshing,
    github_error,
    herdr,
    attention,
}: Props) {
    const now = useNow();
    const current = VIEWS.find((entry) => entry.view === view) ?? VIEWS[0];
    // Stored counts of others' Boxes age in a tab left open: past five minutes they are not shown.
    const expired = !!counts_as_of && now - new Date(counts_as_of).getTime() >= COUNTS_USABLE_MS;
    const count = (entry: View) => (expired && (entry === 'others' || entry === 'deleted') ? null : counts[entry]);
    const from: ListPage = view === 'active' ? '/' : `/?view=${view}`;
    usePollWhile(
        boxes.some((box) => unfinished(box.job)),
        LIST,
    );
    useStatesFollowUp(states_refreshing);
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
                        {count(entry.view) === null ? '' : ` (${count(entry.view)})`}
                    </option>
                ))}
            </select>
            {counts_as_of && !expired && <CountsAge at={counts_as_of} />}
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
                {states_as_of && view !== 'deleted' && <StatesAge at={states_as_of} />}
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
