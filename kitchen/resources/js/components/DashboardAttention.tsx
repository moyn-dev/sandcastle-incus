import type { DashboardAttention as Attention, NeedsALookThread } from '@/types/lists';
import Age from './Age';
import BoxIcon, { iconButton } from './BoxIcon';
import TerminalLink from './TerminalLink';
import { compact, turnCost } from './statsFormat';
import { HealthChip, Reason } from './ThreadHealth';
import When from './When';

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

/** Where the person acts on the thread: T3 for one that runs there, else the Box's terminal. */
function Act({ thread }: { thread: NeedsALookThread }) {
    if (!thread.can_reach) return null;
    return (
        <div className="flex items-center gap-1.5">
            {!thread.direct && (
                <a
                    href={`/boxes/${thread.machine}/t3/open`}
                    target="_blank"
                    rel="noopener noreferrer"
                    title={thread.live.health?.state === 'waiting' ? 'Answer in T3' : 'Open in T3'}
                    aria-label={`Open ${thread.machine} in T3`}
                    className={iconButton}
                >
                    <BoxIcon name="open" />
                </a>
            )}
            <TerminalLink machine={thread.machine} />
        </div>
    );
}

const edges: Record<string, string> = { waiting: 'border-l-done', looping: 'border-l-bad', stalled: 'border-l-bad' };

function NeedsALook({ threads }: { threads: NeedsALookThread[] }) {
    return (
        <div>
            <h2 className="mb-2 text-sm font-semibold tracking-wide text-muted uppercase">
                Needs a look ({threads.length})
            </h2>
            {threads.length === 0 ? (
                <p className="rounded-xl border border-dashed border-border p-4 text-center text-sm text-muted">
                    Nothing needs you now.
                </p>
            ) : (
                <ul className="space-y-2.5">
                    {threads.map((thread) => {
                        const { health } = thread.live;
                        const since = health && 'since' in health ? health.since : null;
                        return (
                            <li
                                key={`${thread.box_id}-${thread.key}`}
                                className={`grid items-start gap-x-4 gap-y-1 rounded-xl border border-l-4 border-border bg-card px-4 py-3 sm:grid-cols-[6.5rem_minmax(0,1fr)_auto] ${edges[health?.state ?? ''] ?? ''}`}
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
                                <Act thread={thread} />
                            </li>
                        );
                    })}
                </ul>
            )}
        </div>
    );
}

/**
 * The person's own Boxes at a glance (#462): the tiles, then the threads that need them, waiting first, then looping
 * and stalled, each with why and a link into its Box for whoever may reach it.
 */
export default function DashboardAttention({ attention }: { attention: Attention }) {
    const { summary, needs_a_look: needs, large_context: large } = attention;
    const stuck = summary.looping + summary.stalled;
    return (
        <section aria-label="Attention" className="mb-6 space-y-4">
            <div className="flex flex-wrap gap-3" aria-live="polite">
                <Tile
                    n={summary.waiting}
                    label="waiting for you"
                    tone={summary.waiting ? 'text-orange-700 dark:text-orange-300' : ''}
                />
                <Tile n={stuck} label="looping or stalled" tone={stuck ? 'text-bad' : ''} />
                <Tile n={summary.working - stuck} label="working" />
                <Tile
                    n={turnCost(summary.cost_last_hour_usd)}
                    label={
                        summary.unpriced
                            ? `in the last hour, estimated · ${summary.unpriced} ${summary.unpriced === 1 ? 'thread has' : 'threads have'} no price`
                            : 'in the last hour, estimated'
                    }
                />
                <Tile n={compact(summary.tokens_last_hour)} label="tokens in the last hour" />
                <Tile
                    n={summary.failing_pulls}
                    label="pull requests failing checks"
                    tone={summary.failing_pulls ? 'text-bad' : ''}
                />
            </div>
            <NeedsALook threads={needs} />
            {large.length > 0 && (
                <div>
                    <h2 className="mb-2 text-sm font-semibold tracking-wide text-muted uppercase">Large context</h2>
                    <p className="mb-2 text-xs text-muted">
                        These threads send more than 200k tokens with every turn. A fresh thread would cost less.
                    </p>
                    <ul className="space-y-2.5">
                        {large.map((thread) => (
                            <li
                                key={`${thread.box_id}-${thread.context.session}`}
                                className="grid gap-x-4 gap-y-1 rounded-xl border border-l-4 border-border border-l-orange-300 bg-card px-4 py-3 sm:grid-cols-[minmax(0,1fr)_auto]"
                            >
                                <div className="text-xs text-muted">
                                    <code className="rounded bg-code px-1.5 py-0.5 text-accent">{thread.box_id}</code>{' '}
                                    {thread.machine} · thread <b className="text-fg">{thread.thread_title}</b> ·{' '}
                                    {thread.context.agent} · as of <When at={thread.context.as_of} />
                                </div>
                                <div className="text-sm tabular-nums sm:col-start-1">
                                    context {compact(thread.context.context_tokens)}
                                    {thread.context.turn_cost_usd !== null &&
                                        ` · ${turnCost(thread.context.turn_cost_usd)} a turn, last ${turnCost(thread.context.last_turn_cost_usd)}`}
                                </div>
                                {thread.can_reach && (
                                    <div className="flex items-center gap-1.5 sm:col-start-2 sm:row-span-2 sm:row-start-1">
                                        <a
                                            href={`/boxes/${thread.machine}/t3/open`}
                                            target="_blank"
                                            rel="noopener noreferrer"
                                            title="Open in T3"
                                            aria-label={`Open ${thread.machine} in T3`}
                                            className={iconButton}
                                        >
                                            <BoxIcon name="open" />
                                        </a>
                                    </div>
                                )}
                            </li>
                        ))}
                    </ul>
                </div>
            )}
        </section>
    );
}
