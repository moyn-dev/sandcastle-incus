import type { DashboardAttention as Attention } from '@/types/lists';
import BoxIcon, { iconButton } from './BoxIcon';
import TerminalLink from './TerminalLink';
import { turnCost } from './statsFormat';
import When from './When';

/** 1234 as 1.2k, 3456789 as 3.5M. */
function compact(n: number): string {
    const short = (value: number, unit: string) => `${value.toFixed(value < 10 ? 1 : 0).replace(/\.0$/, '')}${unit}`;
    if (n < 1000) return String(n);
    if (n < 1_000_000) return short(n / 1000, 'k');
    return short(n / 1_000_000, 'M');
}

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

/**
 * The person's own Boxes at a glance (#462): five tiles, then the T3 threads that wait for them, oldest question
 * first, each with a link into its Box's T3 and its terminal for whoever may reach it.
 */
export default function DashboardAttention({ attention }: { attention: Attention }) {
    const { summary, waiting, large_context: large } = attention;
    return (
        <section aria-label="Attention" className="mb-6 space-y-4">
            <div className="flex flex-wrap gap-3" aria-live="polite">
                <Tile
                    n={summary.waiting}
                    label={summary.waiting === 1 ? 'thread waits for you' : 'threads wait for you'}
                    tone={summary.waiting ? 'text-orange-700 dark:text-orange-300' : ''}
                />
                <Tile n={summary.working} label="threads working" />
                <Tile n={summary.boxes_running} label={summary.boxes_running === 1 ? 'Box running' : 'Boxes running'} />
                <Tile n={compact(summary.tokens_last_hour)} label="tokens in the last hour" />
                <Tile
                    n={summary.failing_pulls}
                    label="pull requests failing checks"
                    tone={summary.failing_pulls ? 'text-bad' : ''}
                />
            </div>
            <div>
                <h2 className="mb-2 text-sm font-semibold tracking-wide text-muted uppercase">Waiting for you</h2>
                {waiting.length === 0 ? (
                    <p className="rounded-xl border border-dashed border-border p-4 text-center text-sm text-muted">
                        Nothing waits for you.
                    </p>
                ) : (
                    <ul className="space-y-2.5">
                        {waiting.map((ask) => (
                            <li
                                key={`${ask.box_id}-${ask.thread_title}-${ask.asked_at ?? ''}`}
                                className="grid gap-x-4 gap-y-1 rounded-xl border border-l-4 border-border border-l-orange-500 bg-card px-4 py-3 sm:grid-cols-[minmax(0,1fr)_auto]"
                            >
                                <div className="text-xs text-muted">
                                    <code className="rounded bg-code px-1.5 py-0.5 text-accent">{ask.box_id}</code>{' '}
                                    {ask.machine} · thread <b className="text-fg">{ask.thread_title}</b>
                                    {ask.agent && <> · {ask.agent}</>}
                                    {ask.asked_at && (
                                        <>
                                            {' '}
                                            · asked <When at={ask.asked_at} />
                                        </>
                                    )}
                                </div>
                                <div className="text-sm wrap-anywhere sm:col-start-1">“{ask.question}”</div>
                                {ask.can_reach && (
                                    <div className="flex items-center gap-1.5 sm:col-start-2 sm:row-span-2 sm:row-start-1">
                                        <a
                                            href={`/boxes/${ask.machine}/t3/open`}
                                            target="_blank"
                                            rel="noopener noreferrer"
                                            title="Open in T3"
                                            aria-label={`Open ${ask.machine} in T3`}
                                            className={iconButton}
                                        >
                                            <BoxIcon name="open" />
                                        </a>
                                        <TerminalLink machine={ask.machine} />
                                    </div>
                                )}
                            </li>
                        ))}
                    </ul>
                )}
            </div>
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
