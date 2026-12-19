import { Link } from '@inertiajs/react';
import { useCallback, useEffect, useReducer, useState, type ReactNode } from 'react';

import useBoxStatus from '@/hooks/useBoxStatus';
import type { ListPage } from '@/types/boxes';
import type {
    ActivityPoint,
    BoxActivity,
    BoxThreads,
    BoxUsage,
    DashboardThread,
    ListedBox,
    PullStatus,
} from '@/types/lists';
import BoxButtons from './BoxButtons';
import BoxIcon from './BoxIcon';
import JobStateTag from './JobStateTag';
import Sparkline from './Sparkline';
import T3Sheet from './T3Sheet';
import { remaining, useT3, type T3 } from './useT3';
import When from './When';

const states = { running: 'Running', stopped: 'Stopped', absent: 'Not on Sandcastle', unknown: 'Unknown' };
const colors = { open: 'text-ok', closed: 'text-bad', merged: 'text-accent' };
const pullColors = { draft: 'text-muted', open: 'text-ok', merged: 'text-accent', closed: 'text-bad' };
const checks = {
    passing: ['checks passing', 'text-ok'],
    failing: ['checks failing', 'text-bad'],
    pending: ['checks running', 'text-muted'],
    none: null,
} as const;
const reviews = {
    approved: ['approved', 'text-ok'],
    changes_requested: ['changes requested', 'text-bad'],
    required: ['review required', 'text-muted'],
} as const;
const columns = 'grid gap-4 lg:grid-cols-[minmax(0,1fr)_10rem_14rem_8rem_13.75rem] lg:items-center';
const flame = 'bg-orange-500/15 text-orange-800 dark:text-orange-300';

interface Counts {
    waiting: number;
    working: number;
    connected: number;
}

function DeviceLine({ devices, connected }: { devices: T3['devices']; connected: number }) {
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
                        `${connected} connected now`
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

function PullLine({ pull }: { pull: PullStatus }) {
    const ongoing = pull.state === 'open' || pull.state === 'draft';
    const check = checks[pull.checks];
    const review = reviews[pull.review];
    return (
        <div className="flex flex-wrap items-center gap-x-2 text-xs" aria-label={`pull request #${pull.number}`}>
            <a href={pull.url} className="font-medium">
                PR #{pull.number}
            </a>
            <span className={pullColors[pull.state]}>{pull.state}</span>
            {ongoing && check && <span className={check[1]}>{check[0]}</span>}
            {ongoing && <span className={review[1]}>{review[0]}</span>}
            {ongoing && pull.mergeable === 'conflicts' && <span className="text-bad">conflicts</span>}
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
    const times = usage.points.map((p) =>
        new Date(p.at).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' }),
    );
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

/**
 * What the agents on a running Box did: tokens and tool calls over the last hour with a line per minute, errors,
 * the totals since the Box was made, and the newest tool call and prompt. Dimmed and marked when the numbers are old.
 */
function ActivityLines({ activity, stale }: { activity: BoxActivity; stale: boolean }) {
    const { hour, total, last_tool: tool, last_prompt: prompt } = activity;
    const times = activity.points.map((p) => clock(p.at));
    const tokens = perMinute(activity.points, 'tokens');
    const tools = perMinute(activity.points, 'tool_calls');
    const labelled = (values: (number | null)[], what: string) =>
        values.map((v, i) => `${times[i]}: ${v === null ? 'not known' : `${compact(Math.round(v))} ${what} a minute`}`);
    const agents = Object.entries(total.agents)
        .map(([name, t]) => `${name}: ${compact(t.input)} in, ${compact(t.output)} out`)
        .join('\n');
    return (
        <div
            className={`mt-2 min-w-0 space-y-0.5 text-xs tabular-nums ${stale ? 'opacity-60' : ''}`}
            aria-label="agent activity"
            title={stale ? `Last read ${new Date(activity.sampled_at).toLocaleString()}` : undefined}
        >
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

/** A row lists this many threads, those that wait or work first; the table has them all. */
const LINES = 5;
const stateOrder = { waiting: 0, working: 1, settled: 2 } as const;

function lastActivity(thread: DashboardThread): string | null {
    return thread.detail?.last_tool?.at ?? thread.detail?.last_at ?? null;
}

/**
 * A running Box's T3 threads as the Kitchen last read them (#462): a dot and title per thread, the question a waiting
 * one asks or the newest tool of another, its agent and last activity; a disclosure opens a table of them all.
 */
function ThreadLines({ threads }: { threads: BoxThreads }) {
    if (threads.stale) {
        return (
            <div
                className="mt-2 text-xs text-muted italic"
                title="The Kitchen could not read the Box's T3 lately, so its threads are not shown."
            >
                threads stale
                {threads.observed_at && (
                    <>
                        {' '}
                        · <When at={threads.observed_at} />
                    </>
                )}
            </div>
        );
    }
    if (!threads.threads.length) return <div className="mt-2 text-xs text-muted">No T3 threads</div>;
    const shown = [...threads.threads].sort((a, b) => stateOrder[a.state] - stateOrder[b.state]).slice(0, LINES);
    return (
        <div className="mt-2 min-w-0 text-xs">
            <ul className="space-y-1" aria-label="T3 threads">
                {shown.map((thread, index) => {
                    const [dot, words] = threadStates[thread.state];
                    const tool = thread.detail?.last_tool;
                    const at = lastActivity(thread);
                    return (
                        <li key={index} className="grid grid-cols-[0.625rem_minmax(0,1fr)] items-baseline gap-x-1.5">
                            <span className={`size-2 rounded-full ${dot}`}>
                                <span className="sr-only">{words}:</span>
                            </span>
                            <span className="min-w-0">
                                <span className="block truncate font-medium" title={thread.title}>
                                    {thread.title}
                                </span>
                                {thread.question ? (
                                    <span
                                        className="block truncate text-orange-800 dark:text-orange-300"
                                        title={thread.question}
                                    >
                                        asks: {thread.question}
                                    </span>
                                ) : (
                                    tool && (
                                        <span className="block truncate text-muted">
                                            {tool.name}
                                            {tool.failed && <span className="text-bad"> failed</span>}
                                        </span>
                                    )
                                )}
                                {(thread.detail?.agent || at) && (
                                    <span className="block text-muted">
                                        {thread.detail?.agent}
                                        {thread.detail?.agent && at && ' · '}
                                        {at && <When at={at} />}
                                    </span>
                                )}
                            </span>
                        </li>
                    );
                })}
            </ul>
            <details className="mt-1 text-muted">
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

function Row({
    box,
    from,
    report,
}: {
    box: ListedBox;
    from: ListPage;
    report: (machine: string, counts: Counts | null) => void;
}) {
    const [open, setOpen] = useState(false);
    const [, tick] = useReducer((n: number) => n + 1, 0);
    const busy = box.job?.state === 'queued' || box.job?.state === 'running';
    const enabled = box.reach && box.state === 'running' && !busy;
    const t3 = useT3(box.machine, enabled, open);
    const state = enabled ? t3.state : undefined;
    const waiting = state?.threads.filter((t) => t.state === 'waiting').length ?? 0;
    const working = state?.threads.filter((t) => t.state === 'working').length ?? 0;
    const connected = state?.devices.filter((d) => d.connected).length ?? 0;
    const countdown = remaining(state, Date.now());
    const github = useBoxStatus(box.machine);
    const issueState = github.status ? github.status.issue_state : box.issue_state;
    const title = github.status?.title ?? box.title;

    useEffect(() => {
        report(box.machine, { waiting, working, connected });
        return () => report(box.machine, null);
    }, [box.machine, report, waiting, working, connected]);

    useEffect(() => {
        const timer = window.setInterval(tick, countdown ? 1000 : 60000);
        return () => window.clearInterval(timer);
    }, [!!countdown]);

    const log = box.launch_job ? `/jobs/${box.launch_job}` : `/boxes/${box.machine}/log`;
    return (
        <article
            aria-label={box.machine}
            className={`${columns} relative grid-cols-2 border-t border-border py-5 px-4 text-sm ${waiting ? 'shadow-[inset_3px_0_0_#f97316]' : ''}`}
        >
            <div className="col-span-2 min-w-0 wrap-anywhere lg:col-span-1">
                <div className="font-mono font-semibold">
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
                {box.path ? (
                    <a href={box.target.github_url}>{box.target.label}</a>
                ) : (
                    <Link href={box.target.path}>{box.target.label}</Link>
                )}
                {issueState && <span className={`ml-2 text-xs ${colors[issueState]}`}>{issueState}</span>}
                {github.stale && (
                    <span
                        className="ml-2 text-xs text-muted italic"
                        title="GitHub did not answer, so this is the last status known."
                    >
                        stale
                    </span>
                )}
                {title && <div className="text-muted">{title}</div>}
                {github.status?.pull && <PullLine pull={github.status.pull} />}
                {!box.mine && box.launcher && <div className="text-muted">by {box.launcher}</div>}
                {box.path && (
                    <details className="mt-1 text-xs text-muted">
                        <summary className="cursor-pointer">Connect</summary>
                        <code className="select-all">sc connect {box.path}</code>
                        {box.herdr_link && (
                            <div>
                                <a href={box.herdr_link}>Add to herdr</a>
                            </div>
                        )}
                    </details>
                )}
            </div>
            <div className="space-y-1">
                <span
                    className={`inline-flex items-center gap-1.5 rounded-full px-2.5 py-1 text-xs font-semibold ${box.state === 'running' ? 'bg-ok/10 text-ok' : 'bg-code text-muted'}`}
                >
                    <span className="size-1.5 rounded-full bg-current" />
                    {states[box.state]}
                </span>
                {box.job && (busy || (box.job.kind !== 'launch' && !box.path)) && (
                    <div>
                        <Link href={`/jobs/${box.job.id}`}>
                            {box.job.kind} <JobStateTag state={box.job.state} />
                        </Link>
                    </div>
                )}
                {box.state === 'running' && github.status?.usage && (
                    <Link
                        href={`/boxes/${box.machine}/stats`}
                        className="block text-inherit no-underline"
                        aria-label={`Statistics of ${box.machine}`}
                    >
                        <UsageLines usage={github.status.usage} stale={github.failed || github.status.usage.stale} />
                    </Link>
                )}
                {box.work && (
                    <div className="text-xs text-muted">
                        {box.work === 'clean' ? 'work all pushed' : 'work not pushed'}
                    </div>
                )}
            </div>
            <div className="col-span-2 row-start-3 space-y-1.5 lg:col-span-1 lg:row-start-auto">
                {state ? (
                    <>
                        <span
                            className={`inline-flex items-center gap-1.5 rounded-full px-2.5 py-1 text-xs font-semibold ${waiting ? flame : 'bg-ok/10 text-ok'}`}
                        >
                            <span className="size-1.5 rounded-full bg-current" />
                            {waiting ? `${waiting} waiting for you` : working ? `${working} working` : 'All settled'}
                        </span>
                        <DeviceLine devices={state.devices} connected={connected} />
                        {countdown && <div className="text-xs font-medium text-accent tabular-nums">{countdown}</div>}
                    </>
                ) : (
                    <span className="text-muted">
                        {!box.reach
                            ? 'Restricted'
                            : box.state === 'stopped' || box.state === 'absent'
                              ? 'T3 off'
                              : !enabled || state === null
                                ? 'T3 unavailable'
                                : 'Checking T3…'}
                    </span>
                )}
                {box.state === 'running' && github.status?.threads && (
                    // A failed ask keeps the last answer, whose threads may no longer be live.
                    <ThreadLines
                        threads={
                            github.failed
                                ? { ...github.status.threads, stale: true, threads: [] }
                                : github.status.threads
                        }
                    />
                )}
                {box.state === 'running' && github.status?.activity && (
                    <Link
                        href={`/boxes/${box.machine}/stats`}
                        className="block text-inherit no-underline"
                        aria-label={`Agent statistics of ${box.machine}`}
                    >
                        <ActivityLines
                            activity={github.status.activity}
                            stale={github.failed || github.status.activity.stale}
                        />
                    </Link>
                )}
            </div>
            <div className="col-start-2 row-start-2 lg:col-start-auto lg:row-start-auto">
                <div className="font-medium tabular-nums">
                    <When at={box.launched_at} />
                </div>
                <Link href={log} className={`text-xs ${box.last_launch === 'failed' ? 'text-bad' : 'text-ok'}`}>
                    {box.last_launch === 'failed'
                        ? 'Failed · see log'
                        : box.last_launch === 'done'
                          ? 'Launched'
                          : 'Launch log'}
                </Link>
                {box.paired_at && (
                    <div className="text-xs text-muted">
                        Paired <When at={box.paired_at} />
                    </div>
                )}
            </div>
            <div className="col-span-2 lg:col-span-1">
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
    const [counts, setCounts] = useState(new Map<string, Counts>());
    const report = useCallback((machine: string, next: Counts | null) => {
        setCounts((previous) => {
            const updated = new Map(previous);
            if (next) updated.set(machine, next);
            else updated.delete(machine);
            return updated;
        });
    }, []);
    const totals = { waiting: 0, working: 0, connected: 0 };
    for (const row of counts.values()) {
        totals.waiting += row.waiting;
        totals.working += row.working;
        totals.connected += row.connected;
    }
    return (
        <section>
            <div className="mb-3 flex flex-wrap items-center justify-between gap-3 [&_h1]:mb-0">
                {heading}
                {boxes.length > 0 && (
                    <div className="flex flex-wrap gap-2 text-xs tabular-nums" aria-live="polite">
                        <span className={`rounded-full px-3 py-1.5 ${totals.waiting ? flame : 'bg-code'}`}>
                            <strong>{totals.waiting}</strong> waiting for you
                        </span>
                        <span className="rounded-full bg-code px-3 py-1.5">
                            <strong>{totals.working}</strong> working
                        </span>
                        <span className="rounded-full bg-code px-3 py-1.5">
                            <strong>{totals.connected}</strong> {totals.connected === 1 ? 'device' : 'devices'}{' '}
                            connected now
                        </span>
                    </div>
                )}
            </div>
            {children}
            {boxes.length > 0 && (
                <div className="mt-4 overflow-hidden rounded-xl border border-border">
                    <div className={`${columns} hidden bg-bg px-4 py-3 text-xs font-semibold text-muted lg:grid`}>
                        <span>Box</span>
                        <span>State</span>
                        <span>T3</span>
                        <span>Last launch</span>
                        <span>Actions</span>
                    </div>
                    {boxes.map((box) => (
                        <Row key={box.machine} box={box} from={from} report={report} />
                    ))}
                </div>
            )}
        </section>
    );
}
