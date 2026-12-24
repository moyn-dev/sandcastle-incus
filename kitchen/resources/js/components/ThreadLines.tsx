import { useState, type ReactNode } from 'react';

import type { BoxThreads, DashboardThread, Live, ThreadContext, ThreadDetail } from '@/types/lists';
import Age from './Age';
import { compact, LARGE_CONTEXT, turnCost } from './statsFormat';
import { HealthChip, modeWords, phaseSince, PhaseWords, Reason, rule, toolWord } from './ThreadHealth';
import When from './When';

/** A card lists this many threads, those that need a look first; the table has them all. */
const LINES = 5;
const healthOrder = { waiting: 0, looping: 1, stalled: 2, slow: 3, healthy: 4 } as const;

function order({ live }: DashboardThread): number {
    return live.health ? healthOrder[live.health.state] : 5;
}

function lastActivity(thread: DashboardThread): string | null {
    return thread.detail?.last_tool?.at ?? thread.detail?.last_at ?? null;
}

/** A thread's newest tool as the Box-level "Last:" line says it: `command: cargo test`, or `Read /src/main.rs`. */
function toolLine(tool: NonNullable<ThreadDetail['last_tool']>): string {
    const word = toolWord(tool.name);
    if (!tool.text) return word;
    return tool.text.startsWith(tool.name) ? tool.text : `${word}: ${tool.text}`;
}

/** "waiting on 2 subagents and 1 command", or `null` for a thread that waits on nothing. */
function waitsLine(waits: DashboardThread['waits_on']): string | null {
    const parts = [
        [waits.subagents, 'subagent'],
        [waits.commands, 'command'],
        [waits.other, 'other task'],
    ]
        .filter(([count]) => count)
        .map(([count, noun]) => `${count} ${noun}${count === 1 ? '' : 's'}`);
    return parts.length ? `waiting on ${parts.join(' and ')}` : null;
}

function Unknown() {
    return (
        <span className="font-normal text-muted" title="Not recorded, or no price for this model">
            not available
        </span>
    );
}

function Fact({ name, children }: { name: string; children: ReactNode }) {
    return (
        <div className="min-w-0">
            <dt className="text-muted">{name}</dt>
            <dd className="font-medium text-fg tabular-nums">{children}</dd>
        </div>
    );
}

function Ago({ at, none = 'none yet' }: { at: string | null; none?: string }) {
    return at ? (
        <>
            <Age at={at} /> ago
        </>
    ) : (
        <span className="font-normal text-muted">{none}</span>
    );
}

function ContextFact({ context }: { context: Live['context'] }) {
    if (!context) return <Unknown />;
    return (
        <>
            <span className={context.tokens > LARGE_CONTEXT ? 'text-orange-800 dark:text-orange-300' : ''}>
                {compact(context.tokens)}
            </span>
            {context.share !== null && context.window !== null && (
                <>
                    <span className="font-normal text-muted">
                        {' '}
                        · {context.share}% of {compact(context.window)}
                    </span>
                    <span className="mt-1 block h-1.5 overflow-hidden rounded bg-code" aria-hidden="true">
                        <span
                            className="block h-full rounded bg-accent"
                            style={{ width: `${Math.min(100, context.share)}%` }}
                        />
                    </span>
                </>
            )}
        </>
    );
}

function CostFact({ live }: { live: Live }) {
    const { cost, progress } = live;
    if (!cost || (cost.last_hour_usd === null && cost.since_commit_usd === null)) return <Unknown />;
    return (
        <>
            {cost.last_hour_usd === null ? <Unknown /> : `${turnCost(cost.last_hour_usd)} in the last hour`}
            {cost.since_commit_usd !== null && (
                <span className="block font-normal text-muted">
                    {turnCost(cost.since_commit_usd)}{' '}
                    {progress?.commit_at ? 'since last commit' : 'since the start, no commit yet'}
                </span>
            )}
        </>
    );
}

function LastProgress({ progress }: { progress: Live['progress'] }) {
    if (!progress) return <Unknown />;
    const [what, at] = progress.commit_at ? ['commit', progress.commit_at] : ['edit', progress.edit_at];
    return at ? (
        <>
            {what} <Age at={at} /> ago
        </>
    ) : (
        <span className="font-normal text-muted">none yet</span>
    );
}

/** A `<details>` whose body is rendered only once it is opened: a card holds many of them, and most stay folded. */
function Folded({
    className,
    summary,
    children,
}: {
    className: string;
    summary: ReactNode;
    children: () => ReactNode;
}) {
    const [open, setOpen] = useState(false);
    return (
        <details className={className} onToggle={(event) => setOpen(event.currentTarget.open)}>
            {summary}
            {open && children()}
        </details>
    );
}

/** The rule that matched, and everything the sampler knows of the thread. */
function Details({ thread }: { thread: DashboardThread }) {
    return (
        <Folded
            className="col-span-full mt-0.5 text-xs"
            summary={
                <summary className="w-fit cursor-pointer text-muted">
                    Why and details<span className="sr-only"> of {thread.title}</span>
                </summary>
            }
        >
            {() => <DetailsBody thread={thread} />}
        </Folded>
    );
}

function DetailsBody({ thread }: { thread: DashboardThread }) {
    const { live, context } = thread;
    const { progress, phase } = live;
    const tool = thread.detail?.last_tool;
    const since = phaseSince(phase);
    const growth = live.context?.growth;
    const modes = modeWords(live);
    return (
        <div className="mt-1.5 flex flex-col gap-2 rounded-lg bg-code/60 p-2.5">
            <div>
                <p className="m-0 wrap-anywhere">
                    <Reason live={live} question={thread.question} />
                </p>
                <p className="m-0 text-muted">
                    Rule: {rule(live.health, thread.direct)}
                    {live.stale && ' The Box did not answer lately, so this is its last known state.'}
                </p>
            </div>
            <dl className="m-0 grid grid-cols-2 gap-x-4 gap-y-2">
                <Fact name="Doing now">
                    <PhaseWords phase={phase} />
                    {since && (
                        <span className="block font-normal text-muted">
                            for <Age at={since} />
                        </span>
                    )}
                </Fact>
                <Fact name="Newest tool">
                    {tool ? (
                        <>
                            <code className="wrap-anywhere">{toolLine(tool)}</code>
                            {tool.failed && <span className="text-bad"> failed</span>}
                            <span className="block font-normal text-muted">
                                <Age at={tool.at} /> ago
                            </span>
                        </>
                    ) : (
                        <span className="font-normal text-muted">none yet</span>
                    )}
                </Fact>
                <Fact name="Context">
                    <ContextFact context={live.context} />
                </Fact>
                <Fact name="Cost, estimated">
                    <CostFact live={live} />
                </Fact>
                <Fact name="Context growth">
                    {growth === null || growth === undefined ? (
                        <Unknown />
                    ) : (
                        `${growth < 0 ? '−' : '+'}${compact(Math.abs(growth))} a turn`
                    )}
                </Fact>
                {progress && (
                    <>
                        <Fact name="Last edit">
                            <Ago at={progress.edit_at} />
                        </Fact>
                        <Fact name="Last test run">
                            <Ago at={progress.test_at} />
                        </Fact>
                        <Fact name="Last commit">
                            <Ago at={progress.commit_at} />
                        </Fact>
                        <Fact name="Last push">
                            <Ago at={progress.push_at} />
                        </Fact>
                    </>
                )}
            </dl>
            {modes.length > 0 && (
                <ul className="m-0 flex list-none flex-wrap gap-1 p-0" aria-label="Modes">
                    {modes.map((mode) => (
                        <li key={mode} className="rounded border border-border px-1.5">
                            {mode}
                        </li>
                    ))}
                </ul>
            )}
            {context && <ContextLine context={context} />}
        </div>
    );
}

/** A thread's peak and cost per turn from the index of the Box's capture (#524). */
function ContextLine({ context }: { context: ThreadContext }) {
    return (
        <p
            className="m-0 text-muted tabular-nums"
            title="From the Box's last capture, taken every 15 minutes: the most any turn sent, and the cost per turn at list prices."
        >
            peak context {compact(context.peak_context_tokens)}
            {context.turn_cost_usd !== null &&
                ` · ${turnCost(context.turn_cost_usd)}/turn, last ${turnCost(context.last_turn_cost_usd)}`}
            {context.rebuilds > 0 && ` · ${context.rebuilds} rebuild${context.rebuilds === 1 ? '' : 's'}`} · as of{' '}
            <When at={context.as_of} />
        </p>
    );
}

/** What a line says under the title: the question, why the thread needs a look, or what it does. */
function Doing({ thread }: { thread: DashboardThread }) {
    const { live, detail, state } = thread;
    const tool = detail?.last_tool;
    const waits = state === 'working' ? waitsLine(thread.waits_on) : null;
    if (live.health && live.health.state !== 'healthy') {
        const tone = live.stale || live.health.state === 'slow' ? 'text-muted' : 'text-fg';
        return (
            <span className={`line-clamp-3 text-xs wrap-anywhere ${tone}`} title={thread.question ?? undefined}>
                <Reason live={live} question={thread.question} />
            </span>
        );
    }
    if (live.phase?.kind === 'tool') {
        return (
            <span className="block truncate text-xs text-muted" title={live.phase.text ?? undefined}>
                <PhaseWords phase={live.phase} />
            </span>
        );
    }
    if (waits) return <span className="block truncate text-xs text-muted">{waits}</span>;
    if (!tool) return null;
    return (
        <span className="block truncate text-xs text-muted" title={toolLine(tool)}>
            <code className="bg-transparent p-0">{toolLine(tool)}</code>
            {tool.failed && <span className="text-bad"> failed</span>}
        </span>
    );
}

function ThreadLine({ thread }: { thread: DashboardThread }) {
    const { live } = thread;
    const agent = thread.detail?.agent;
    const at = phaseSince(live.phase) ?? lastActivity(thread);
    return (
        <li className={`grid grid-cols-[minmax(0,1fr)_auto] gap-x-2 gap-y-0.5 py-2 ${live.stale ? 'opacity-60' : ''}`}>
            <span className="min-w-0">
                <span className="block truncate font-medium" title={thread.title}>
                    {thread.title || 'Untitled session'}
                </span>
                <Doing thread={thread} />
            </span>
            <span className="flex flex-col items-end gap-0.5">
                <HealthChip live={live} />
                <span className="text-xs whitespace-nowrap text-muted tabular-nums">
                    {agent}
                    {thread.direct && <span title="Run in a terminal, without T3"> direct</span>}
                    {at && (
                        <>
                            {' · '}
                            <Age at={at} />
                        </>
                    )}
                </span>
            </span>
            <span className="col-span-full flex flex-wrap gap-x-2 text-xs text-muted tabular-nums">
                {live.context && (
                    <span className={live.context.tokens > LARGE_CONTEXT ? 'text-orange-800 dark:text-orange-300' : ''}>
                        context {compact(live.context.tokens)}
                        {live.context.share !== null && ` (${live.context.share}%)`}
                    </span>
                )}
                {live.cost && live.cost.since_commit_usd !== null && (
                    <span>
                        {turnCost(live.cost.since_commit_usd)}{' '}
                        {live.progress?.commit_at ? 'since last commit' : 'since the start'}
                    </span>
                )}
                {live.progress && (
                    <span>
                        last progress: <LastProgress progress={live.progress} />
                    </span>
                )}
            </span>
            <Details thread={thread} />
        </li>
    );
}

/**
 * A running Box's threads as the Kitchen last read them (#462): T3's, and the sessions run without T3 (#481). Each
 * has its health with the reason, and a disclosure with the rule and the details; a second one opens a table of them
 * all. Stale threads (#468) stay, dimmed and in the past tense, so nothing old looks live.
 */
export default function ThreadLines({ threads }: { threads: BoxThreads }) {
    const { stale, observed_at: observed } = threads;
    const all = [...threads.threads].sort((a, b) => order(a) - order(b));
    const staleLine = stale && (
        <div
            className="text-xs text-muted italic"
            title="The Kitchen could not read the Box's T3 lately. Its threads below are as it last read them, not live."
        >
            {observed ? (
                <>
                    T3 did not answer · threads as of <When at={observed} />
                </>
            ) : (
                'T3 did not answer since the Launch'
            )}
        </div>
    );
    if (!all.length) return staleLine || <div className="text-xs text-muted">No T3 threads</div>;
    const shown = all.slice(0, LINES);
    return (
        <div className="min-w-0">
            {staleLine}
            <ul className="divide-y divide-border" aria-label="Threads">
                {shown.map((thread) => (
                    <ThreadLine key={thread.key} thread={thread} />
                ))}
            </ul>
            <Folded
                className={`mt-1 text-xs text-muted ${all.every(({ live }) => live.stale) ? 'opacity-60' : ''}`}
                summary={
                    <summary className="cursor-pointer">
                        Threads table
                        {all.length > shown.length && ` (${all.length - shown.length} more)`}
                    </summary>
                }
            >
                {() => (
                    <div className="mt-1 overflow-x-auto">
                        <table className="w-full text-left tabular-nums">
                            <thead>
                                <tr>
                                    <th className="pr-2 font-semibold">Thread</th>
                                    <th className="pr-2 font-semibold">Agent</th>
                                    <th className="pr-2 font-semibold">State</th>
                                    <th className="pr-2 font-semibold">Health</th>
                                    <th className="pr-2 text-right font-semibold">Prompts</th>
                                    <th className="pr-2 text-right font-semibold">Tool calls</th>
                                    <th className="pr-2 text-right font-semibold">Errors</th>
                                    <th className="pr-2 text-right font-semibold">Context</th>
                                    <th className="pr-2 text-right font-semibold">Peak</th>
                                    <th className="pr-2 text-right font-semibold">$/turn</th>
                                    <th className="pr-2 text-right font-semibold">Last turn</th>
                                    <th className="font-semibold">Last activity</th>
                                </tr>
                            </thead>
                            <tbody className="text-fg">
                                {all.map((thread) => (
                                    <TableRow key={thread.key} thread={thread} />
                                ))}
                            </tbody>
                        </table>
                    </div>
                )}
            </Folded>
        </div>
    );
}

function TableRow({ thread }: { thread: DashboardThread }) {
    const { detail, context, live } = thread;
    const at = lastActivity(thread);
    return (
        <tr className="border-t border-border">
            <td className="max-w-40 truncate pr-2" title={thread.title}>
                {thread.title}
            </td>
            <td className="pr-2">
                {detail?.agent ?? '–'}
                {thread.direct && ' direct'}
            </td>
            <td className="pr-2">{thread.state}</td>
            <td className="pr-2">{live.health?.state ?? '–'}</td>
            <td className="pr-2 text-right">{detail?.prompts ?? '–'}</td>
            <td className="pr-2 text-right">{detail?.tool_calls ?? '–'}</td>
            <td className={`pr-2 text-right ${detail?.tool_errors ? 'text-bad' : ''}`}>{detail?.tool_errors ?? '–'}</td>
            <td
                className={`pr-2 text-right ${(live.context?.tokens ?? 0) > LARGE_CONTEXT ? 'text-orange-800 dark:text-orange-300' : ''}`}
            >
                {live.context ? compact(live.context.tokens) : '–'}
            </td>
            <td className="pr-2 text-right">{context ? compact(context.peak_context_tokens) : '–'}</td>
            <td className="pr-2 text-right">{context ? turnCost(context.turn_cost_usd) : '–'}</td>
            <td className="pr-2 text-right">{context ? turnCost(context.last_turn_cost_usd) : '–'}</td>
            <td>{at ? <When at={at} /> : '–'}</td>
        </tr>
    );
}
