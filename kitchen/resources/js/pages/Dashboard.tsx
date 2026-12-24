import { router } from '@inertiajs/react';
import { useMemo } from 'react';

import Age from '@/components/Age';
import BoxList from '@/components/BoxList';
import DashboardAttention from '@/components/DashboardAttention';
import DeletedArchives from '@/components/DeletedArchives';
import { othersExpired, runningJobs } from '@/hooks/dashboardState';
import useDashboardStream, { useStatesFollowUp } from '@/hooks/useDashboardStream';
import useNow from '@/hooks/useNow';
import AppLayout from '@/layouts/AppLayout';
import type { ArchiveSummary, ListPage } from '@/types/boxes';
import type { CardData, Frame, View } from '@/types/dashboard';
import type { DashboardAttention as Attention, ListedBox } from '@/types/lists';
import type { SharedProps } from '@/types/shared';

/** The page's frame (#567): every card complete, so nothing is asked per card. */
interface Props extends SharedProps {
    view: View;
    protocol: number;
    /** The Kitchen that served the page: one that answers with another reloads it. */
    version: string;
    /** The Kitchen's clock, which the T3 reads are aged from. */
    now: string;
    /** When the Kitchen decided what the page may show: this request. */
    authorized_at: string;
    /** How many Boxes each view holds; `others` and `deleted` are `null` without a GitHub token. */
    counts: Record<View, number | null>;
    /** When others' Boxes and archives were counted; `null` while their counts are the rows shown or not known. */
    counts_as_of: string | null;
    /** The person's own unfinished jobs, of `running_jobs`. */
    own_running_jobs: number;
    boxes: CardData[];
    /** The Deleted view: the deleted Boxes whose archives the person may read. */
    archives: ArchiveSummary[];
    /** Set when Sandcastle did not answer, so the states are unknown or old. */
    sandcastle_error: string | null;
    /** When Sandcastle gave the states; `null` before it ever did. */
    states_as_of: string | null;
    /** Set while the Kitchen asks Sandcastle for the states behind the page. */
    states_refreshing: boolean;
    github_error: string | null;
    /** Whether herdr links are on. */
    herdr: boolean;
    /** The person's own Boxes at a glance; `null` on the Deleted view. */
    attention: Attention | null;
}

function frameOf(props: Props): Frame {
    return {
        protocol: props.protocol,
        version: props.version,
        now: props.now,
        authorized_at: props.authorized_at,
        order: props.boxes.map((box) => box.machine),
        cards: props.boxes,
        panels: {
            counts: props.counts,
            counts_as_of: props.counts_as_of,
            running_jobs: props.running_jobs ?? null,
            own_running_jobs: props.own_running_jobs,
            attention: props.attention,
            warnings: props.warnings_count ?? null,
            archives: props.archives,
            banners: {
                sandcastle_error: props.sandcastle_error,
                states_as_of: props.states_as_of,
                github_error: props.github_error,
            },
        },
    };
}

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

export default function Dashboard(props: Props) {
    const { view, herdr } = props;
    const frame = useMemo(() => frameOf(props), [props]);
    const live = useDashboardStream(view, frame);
    useStatesFollowUp(view, props.states_refreshing);
    const boxes = useMemo(() => live.order.map((machine) => live.cards[machine]), [live]);
    const { panels } = live;
    const { counts, counts_as_of, attention, banners, archives } = panels;
    const now = useNow();
    const current = VIEWS.find((entry) => entry.view === view) ?? VIEWS[0];
    // Stored counts of others' Boxes age in a tab left open: past five minutes they are not shown, nor is others' share
    // of the running jobs.
    const expired = othersExpired(live, now);
    const count = (entry: View) => (expired && (entry === 'others' || entry === 'deleted') ? null : counts[entry]);
    const from: ListPage = view === 'active' ? '/' : `/?view=${view}`;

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
        <AppLayout wide warnings={panels.warnings} running={runningJobs(live, now)}>
            {view !== 'deleted' && attention && <DashboardAttention attention={attention} />}
            <BoxList
                boxes={view === 'deleted' ? [] : boxes}
                from={from}
                expired={live.expired}
                heading={
                    <div className="flex w-full flex-wrap items-center justify-between gap-3">
                        <h1 className="mb-0">My Boxes</h1>
                        {filter}
                    </div>
                }
            >
                {live.reloadPrompt && (
                    <p role="alert">
                        The live view stopped.{' '}
                        <button type="button" onClick={() => window.location.reload()}>
                            Reload
                        </button>
                    </p>
                )}
                {banners.sandcastle_error && <p role="alert">{banners.sandcastle_error}</p>}
                {banners.states_as_of && view !== 'deleted' && <StatesAge at={banners.states_as_of} />}
                {banners.github_error && <p role="alert">{banners.github_error}</p>}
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
