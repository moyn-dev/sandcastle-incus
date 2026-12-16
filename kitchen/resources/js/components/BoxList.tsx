import { Link } from '@inertiajs/react';
import { useCallback, useEffect, useReducer, useState, type ReactNode } from 'react';

import useBoxStatus from '@/hooks/useBoxStatus';
import type { ListPage } from '@/types/boxes';
import type { BoxUsage, ListedBox, PullStatus } from '@/types/lists';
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
                    <UsageLines usage={github.status.usage} stale={github.failed || github.status.usage.stale} />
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
