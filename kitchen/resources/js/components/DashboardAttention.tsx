import type { DashboardAttention as Attention, WaitingThread } from '@/types/lists';
import Age from './Age';
import ThreadReach from './ThreadReach';
import { compact, turnCost } from './statsFormat';
import { HealthChip, Reason } from './ThreadHealth';

function Tile({ n, label, tone = '' }: { n: number | string; label: string; tone?: string }) {
    return (
        <div
            className={`min-w-36 rounded-xl border bg-card px-4 py-3 ${tone ? 'border-orange-500/60' : 'border-border'}`}
        >
            <div className={`text-2xl font-bold tabular-nums ${tone}`}>{n}</div>
            <div className="text-xs text-muted">{label}</div>
        </div>
    );
}

function Waiting({ threads }: { threads: WaitingThread[] }) {
    return (
        <div>
            <h2 className="mb-2 text-sm font-semibold tracking-wide text-muted uppercase">
                Waiting for you ({threads.length})
            </h2>
            {threads.length === 0 ? (
                <p className="rounded-xl border border-dashed border-border p-4 text-center text-sm text-muted">
                    No thread waits for you.
                </p>
            ) : (
                <ul className="space-y-2.5">
                    {threads.map((thread) => {
                        const { health } = thread.live;
                        const since = health && 'since' in health ? health.since : null;
                        return (
                            <li
                                key={`${thread.box_id}-${thread.key}`}
                                className="grid items-start gap-x-4 gap-y-1 rounded-xl border border-l-4 border-border border-l-done bg-card px-4 py-3 sm:grid-cols-[6.5rem_minmax(0,1fr)_auto]"
                            >
                                <div>
                                    <HealthChip live={thread.live} />
                                </div>
                                <div className="min-w-0">
                                    <div className="wrap-anywhere">
                                        <b>{thread.thread_title || 'Untitled session'}</b>{' '}
                                        <span className="text-xs text-muted">
                                            <code className="rounded bg-code px-1.5 py-0.5 text-accent">
                                                {thread.box_id}
                                            </code>{' '}
                                            {thread.machine}
                                            {thread.agent && ` · ${thread.agent}`}
                                            {thread.direct && ' · direct'}
                                            {since && (
                                                <>
                                                    {' '}
                                                    · for <Age at={since} />
                                                </>
                                            )}
                                        </span>
                                    </div>
                                    <div className="text-sm wrap-anywhere">
                                        <Reason live={thread.live} question={thread.question} />
                                    </div>
                                </div>
                                <ThreadReach
                                    machine={thread.machine}
                                    direct={thread.direct}
                                    canReach={thread.can_reach}
                                    title="Answer in T3"
                                />
                            </li>
                        );
                    })}
                </ul>
            )}
        </div>
    );
}

/**
 * The person's own Boxes at a glance (#462): the tiles, then the threads waiting for them, each with its question and a
 * link into its Box for whoever may reach it. Looping and stalled threads, large contexts and failing pull requests are
 * on the Warnings page (#551).
 */
export default function DashboardAttention({ attention }: { attention: Attention }) {
    const { summary, waiting } = attention;
    return (
        <section aria-label="Attention" className="mb-6 space-y-4">
            <div className="flex flex-wrap gap-3" aria-live="polite">
                <Tile
                    n={summary.waiting}
                    label="waiting for you"
                    tone={summary.waiting ? 'text-orange-700 dark:text-orange-300' : ''}
                />
                <Tile n={summary.working} label="working" />
                <Tile
                    n={turnCost(summary.cost_last_hour_usd)}
                    label={
                        summary.unpriced
                            ? `in the last hour, estimated · ${summary.unpriced} ${summary.unpriced === 1 ? 'thread has' : 'threads have'} no price`
                            : 'in the last hour, estimated'
                    }
                />
                <Tile n={compact(summary.tokens_last_hour)} label="tokens in the last hour" />
            </div>
            <Waiting threads={waiting} />
        </section>
    );
}
