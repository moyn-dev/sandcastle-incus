import { Link } from '@inertiajs/react';
import { useEffect, useReducer, useState, type ReactNode } from 'react';

import useBoxStatus from '@/hooks/useBoxStatus';
import type { ListPage } from '@/types/boxes';
import type {
    ActivityPoint,
    BoxActivity,
    BoxThreads,
    BoxUsage,
    DashboardThread,
    ListedBox,
    ThreadContext,
    ThreadDetail,
} from '@/types/lists';
import BoxButtons from './BoxButtons';
import BoxIcon from './BoxIcon';
import JobStateTag from './JobStateTag';
import Sparkline from './Sparkline';
import { LARGE_CONTEXT, turnCost } from './statsFormat';
import T3Sheet from './T3Sheet';
import T3Version from './T3Version';
import { remaining, useT3, type T3 } from './useT3';
import When from './When';
import WorkProgress, { TargetBadge } from './WorkProgress';

const states = { running: 'Running', stopped: 'Stopped', absent: 'Not on Sandcastle', unknown: 'Unknown' };
const flame = 'bg-orange-500/15 text-orange-800 dark:text-orange-300';

function DeviceLine({ devices }: { devices: T3['devices'] }) {
    const connected = devices.filter((d) => d.connected).length;
    const latest = Math.max(...devices.map((d) => (d.last_active_at ? Date.parse(d.last_active_at) : 0)));
    return (
        <div className="flex items-center gap-1.5 text-xs text-muted">
            <BoxIcon name="devices" />
            {!devices.length ? (
                'No devices linked'
            ) : (
                <span>
                    {devices.length} linked ·{' '}
                    {connected || !latest ? (
                        <span className={connected ? 'text-ok' : ''}>{connected} connected now</span>
                    ) : (
                        <>
                            active <When at={new Date(latest).toISOString()} />
                        </>
                    )}
                </span>
            )}
        </div>
    );
}

const GIB = 1024 ** 3;

function gib(bytes: number): string {
    return (bytes / GIB).toFixed(1);
}

/** A running Box's CPU and memory over the last hour, dimmed and marked when the numbers are old. */
function UsageLines({ usage, stale }: { usage: BoxUsage; stale: boolean }) {
    const newest = usage.points[usage.points.length - 1];
    const cpu = usage.points.map((p) => p.cpu_percent);
    const memory = usage.points.map((p) => p.memory_bytes);
    const times = usage.points.map((p) => clock(p.at));
    const limit = usage.memory_limit_bytes;
    const used = limit > 0 ? `${gib(newest.memory_bytes)} / ${gib(limit)} GiB` : `${gib(newest.memory_bytes)} GiB`;
    return (
        <div
            className={`space-y-0.5 text-xs tabular-nums ${stale ? 'opacity-60' : ''}`}
            title={stale ? `Last sample taken ${new Date(usage.sampled_at).toLocaleString()}` : undefined}
        >
            <div className="flex items-center justify-between gap-2">
                <span>CPU {newest.cpu_percent === null ? '–' : `${Math.round(newest.cpu_percent)}%`}</span>
                <Sparkline
                    values={cpu}
                    max={Math.max(100, ...cpu.map((v) => v ?? 0))}
                    labels={cpu.map((v, i) => `${times[i]}: CPU ${v === null ? 'not known' : `${Math.round(v)}%`}`)}
                    label="CPU over the last hour"
                />
            </div>
            <div className="flex items-center justify-between gap-2">
                <span>{used}</span>
                <Sparkline
                    values={memory}
                    max={Math.max(limit, ...memory)}
                    labels={memory.map((v, i) => `${times[i]}: ${gib(v)} GiB`)}
                    label="Memory over the last hour"
                />
            </div>
            {stale && (
                <div className="text-muted italic">
                    stale · <When at={usage.sampled_at} />
                </div>
            )}
        </div>
    );
}

/** 1234 as 1.2k, 3456789 as 3.5M. */
function compact(n: number): string {
    const short = (value: number, unit: string) => `${value.toFixed(value < 10 ? 1 : 0).replace(/\.0$/, '')}${unit}`;
    if (n < 1000) return String(n);
    if (n < 1_000_000) return short(n / 1000, 'k');
    return short(n / 1_000_000, 'M');
}

function clock(at: string): string {
    return new Date(at).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });
}

/** Each point's growth per minute: a gap after a missed sample does not show as a spike. */
function perMinute(points: ActivityPoint[], key: 'tokens' | 'tool_calls'): (number | null)[] {
    return points.map((p, i) => {
        const grown = p[key];
        if (grown === null || i === 0) return null;
        const minutes = (Date.parse(p.at) - Date.parse(points[i - 1].at)) / 60_000;
        return minutes > 0 ? grown / minutes : null;
    });
}

/** Tokens and tool calls over the last hour with a line per minute, and errors. */
function ActivityRates({ activity, stale }: { activity: BoxActivity; stale: boolean }) {
    const { hour } = activity;
    const times = activity.points.map((p) => clock(p.at));
    const tokens = perMinute(activity.points, 'tokens');
    const tools = perMinute(activity.points, 'tool_calls');
    const labelled = (values: (number | null)[], what: string) =>
        values.map((v, i) => `${times[i]}: ${v === null ? 'not known' : `${compact(Math.round(v))} ${what} a minute`}`);
    return (
        <div className={`space-y-0.5 text-xs tabular-nums ${stale ? 'opacity-60' : ''}`}>
            <div className="flex items-center justify-between gap-2">
                <span>{compact(hour.tokens)} tokens/h</span>
                <Sparkline
                    values={tokens}
                    max={Math.max(1, ...tokens.map((v) => v ?? 0))}
                    labels={labelled(tokens, 'tokens')}
                    label="Tokens a minute over the last hour"
                />
            </div>
            <div className="flex items-center justify-between gap-2">
                <span>{compact(hour.tool_calls)} tool calls/h</span>
                <Sparkline
                    values={tools}
                    max={Math.max(1, ...tools.map((v) => v ?? 0))}
                    labels={labelled(tools, 'tool calls')}
                    label="Tool calls a minute over the last hour"
                />
            </div>
            <div className={hour.tool_errors > 0 ? 'text-bad' : 'text-muted'}>
                {compact(hour.tool_errors)} {hour.tool_errors === 1 ? 'error' : 'errors'}/h
            </div>
        </div>
    );
}

/** The totals since the Box was made, and the newest tool call and prompt, each on a line of its own. */
function ActivityLatest({ activity, stale }: { activity: BoxActivity; stale: boolean }) {
    const { total, last_tool: tool, last_prompt: prompt } = activity;
    const agents = Object.entries(total.agents)
        .map(([name, t]) => `${name}: ${compact(t.input)} in, ${compact(t.output)} out`)
        .join('\n');
    return (
        <div className={`min-w-0 space-y-0.5 text-xs tabular-nums ${stale ? 'opacity-60' : ''}`}>
            <div
                className="truncate text-muted"
                title={`Since the Box was made, earlier launches included\n${agents}`.trim()}
            >
                total {compact(total.input_tokens + total.output_tokens)} tok · {compact(total.tool_calls)} tools ·{' '}
                {compact(total.tool_errors)} err
            </div>
            {tool && (
                <div className="flex min-w-0 items-baseline gap-1" title={`${tool.kind}: ${tool.text}`}>
                    <span className="shrink-0 text-muted">Last:</span>
                    <span className="shrink-0">{tool.kind}</span>
                    <code className="min-w-0 truncate">{tool.text}</code>
                    {tool.failed && <span className="shrink-0 text-bad">failed</span>}
                    <span className="shrink-0 text-muted">
                        <When at={tool.at} />
                    </span>
                </div>
            )}
            {prompt && (
                <div className="flex min-w-0 items-baseline gap-1" title={prompt.text}>
                    <span className="shrink-0 text-muted">Prompt:</span>
                    <span className="min-w-0 truncate">“{prompt.text}”</span>
                    <span className="shrink-0 text-muted">
                        <When at={prompt.at} />
                    </span>
                </div>
            )}
            {stale && (
                <div className="text-muted italic">
                    stale · <When at={activity.sampled_at} />
                </div>
            )}
        </div>
    );
}

const threadStates = {
    waiting: ['bg-orange-500', 'waits for you'],
    working: ['bg-accent animate-pulse', 'working'],
    settled: ['bg-border', 'settled'],
} as const;

/** A card lists this many threads, those that wait or work first; the table has them all. */
const LINES = 5;
const stateOrder = { waiting: 0, working: 1, settled: 2 } as const;
/** T3's turn item types, in a word, for a tool line; a dynamic tool's own name is already a word. */
const toolWords: Record<string, string> = { command_execution: 'command', file_change: 'edit', subagent: 'subagent' };

function lastActivity(thread: DashboardThread): string | null {
    return thread.detail?.last_tool?.at ?? thread.detail?.last_at ?? null;
}

/** A thread's newest tool as the Box-level "Last:" line says it: `command: cargo test`, or `Read /src/main.rs`. */
function toolLine(tool: NonNullable<ThreadDetail['last_tool']>): string {
    const word = toolWords[tool.name] ?? tool.name;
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

/**
 * A running Box's T3 threads as the Kitchen last read them (#462): a dot and title per thread, the question a waiting
 * one asks or the newest tool of another, its agent and last activity; a disclosure opens a table of them all. Stale
 * threads (#468) stay, dimmed, with grey dots and the time they were read, so nothing old looks live.
 */
/** A thread's context and cost per turn from the index of the Box's capture (#524), with when the capture was taken. */
function ContextLine({ context }: { context: ThreadContext }) {
    const large = context.context_tokens > LARGE_CONTEXT;
    return (
        <span
            className="block truncate text-xs text-muted tabular-nums"
            title="From the Box's last capture, taken every 15 minutes: the tokens the last turn sent, the most any turn sent, and the cost per turn at list prices."
        >
            <span className={large ? 'font-semibold text-orange-800 dark:text-orange-300' : ''}>
                context {compact(context.context_tokens)}
            </span>
            {context.peak_context_tokens > context.context_tokens && ` (peak ${compact(context.peak_context_tokens)})`}
            {context.turn_cost_usd !== null &&
                ` · ${turnCost(context.turn_cost_usd)}/turn, last ${turnCost(context.last_turn_cost_usd)}`}
            {context.rebuilds > 0 && ` · ${context.rebuilds} rebuild${context.rebuilds === 1 ? '' : 's'}`} · as of{' '}
            <When at={context.as_of} />
        </span>
    );
}

function ThreadLines({ threads }: { threads: BoxThreads }) {
    const { stale, observed_at: observed } = threads;
    const staleLine = stale && (
        <div
            className="text-xs text-muted italic"
            title="The Kitchen could not read the Box's T3 lately. The threads below are as it last read them, not live."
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
    if (!threads.threads.length) return staleLine || <div className="text-xs text-muted">No T3 threads</div>;
    const shown = [...threads.threads].sort((a, b) => stateOrder[a.state] - stateOrder[b.state]).slice(0, LINES);
    return (
        <div className="min-w-0">
            {staleLine}
            <ul className={`divide-y divide-border ${stale ? 'opacity-60' : ''}`} aria-label="T3 threads">
                {shown.map((thread, index) => {
                    const [live, state] = threadStates[thread.state];
                    const dot = stale ? 'bg-border' : live;
                    const words = stale ? `was ${thread.state} when last read` : state;
                    const tool = thread.detail?.last_tool;
                    const agent = thread.detail?.agent;
                    const at = lastActivity(thread);
                    return (
                        <li
                            key={index}
                            className="grid grid-cols-[0.625rem_minmax(0,1fr)_auto] items-baseline gap-x-2 py-1.5"
                        >
                            <span className={`inline-block size-2.5 rounded-full ${dot}`}>
                                <span className="sr-only">{words}:</span>
                            </span>
                            <span className="min-w-0">
                                <span className="block truncate font-medium" title={thread.title}>
                                    {thread.title}
                                </span>
                                {thread.question ? (
                                    <span
                                        className={`block truncate text-xs ${stale ? 'text-muted' : 'text-orange-800 dark:text-orange-300'}`}
                                        title={thread.question}
                                    >
                                        asks: “{thread.question}”
                                    </span>
                                ) : (
                                    (tool && (
                                        <span className="block truncate text-xs text-muted" title={toolLine(tool)}>
                                            <code className="bg-transparent p-0">{toolLine(tool)}</code>
                                            {tool.failed && <span className="text-bad"> failed</span>}
                                        </span>
                                    )) ||
                                    (thread.state === 'working' && waitsLine(thread.waits_on) && (
                                        <span className="block truncate text-xs text-muted">
                                            {waitsLine(thread.waits_on)}
                                        </span>
                                    ))
                                )}
                                {thread.context && <ContextLine context={thread.context} />}
                            </span>
                            <span className="text-xs whitespace-nowrap text-muted tabular-nums">
                                {agent}
                                {agent && at && ' · '}
                                {at && <When at={at} />}
                            </span>
                        </li>
                    );
                })}
            </ul>
            <details className={`mt-1 text-xs text-muted ${stale ? 'opacity-60' : ''}`}>
                <summary className="cursor-pointer">
                    Threads table
                    {threads.threads.length > shown.length && ` (${threads.threads.length - shown.length} more)`}
                </summary>
                <div className="mt-1 overflow-x-auto">
                    <table className="w-full text-left tabular-nums">
                        <thead>
                            <tr>
                                <th className="pr-2 font-semibold">Thread</th>
                                <th className="pr-2 font-semibold">Agent</th>
                                <th className="pr-2 font-semibold">State</th>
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
                            {threads.threads.map((thread, index) => {
                                const at = lastActivity(thread);
                                return (
                                    <tr key={index} className="border-t border-border">
                                        <td className="max-w-40 truncate pr-2" title={thread.title}>
                                            {thread.title}
                                        </td>
                                        <td className="pr-2">{thread.detail?.agent ?? '–'}</td>
                                        <td className="pr-2">{thread.state}</td>
                                        <td className="pr-2 text-right">{thread.detail?.prompts ?? '–'}</td>
                                        <td className="pr-2 text-right">{thread.detail?.tool_calls ?? '–'}</td>
                                        <td
                                            className={`pr-2 text-right ${thread.detail?.tool_errors ? 'text-bad' : ''}`}
                                        >
                                            {thread.detail?.tool_errors ?? '–'}
                                        </td>
                                        <td
                                            className={`pr-2 text-right ${(thread.context?.context_tokens ?? 0) > LARGE_CONTEXT ? 'text-orange-800 dark:text-orange-300' : ''}`}
                                        >
                                            {thread.context ? compact(thread.context.context_tokens) : '–'}
                                        </td>
                                        <td className="pr-2 text-right">
                                            {thread.context ? compact(thread.context.peak_context_tokens) : '–'}
                                        </td>
                                        <td className="pr-2 text-right">
                                            {thread.context ? turnCost(thread.context.turn_cost_usd) : '–'}
                                        </td>
                                        <td className="pr-2 text-right">
                                            {thread.context ? turnCost(thread.context.last_turn_cost_usd) : '–'}
                                        </td>
                                        <td>{at ? <When at={at} /> : '–'}</td>
                                    </tr>
                                );
                            })}
                        </tbody>
                    </table>
                </div>
            </details>
        </div>
    );
}

/** The numbers in one line, which opens to the graphs, the totals and the newest tool call and prompt. */
function Numbers({
    usage,
    activity,
    failed,
    stats,
    machine,
}: {
    usage: BoxUsage | null | undefined;
    activity: BoxActivity | null | undefined;
    failed: boolean;
    stats: string;
    machine: string;
}) {
    const newest = usage?.points[usage.points.length - 1];
    const errors = activity?.hour.tool_errors ?? 0;
    const stale = failed || !!usage?.stale || !!activity?.stale;
    const words = [
        newest && newest.cpu_percent !== null && `CPU ${Math.round(newest.cpu_percent)}%`,
        newest && `${gib(newest.memory_bytes)} GiB`,
        activity && `${compact(activity.hour.tokens)} tokens/h`,
    ].filter(Boolean);
    return (
        <details className="border-t border-border pt-3">
            <summary className="cursor-pointer text-xs text-muted tabular-nums">
                {words.join(' · ')}
                {errors > 0 && (
                    <span className="text-bad">
                        {' '}
                        · {compact(errors)} {errors === 1 ? 'error' : 'errors'}/h
                    </span>
                )}
                {stale && <span className="italic"> · stale</span>}
            </summary>
            <Link
                href={stats}
                className="mt-2 block space-y-2 text-inherit no-underline"
                aria-label={`Statistics of ${machine}`}
            >
                <div className="grid grid-cols-2 gap-x-4">
                    {usage ? <UsageLines usage={usage} stale={failed || usage.stale} /> : <span />}
                    {activity && <ActivityRates activity={activity} stale={failed || activity.stale} />}
                </div>
                {activity && <ActivityLatest activity={activity} stale={failed || activity.stale} />}
            </Link>
        </details>
    );
}

/** One Box as a card (#462): who and what on top, then its T3 and threads, its numbers, and its launch and buttons. */
function Card({ box, from }: { box: ListedBox; from: ListPage }) {
    const [open, setOpen] = useState(false);
    const [, tick] = useReducer((n: number) => n + 1, 0);
    const busy = box.job?.state === 'queued' || box.job?.state === 'running';
    const enabled = box.reach && box.state === 'running' && !busy;
    const t3 = useT3(box.machine, enabled, open);
    const state = enabled ? t3.state : undefined;
    const waiting = state?.threads.filter((t) => t.state === 'waiting').length ?? 0;
    const working = state?.threads.filter((t) => t.state === 'working').length ?? 0;
    const countdown = remaining(state, Date.now());
    const github = useBoxStatus(box.machine);
    const issueState = github.status ? github.status.issue_state : box.issue_state;
    const title = github.status?.title ?? box.title;
    const running = box.state === 'running';
    const usage = running ? github.status?.usage : null;
    const activity = running ? github.status?.activity : null;
    const threads = running ? github.status?.threads : null;
    const { noun } = box.target;
    const pulls = github.status?.pulls ?? [];
    const targetState =
        noun === 'pull request' ? (pulls[0]?.state ?? issueState) : noun === 'issue' ? issueState : null;
    // Before GitHub has answered once, "no pull request yet" would be a guess. A repository's Box may never make one.
    const progress = pulls.length > 0 || (noun === 'issue' && !!github.status?.checked_at);

    useEffect(() => {
        const timer = window.setInterval(tick, countdown ? 1000 : 60000);
        return () => window.clearInterval(timer);
    }, [!!countdown]);

    const log = box.launch_job ? `/jobs/${box.launch_job}` : `/boxes/${box.machine}/log`;
    const stats = `/boxes/${box.machine}/stats`;
    return (
        <article
            aria-label={box.machine}
            className={`relative flex min-w-0 flex-col gap-3 rounded-xl border bg-card p-4 text-sm ${waiting ? 'border-orange-500/60 shadow-[inset_3px_0_0_#f97316]' : 'border-border'}`}
        >
            <div className="min-w-0 space-y-1 wrap-anywhere">
                <div className="flex items-start justify-between gap-2">
                    <div className="min-w-0 font-mono font-semibold">
                        <span className="mr-2 text-accent" title="Box ID">
                            {box.id}
                        </span>
                        {box.machine}
                        {box.t3_hub && (
                            <Link
                                href="/t3-hub"
                                className="ml-2 rounded-full bg-accent/10 px-2 py-0.5 font-sans text-xs font-semibold text-accent no-underline"
                                title="Your T3 hub: its agents can work on every Box linked into it."
                            >
                                T3 hub
                            </Link>
                        )}
                    </div>
                    <span
                        className={`inline-flex shrink-0 items-center gap-1.5 rounded-full px-2.5 py-1 text-xs font-semibold ${running ? 'bg-ok/10 text-ok' : 'bg-code text-muted'}`}
                    >
                        <span className="size-1.5 rounded-full bg-current" />
                        {states[box.state]}
                    </span>
                </div>
                <div className="flex items-start justify-between gap-2">
                    <span className="min-w-0">
                        {box.path ? (
                            <a href={box.target.github_url}>{box.target.label}</a>
                        ) : (
                            <Link href={box.target.path}>{box.target.label}</Link>
                        )}
                        {github.stale && (
                            <span
                                className="ml-2 text-xs text-muted italic"
                                title="GitHub did not answer, so this is the last status known."
                            >
                                stale
                            </span>
                        )}
                    </span>
                    {targetState && <TargetBadge noun={noun} state={targetState} />}
                </div>
                {title && <div className="text-muted">{title}</div>}
                {!box.mine && box.launcher && <div className="text-xs text-muted">by {box.launcher}</div>}
                {box.job && (busy || (box.job.kind !== 'launch' && !box.path)) && (
                    <div className="text-xs">
                        <Link href={`/jobs/${box.job.id}`}>
                            {box.job.kind} <JobStateTag state={box.job.state} />
                        </Link>
                    </div>
                )}
                {box.work && (
                    <div className="text-xs text-muted">
                        {box.work === 'clean' ? 'work all pushed' : 'work not pushed'}
                    </div>
                )}
            </div>

            {progress && (
                <WorkProgress
                    noun={noun}
                    issue={issueState}
                    pulls={pulls}
                    agents={{ waiting, working }}
                    deletable={box.mine && box.work === 'clean'}
                />
            )}

            <section aria-label="T3" className="space-y-1.5 border-t border-border pt-3">
                {state ? (
                    <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
                        <span
                            className={`inline-flex items-center gap-1.5 rounded-full px-2.5 py-0.5 text-xs font-semibold ${waiting ? flame : 'bg-ok/10 text-ok'}`}
                        >
                            <span className="size-1.5 rounded-full bg-current" />
                            {waiting ? `${waiting} waiting for you` : working ? `${working} working` : 'All settled'}
                        </span>
                        <DeviceLine devices={state.devices} />
                        {countdown && <span className="text-xs font-medium text-accent tabular-nums">{countdown}</span>}
                    </div>
                ) : (
                    <div className="text-xs text-muted">
                        {!box.reach
                            ? 'Restricted'
                            : box.state === 'stopped' || box.state === 'absent'
                              ? 'T3 off'
                              : !enabled || state === null
                                ? 'T3 unavailable'
                                : 'Checking T3…'}
                    </div>
                )}
                {threads?.t3 && (
                    <T3Version
                        box={box}
                        versions={threads.t3}
                        working={threads.threads.filter((thread) => thread.state === 'working').length}
                        busy={busy}
                        from={from}
                    />
                )}
                {threads && (
                    // A failed ask keeps the last answer, whose threads may no longer be live.
                    <ThreadLines threads={github.failed ? { ...threads, stale: true } : threads} />
                )}
            </section>

            {(usage || activity) && (
                <Numbers usage={usage} activity={activity} failed={github.failed} stats={stats} machine={box.machine} />
            )}

            <div className="mt-auto flex flex-wrap items-end justify-between gap-x-4 gap-y-2 border-t border-border pt-3">
                <div className="text-xs">
                    <div className="tabular-nums">
                        <span className="text-muted">Last launch </span>
                        <When at={box.launched_at} />
                    </div>
                    <Link href={log} className={box.last_launch === 'failed' ? 'text-bad' : 'text-ok'}>
                        {box.last_launch === 'failed'
                            ? 'Failed · see log'
                            : box.last_launch === 'done'
                              ? 'Launched'
                              : 'Launch log'}
                    </Link>
                    {box.paired_at && (
                        <div className="text-muted">
                            Paired <When at={box.paired_at} />
                        </div>
                    )}
                </div>
                <BoxButtons
                    box={box}
                    busy={busy}
                    unused={!!countdown}
                    waiting={waiting > 0}
                    from={from}
                    open={() => {
                        t3.reset();
                        setOpen(true);
                    }}
                />
            </div>
            {open && enabled && (
                <T3Sheet
                    id={box.id}
                    machine={box.machine}
                    countdown={countdown}
                    t3={t3}
                    close={() => {
                        setOpen(false);
                        t3.reset();
                    }}
                />
            )}
        </article>
    );
}

export default function BoxList({
    boxes,
    from,
    heading,
    children,
}: {
    boxes: ListedBox[];
    from: ListPage;
    heading: ReactNode;
    children?: ReactNode;
}) {
    return (
        <section>
            <div className="mb-3 flex flex-wrap items-center justify-between gap-3 [&_h1]:mb-0">{heading}</div>
            {children}
            {boxes.length > 0 && (
                <div className="mt-4 grid grid-cols-[repeat(auto-fill,minmax(min(100%,22.5rem),1fr))] gap-3.5">
                    {boxes.map((box) => (
                        <Card key={box.machine} box={box} from={from} />
                    ))}
                </div>
            )}
        </section>
    );
}
