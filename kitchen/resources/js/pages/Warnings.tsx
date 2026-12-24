import { router, usePoll } from '@inertiajs/react';
import { useEffect, useState } from 'react';

import Age from '@/components/Age';
import ThreadReach from '@/components/ThreadReach';
import { compact, turnCost } from '@/components/statsFormat';
import { HealthChip, Reason } from '@/components/ThreadHealth';
import When from '@/components/When';
import AppLayout from '@/layouts/AppLayout';
import type { Warning } from '@/types/lists';

interface Props {
    /** The warnings of the person's own Boxes that are not dismissed. */
    warnings: Warning[];
    /** How many of them are dismissed. */
    dismissed: number;
}

/** Reloads the page's own props every 15 seconds while the tab is visible: its handler reads only what the background cached. */
function useWarningsPoll() {
    const { start, stop } = usePoll(15_000, { only: ['warnings', 'dismissed'] }, { autoStart: false });

    useEffect(() => {
        const follow = () => (document.visibilityState === 'visible' ? start() : stop());
        follow();
        document.addEventListener('visibilitychange', follow);
        return () => {
            document.removeEventListener('visibilitychange', follow);
            stop();
        };
    }, [start, stop]);
}

/** A warning's chip without its details: a stopped Box's thread has no live status to show. */
const chips: Record<Warning['kind'], { word: string; tone: string }> = {
    looping: { word: 'Looping', tone: 'text-bad' },
    stalled: { word: 'Stalled', tone: 'text-bad' },
    failing_pull: { word: 'Checks failing', tone: 'text-bad' },
    large_context: { word: 'Large context', tone: 'text-warn' },
};

const edges: Record<Warning['kind'], string> = {
    looping: 'border-l-bad',
    stalled: 'border-l-bad',
    failing_pull: 'border-l-bad',
    large_context: 'border-l-warn',
};

function Chip({ warning }: { warning: Warning }) {
    if (warning.live) return <HealthChip live={warning.live} />;
    const chip = chips[warning.kind];
    return (
        <span
            className={`inline-flex shrink-0 items-center rounded-full border border-current px-2 text-xs leading-5 font-semibold whitespace-nowrap ${chip.tone}`}
        >
            {chip.word}
        </span>
    );
}

function Why({ warning }: { warning: Warning }) {
    if (warning.live) return <Reason live={warning.live} question={null} />;
    if (warning.context) {
        const { context } = warning;
        return (
            <span className="tabular-nums">
                context {compact(context.context_tokens)}
                {context.turn_cost_usd !== null &&
                    ` · ${turnCost(context.turn_cost_usd)} a turn, last ${turnCost(context.last_turn_cost_usd)}`}
                . A fresh thread would cost less.
            </span>
        );
    }
    if (warning.pull) {
        return (
            <>
                Checks failing on{' '}
                <a href={warning.pull.url} target="_blank" rel="noopener noreferrer">
                    #{warning.pull.number}
                </a>
                .
            </>
        );
    }
    return <span className="text-muted">Details unavailable while the Box does not answer.</span>;
}

/** A thread's trouble lasts since `since`; a pull request's time is its last update, a context's the capture it was read from. */
function Since({ warning, at }: { warning: Warning; at: string }) {
    if (warning.kind === 'failing_pull')
        return (
            <>
                updated <When at={at} />
            </>
        );
    if (warning.kind === 'large_context')
        return (
            <>
                as of <When at={at} />
            </>
        );
    return (
        <>
            for <Age at={at} />
        </>
    );
}

function Item({ warning, dismiss }: { warning: Warning; dismiss: (id: number) => void }) {
    const title = warning.pull
        ? warning.pull.title
        : warning.thread_title || (warning.kind === 'failing_pull' ? 'A pull request' : 'Untitled session');
    const agent = warning.agent ?? warning.context?.agent ?? null;
    return (
        <li
            className={`grid items-start gap-x-4 gap-y-1 rounded-xl border border-l-4 border-border bg-card px-4 py-3 sm:grid-cols-[7.5rem_minmax(0,1fr)_auto] ${edges[warning.kind]}`}
        >
            <div>
                <Chip warning={warning} />
            </div>
            <div className="min-w-0">
                <div className="wrap-anywhere">
                    {warning.pull ? (
                        <a href={warning.pull.url} target="_blank" rel="noopener noreferrer" className="font-bold">
                            {title}
                        </a>
                    ) : (
                        <b>{title}</b>
                    )}{' '}
                    <span className="text-xs text-muted">
                        {warning.box_id && (
                            <>
                                <code className="rounded bg-code px-1.5 py-0.5 text-accent">{warning.box_id}</code>{' '}
                            </>
                        )}
                        {warning.machine}
                        {agent && ` · ${agent}`}
                        {warning.direct && ' · direct'}
                        {warning.since && (
                            <>
                                {' '}
                                · <Since warning={warning} at={warning.since} />
                            </>
                        )}
                    </span>
                </div>
                <div className="text-sm wrap-anywhere">
                    <Why warning={warning} />
                </div>
            </div>
            <div className="flex items-center gap-1.5">
                {warning.machine && (
                    <ThreadReach machine={warning.machine} direct={warning.direct} canReach={warning.can_reach} />
                )}
                <button
                    type="button"
                    className="px-2.5 py-1 text-sm"
                    aria-label={`Dismiss: ${title}`}
                    onClick={() => dismiss(warning.id)}
                >
                    Dismiss
                </button>
            </div>
        </li>
    );
}

/** What a dismissal takes off the list: one warning, or every one the person's count counts now, as the Kitchen decides. */
type Dismissal = number | 'all';

/**
 * Dismissing takes the warnings off the list at once (#567). A dismissal that fails puts them back, with a line that
 * says so; one that was cancelled puts them back without a line, and the next answer of the page shows where they stand.
 */
function useDismissals(warnings: Warning[]) {
    const [hidden, setHidden] = useState<Dismissal[]>([]);
    const [error, setError] = useState<string | null>(null);
    const restore = (dismissal: Dismissal) => setHidden((all) => all.filter((entry) => entry !== dismissal));
    const fail = (dismissal: Dismissal, message: string) => {
        restore(dismissal);
        setError(message);
    };
    const dismiss = (dismissal: Dismissal) => {
        setError(null);
        setHidden((all) => [...all, dismissal]);
        router.post('/warnings/dismissals', dismissal === 'all' ? { all: true } : { warning: dismissal }, {
            preserveScroll: true,
            // The page that comes back lists them no more.
            onSuccess: () => restore(dismissal),
            onCancel: () => restore(dismissal),
            onError: () => fail(dismissal, 'The Kitchen did not dismiss the warning.'),
            onHttpException: () => {
                fail(dismissal, 'The Kitchen did not dismiss the warning. Reload the page and try again.');
                return false;
            },
            onNetworkError: () => {
                fail(dismissal, 'The warning was not dismissed: the Kitchen did not answer.');
                return false;
            },
        });
    };
    const shown = hidden.includes('all') ? [] : warnings.filter((warning) => !hidden.includes(warning.id));

    return { shown, dismiss, error };
}

/**
 * The warnings of the person's own Boxes (#551), like an inbox: looping and stalled threads, failing pull requests and
 * large contexts. A dismissed warning stays away until its condition clears and comes back.
 */
export default function Warnings({ warnings: all, dismissed }: Props) {
    useWarningsPoll();
    const { shown: warnings, dismiss, error } = useDismissals(all);

    return (
        <AppLayout wide>
            <div className="mb-4 flex flex-wrap items-center justify-between gap-3">
                <h1 className="mb-0">Warnings</h1>
                <div className="flex flex-wrap items-center gap-3 text-sm">
                    {dismissed > 0 && (
                        <span className="text-muted">
                            {dismissed} dismissed ·{' '}
                            <button
                                type="button"
                                className="px-2 py-0.5 text-sm"
                                onClick={() => router.delete('/warnings/dismissals', { preserveScroll: true })}
                            >
                                Show them again
                            </button>
                        </span>
                    )}
                    {warnings.length > 0 && (
                        <button type="button" className="px-2.5 py-1 text-sm" onClick={() => dismiss('all')}>
                            Dismiss all
                        </button>
                    )}
                </div>
            </div>
            {error && (
                <p role="alert" className="mb-3 text-sm text-bad">
                    {error}
                </p>
            )}
            <section aria-live="polite" aria-label="Warnings">
                {warnings.length === 0 ? (
                    <p className="rounded-xl border border-dashed border-border p-7 text-center text-muted">
                        No warnings.
                    </p>
                ) : (
                    <ul className="space-y-2.5">
                        {warnings.map((warning) => (
                            <Item key={warning.id} warning={warning} dismiss={dismiss} />
                        ))}
                    </ul>
                )}
            </section>
        </AppLayout>
    );
}
