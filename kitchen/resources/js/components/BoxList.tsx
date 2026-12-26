import { Link, router, usePage } from '@inertiajs/react';
import { memo, useEffect, useReducer, useState, type ReactNode } from 'react';

import useBoxStatus, { activity as activityOf, threads as threadsOf, usage as usageOf } from '@/hooks/useBoxStatus';
import useNow from '@/hooks/useNow';
import type { ListPage } from '@/types/boxes';
import type { HeldCard } from '@/types/dashboard';
import type { ActivityPoint, BoxActivity, BoxLinkTo, BoxUsage } from '@/types/lists';
import type { SharedProps } from '@/types/shared';
import BoxButtons, { RelaunchButton } from './BoxButtons';
import BoxChanges, { ChangesLine, type Confirm } from './BoxChanges';
import Age, { duration } from './Age';
import BoxIcon from './BoxIcon';
import { githubOf } from './cardGitHub';
import JobStateTag from './JobStateTag';
import KeepSheet from './KeepSheet';
import LinkToSelect from './LinkToSelect';
import Sparkline from './Sparkline';
import T3Sheet from './T3Sheet';
import ThreadLines from './ThreadLines';
import T3Version from './T3Version';
import useCardAction from './useCardAction';
import { ageMs, remaining, unavailable, UNAVAILABLE_AFTER_FAILURES, useT3, type T3 } from './useT3';
import When from './When';
import WorkProgress, { TargetBadge } from './WorkProgress';

const states = { running: 'Running', stopped: 'Stopped', absent: 'Not on Sandcastle', unknown: 'Unknown' };
const flame = 'bg-orange-500/15 text-orange-800 dark:text-orange-300';

/**
 * The Box's Link to on its launcher's card (ADR-0009): the choice, changeable here, and the
 * Workstation that links the Box now. Hidden when the person has no Workstation and the Box
 * follows the rules.
 */
function LinkToLine({ machine, link, from }: { machine: string; link: BoxLinkTo; from: ListPage }) {
    const workstations = usePage<SharedProps>().props.workstations ?? [];
    const [saving, setSaving] = useState(false);
    if (workstations.length === 0 && link.choice === 'auto') return null;
    return (
        <label className="flex flex-wrap items-center gap-2 text-xs text-muted">
            Link to
            <LinkToSelect
                value={link.choice}
                automatic={link.choice === 'auto' ? link.workstation : undefined}
                disabled={saving}
                className="mt-0 w-auto py-0.5 text-xs"
                onChange={(value) =>
                    router.put(
                        `/boxes/${machine}/link`,
                        { link_to: value, return: from },
                        {
                            preserveScroll: true,
                            onStart: () => setSaving(true),
                            onFinish: () => setSaving(false),
                        },
                    )
                }
            />
        </label>
    );
}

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

/** The numbers in one line, which opens to the graphs, the totals and the newest tool call and prompt. */
function Numbers({
    usage,
    activity,
    stats,
    machine,
}: {
    usage: BoxUsage | null | undefined;
    activity: BoxActivity | null | undefined;
    stats: string;
    machine: string;
}) {
    const newest = usage?.points[usage.points.length - 1];
    const errors = activity?.hour.tool_errors ?? 0;
    const stale = !!usage?.stale || !!activity?.stale;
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
                    {usage ? <UsageLines usage={usage} stale={usage.stale} /> : <span />}
                    {activity && <ActivityRates activity={activity} stale={activity.stale} />}
                </div>
                {activity && <ActivityLatest activity={activity} stale={activity.stale} />}
            </Link>
        </details>
    );
}

/** How old the card's T3 state is, by the Kitchen's age and this page's clock (#552), ticking, in the format of `Age`. */
function T3Age({ state }: { state: T3 }) {
    const now = useNow();
    const ms = ageMs(state, now);
    const at = new Date(now - ms).toISOString();
    return (
        <time dateTime={at} title={new Date(at).toLocaleString()} className="tabular-nums">
            {duration(ms / 1000)} ago
        </time>
    );
}

/** A status older than this shows its age: `pull_status::FRESH_SECONDS` on the Kitchen. */
const STATUS_OLD_MS = 20_000;

/** The age of the card's GitHub status once it is old, by the page's clock, so a status that is not asked again still ages. */
function StatusAge({ at }: { at: string }) {
    const now = useNow();
    if (now - new Date(at).getTime() < STATUS_OLD_MS) return null;

    return (
        <span
            className="ml-2 text-xs text-muted italic"
            title="The last status GitHub gave. The Kitchen asks GitHub again."
        >
            as of <Age at={at} /> ago
        </span>
    );
}

/** What the card shows of T3, as the state the T3 line and sheet read: the Kitchen's read, aged from when the card arrived. */
function t3State(box: HeldCard): T3 | null {
    if (box.t3?.state !== 'read') return null;
    const { devices, threads, unused_link, expires_at, observed_at, stale } = box.t3;
    return {
        devices,
        threads,
        unused_link,
        expires_at,
        links: null,
        observed_at,
        age_seconds: box.t3_age_seconds,
        received_at: box.received_at,
        stale,
    };
}

/** The card's samples and T3 threads, validated: the stream keeps these current (#567). */
function samplesOf(status: unknown) {
    const value = typeof status === 'object' && status !== null ? (status as Record<string, unknown>) : {};
    return {
        usage: usageOf(value.usage) ? value.usage : null,
        activity: activityOf(value.activity) ? value.activity : null,
        threads: threadsOf(value.threads) ? value.threads : null,
    };
}

/**
 * One Box as a card (#462): who and what on top, then its T3 and threads, its numbers, and its launch and buttons.
 * The card comes complete with the page, but for what GitHub says, and its stream keeps the Box's state, numbers, T3
 * and job current (#567). What GitHub says comes from `/boxes/{machine}/status` alone, asked at once and then as
 * step 1 asked it (`useBoxStatus`). An open T3 sheet reads T3 itself, and so does every card of a Kitchen without the
 * `t3-attention` tick (`ask`), as before step 2.
 */
const Card = memo(function Card({ box, from, expired }: { box: HeldCard; from: ListPage; expired: boolean }) {
    const [open, setOpen] = useState(false);
    const [keeping, setKeeping] = useState(false);
    // The relaunch dialog: `confirm` is set when a relaunch button opened it (#548).
    const [changes, setChanges] = useState<{ confirm: Confirm | null } | null>(null);
    const ask = (confirm: Confirm) => setChanges({ confirm });
    const [, tick] = useReducer((n: number) => n + 1, 0);
    const action = useCardAction(box.machine);
    const busy = action.busy || box.job?.state === 'queued' || box.job?.state === 'running';
    const enabled = box.reach && box.state === 'running' && !busy;
    // The sheet reads T3 itself while it is open, and so does the card when nothing read the Box for it (`ask`); neither
    // shows anything past the page's authorization deadline.
    const part = expired ? null : box.t3;
    const asks = part?.state === 'ask';
    const sheet = useT3(box.machine, enabled && (open || asks) && !expired, open);
    const state = enabled && !expired ? (asks ? (sheet.state ?? null) : t3State(box)) : null;
    const down =
        !enabled ||
        part?.state === 'unavailable' ||
        unavailable(state, Date.now()) ||
        (asks && (sheet.failures >= UNAVAILABLE_AFTER_FAILURES || (!state && sheet.failures > 0)));
    // An unavailable card counts no threads and no link: what it knows may be over.
    const live = down ? undefined : (state ?? undefined);
    const waiting = live?.threads.filter((t) => t.state === 'waiting').length ?? 0;
    const working = live?.threads.filter((t) => t.state === 'working').length ?? 0;
    const countdown = remaining(live, Date.now());
    const old = !!state && state.stale;
    const github = useBoxStatus(box.machine);
    const { status, stale } = github;
    const sampled = samplesOf(box.status);
    const { issueState, title, pulls, checkedAt, changes: relaunch } = githubOf(status, box);
    const running = box.state === 'running';
    const usage = running ? sampled.usage : null;
    const activity = running ? sampled.activity : null;
    // The threads are T3's: past the deadline the page hides them with the T3 part.
    const threads = running && !expired ? sampled.threads : null;
    const { noun } = box.target;
    const targetState =
        noun === 'pull request' ? (pulls[0]?.state ?? issueState) : noun === 'issue' ? issueState : null;
    // Before GitHub has answered once, "no pull request yet" would be a guess. A repository's Box may never make one.
    const progress = pulls.length > 0 || (noun === 'issue' && !!checkedAt);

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
                        {stale && (
                            <span
                                className="ml-2 text-xs text-muted italic"
                                title="GitHub did not answer, so this is the last status known."
                            >
                                stale
                                {status?.checked_at && (
                                    <>
                                        {' '}
                                        · as of <Age at={status.checked_at} /> ago
                                    </>
                                )}
                            </span>
                        )}
                        {!stale && status?.checked_at && <StatusAge at={status.checked_at} />}
                        {!stale && status?.refreshing && !status.checked_at && (
                            <span
                                className="ml-2 text-xs text-muted italic"
                                title="The Kitchen is asking GitHub for this Box's status."
                            >
                                checking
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
                {box.mine && box.link_to && <LinkToLine machine={box.machine} link={box.link_to} from={from} />}
                {box.keep && (
                    <div className="flex flex-wrap items-center gap-x-3 gap-y-1 text-xs">
                        {box.keep.kept && (
                            <span className="text-muted">
                                Kept in <a href={box.keep.kept.url}>{box.keep.kept.repository}</a>
                            </span>
                        )}
                        <button
                            type="button"
                            aria-haspopup="dialog"
                            title={
                                running
                                    ? "Keep the Box's work in a repository of yours"
                                    : 'Start the Box to keep its work'
                            }
                            className="rounded-md border border-accent bg-card px-2 py-1 text-xs font-semibold text-accent hover:bg-accent/10 disabled:cursor-not-allowed disabled:opacity-40"
                            disabled={!running || busy}
                            onClick={() => setKeeping(true)}
                        >
                            Keep this
                        </button>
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
                {state && !down ? (
                    <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
                        <span
                            className={`inline-flex items-center gap-1.5 rounded-full px-2.5 py-0.5 text-xs font-semibold ${waiting ? flame : 'bg-ok/10 text-ok'}`}
                        >
                            <span className="size-1.5 rounded-full bg-current" />
                            {waiting ? `${waiting} waiting for you` : working ? `${working} working` : 'All settled'}
                        </span>
                        <DeviceLine devices={state.devices} />
                        {countdown && <span className="text-xs font-medium text-accent tabular-nums">{countdown}</span>}
                        {old && (
                            <span className="text-xs text-muted italic" title="T3 did not answer the last read.">
                                as of <T3Age state={state} />
                            </span>
                        )}
                    </div>
                ) : (
                    <div className="text-xs text-muted">
                        {!box.reach ? (
                            'Restricted'
                        ) : box.state === 'stopped' || box.state === 'absent' ? (
                            'T3 off'
                        ) : part?.state === 'checking' ? (
                            'T3: checking…'
                        ) : down ? (
                            <>
                                T3 unavailable
                                {state && (
                                    <>
                                        {' '}
                                        · last read <T3Age state={state} />
                                    </>
                                )}
                            </>
                        ) : (
                            'Checking T3…'
                        )}
                    </div>
                )}
                {threads?.t3 && !(box.reach && down) && <T3Version versions={threads.t3} />}
                {relaunch && !box.target.link && (
                    <ChangesLine changes={relaunch} open={() => setChanges({ confirm: null })} />
                )}
                <RelaunchButton box={box} t3={threads?.t3 ?? null} busy={busy} from={from} ask={ask} act={action.act} />
                {threads && <ThreadLines threads={threads} />}
            </section>

            {(usage || activity) && <Numbers usage={usage} activity={activity} stats={stats} machine={box.machine} />}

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
                    ask={ask}
                    act={action.act}
                    open={() => {
                        sheet.reset();
                        setOpen(true);
                    }}
                />
            </div>
            {action.pending?.phase === 'failed' && (
                <p role="alert" className="flex items-start justify-between gap-2 text-xs text-bad">
                    <span>{action.pending.message}</span>
                    <button type="button" aria-label="Close" className="px-1.5 py-0" onClick={action.dismiss}>
                        ×
                    </button>
                </p>
            )}
            {open && enabled && !expired && (
                <T3Sheet
                    id={box.id}
                    machine={box.machine}
                    countdown={remaining(sheet.state, Date.now()) ?? countdown}
                    t3={sheet}
                    close={() => {
                        setOpen(false);
                        sheet.reset();
                    }}
                />
            )}
            {keeping && box.keep && (
                <KeepSheet id={box.id} machine={box.machine} offer={box.keep} close={() => setKeeping(false)} />
            )}
            {changes && <BoxChanges box={box} confirm={changes.confirm} busy={busy} close={() => setChanges(null)} />}
        </article>
    );
});

export default function BoxList({
    boxes,
    from,
    expired,
    heading,
    children,
}: {
    boxes: HeldCard[];
    from: ListPage;
    /** Past the page's authorization deadline: the T3 parts are hidden until a new frame. */
    expired: boolean;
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
                        <Card key={box.machine} box={box} from={from} expired={expired} />
                    ))}
                </div>
            )}
        </section>
    );
}
