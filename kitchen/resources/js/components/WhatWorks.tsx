import { Link, router, usePage } from '@inertiajs/react';
import type { ReactNode } from 'react';

import { AGENT_LABELS, cost, duration } from '@/components/SessionExplorer';
import When from '@/components/When';
import type { Dimension, Reading, Stage, TaskNumbers, TaskView } from '@/types/tasks';

const DEFAULT_WEEKS = 8;

const DIMENSIONS: Record<Dimension, string> = {
    effort: 'Effort',
    agent: 'Agent',
    model: 'Model',
    plan: 'Plan or default',
    permission: 'Permission',
    via: 'Direct or T3',
    size: 'Task size',
};

const STAGES: Record<Stage, string> = {
    launched: 'Launched',
    committed: 'Committed',
    pull_opened: 'PR opened',
    checks_green: 'Checks green',
    merged: 'Merged',
};

type Choice = 'weeks' | 'task_repo' | 'task_agent' | 'task_size' | 'compare';

/** The choices that differ from the page's own, as its query string names them. */
export function taskQuery(view: TaskView): Record<string, string> {
    const chosen: Record<Choice, string | null> = {
        weeks: view.weeks === DEFAULT_WEEKS ? null : String(view.weeks),
        task_repo: view.repository,
        task_agent: view.agent,
        task_size: view.size,
        compare: view.compare === 'effort' ? null : view.compare,
    };
    return Object.fromEntries(Object.entries(chosen).filter((entry): entry is [string, string] => entry[1] !== null));
}

function share(part: number, of: number): string {
    return of === 0 ? '–' : `${Math.round((100 * part) / of)}%`;
}

function count(n: number, one: string, many = `${one}s`): string {
    return `${n} ${n === 1 ? one : many}`;
}

function Card({ title, note, children }: { title: string; note?: ReactNode; children: ReactNode }) {
    return (
        <section className="min-w-0 rounded-xl border border-border bg-card p-4">
            <h3 className="font-bold">{title}</h3>
            {note && <p className="mt-0.5 mb-3 text-xs text-muted">{note}</p>}
            {children}
        </section>
    );
}

function Tile({ value, label, note }: { value: string | null; label: string; note: string }) {
    return (
        <div className="min-w-0 rounded-xl border border-border bg-card p-4">
            <strong className={`block tabular-nums ${value === null ? 'text-base text-muted' : 'text-2xl'}`}>
                {value ?? 'not available'}
            </strong>
            <span className="block text-sm">{label}</span>
            <span className="block text-xs text-muted">{note}</span>
        </div>
    );
}

function Tiles({ numbers: n }: { numbers: TaskNumbers }) {
    const over = (known: number) => (known === n.tasks ? '' : ` Known for ${known} of ${n.tasks} tasks.`);
    return (
        <div className="my-4 grid grid-cols-1 gap-3 min-[480px]:grid-cols-2 lg:grid-cols-4">
            <Tile
                value={n.tasks === 0 ? null : share(n.merged, n.tasks)}
                label="of tasks merged"
                note={`${n.merged} of ${count(n.tasks, 'task')}.`}
            />
            <Tile
                value={n.tested_known === 0 ? null : share(n.tested, n.tested_known)}
                label="ran tests or checks after the last edit"
                note={
                    n.tested_known === 0
                        ? 'No task says so.'
                        : `${n.tested} of the ${count(n.tested_known, 'task')} that say so${n.tests_failed > 0 ? `, ${n.tests_failed} with a failed test` : ''}${n.tests_unproven > 0 ? `, ${n.tests_unproven} with an unknown result` : ''}. ${n.tasks === n.tested_known ? '' : `Not known for ${n.tasks - n.tested_known}.`}`
                }
            />
            <Tile
                value={n.working_seconds_per_merged === null ? null : duration(n.working_seconds_per_merged)}
                label="working time per merged task"
                note={`${n.working_known === 0 ? '' : 'Includes the work on tasks that were not merged.'}${over(n.working_known)}`}
            />
            <Tile
                value={n.waiting_seconds_per_task === null ? null : duration(n.waiting_seconds_per_task)}
                label="waiting for a person, per task"
                note={`${n.waiting_seconds === null ? '' : `${duration(n.waiting_seconds)} in all.`}${over(n.waiting_known)}`}
            />
        </div>
    );
}

/** One labelled bar, `part` of `whole` long. */
function Bar({ label, part, whole, value }: { label: ReactNode; part: number; whole: number; value: ReactNode }) {
    return (
        <li className="my-2 grid grid-cols-[1fr_5.5rem] items-center gap-x-2.5 text-sm sm:grid-cols-[9rem_1fr_5.5rem]">
            <span className="col-span-2 min-w-0 break-words sm:col-span-1">{label}</span>
            <span className="h-3.5">
                <span
                    className="block h-full rounded-r bg-accent"
                    style={{ width: whole === 0 ? 0 : `${(100 * part) / whole}%` }}
                />
            </span>
            <span className="tabular-nums">{value}</span>
        </li>
    );
}

function Funnel({ view }: { view: TaskView }) {
    const { stages, from_github, from_sessions, checks_unknown } = view.funnel;
    const { tasks } = view.numbers;
    return (
        <Card title="Where tasks stop" note="Tasks that reached each stage">
            <ul className="m-0 list-none p-0">
                {stages.map((row) => (
                    <Bar
                        key={row.stage}
                        label={STAGES[row.stage]}
                        part={row.tasks}
                        whole={tasks}
                        value={
                            <>
                                {row.tasks} <span className="text-muted">· {share(row.tasks, tasks)}</span>
                            </>
                        }
                    />
                ))}
            </ul>
            <p className="mb-0 text-xs text-muted">
                GitHub told the outcome of {count(from_github, 'task')}.
                {from_sessions > 0 &&
                    ` For ${from_sessions} more with a pull request, only what their sessions recorded counts.`}
                {checks_unknown > 0 &&
                    ` The checks of ${count(checks_unknown, 'task')} are not known, so they may be green.`}
            </p>
        </Card>
    );
}

function Trend({ weeks }: { weeks: TaskView['trend'] }) {
    const x = (i: number) => (weeks.length > 1 ? (100 * i) / (weeks.length - 1) : 50);
    const y = (week: TaskView['trend'][number]) => 100 - (100 * week.merged) / week.tasks;
    let path = '';
    let drawing = false;
    weeks.forEach((week, i) => {
        if (week.tasks === 0) {
            drawing = false;
            return;
        }
        path += `${drawing ? 'L' : 'M'}${x(i)} ${y(week)}`;
        drawing = true;
    });
    const name = (i: number) => (i === weeks.length - 1 ? 'now' : `−${weeks.length - 1 - i}w`);
    const told = weeks.map((week, i) => `${name(i)}: ${week.merged} of ${count(week.tasks, 'task')} merged`);
    return (
        <Card
            title="Share of tasks merged, by week"
            note="A task counts in the week its newest session started. Tasks of the newest weeks may still be merged."
        >
            <div role="img" aria-label={told.join('; ')} className="pt-3 pr-5 pl-12 text-[11px] text-muted">
                <div className="relative h-36">
                    {[0, 50, 100].map((tick) => (
                        <div
                            key={tick}
                            className="absolute inset-x-0 border-t border-border"
                            style={{ top: `${100 - tick}%` }}
                        >
                            <span className="absolute -top-2 -left-12">{tick}%</span>
                        </div>
                    ))}
                    <svg
                        viewBox="0 0 100 100"
                        preserveAspectRatio="none"
                        className="absolute inset-0 size-full overflow-visible"
                    >
                        <path
                            d={path}
                            fill="none"
                            className="stroke-accent"
                            strokeWidth={2}
                            vectorEffect="non-scaling-stroke"
                        />
                    </svg>
                    {weeks.map(
                        (week, i) =>
                            week.tasks > 0 && (
                                <span
                                    key={week.from}
                                    title={told[i]}
                                    className="absolute size-2.5 -translate-1/2 rounded-full border-2 border-card bg-accent"
                                    style={{ left: `${x(i)}%`, top: `${y(week)}%` }}
                                />
                            ),
                    )}
                </div>
                <div className="relative mt-2 h-8 tabular-nums">
                    {weeks.map((week, i) => (
                        <span
                            key={week.from}
                            className="absolute -translate-x-1/2 text-center leading-tight whitespace-nowrap"
                            style={{ left: `${x(i)}%` }}
                        >
                            {name(i)}
                            <br />
                            {week.tasks === 0 ? '–' : `${week.merged}/${week.tasks}`}
                        </span>
                    ))}
                </div>
            </div>
        </Card>
    );
}

function Comparison({ view, choose }: { view: TaskView; choose: (name: Choice, value: string) => void }) {
    const known = (n: number, tasks: number) =>
        n > 0 && n < tasks && <div className="text-xs text-muted">of {count(n, 'task')}</div>;
    return (
        <section className="my-4 rounded-xl border border-border bg-card p-4">
            <div className="flex flex-wrap items-center justify-between gap-2">
                <h3 className="font-bold">Compare modes</h3>
                <label className="m-0 flex items-center gap-2 text-xs text-muted">
                    <span className="whitespace-nowrap">Compare by</span>
                    <select
                        value={view.compare}
                        onChange={(event) => choose('compare', event.target.value)}
                        className="mt-0 w-auto text-sm"
                    >
                        {Object.entries(DIMENSIONS).map(([value, label]) => (
                            <option key={value} value={value}>
                                {label}
                            </option>
                        ))}
                    </select>
                </label>
            </div>
            {view.compare_size && (
                <p className="rounded-lg bg-code px-3 py-2 text-sm">
                    These groups mix task sizes. A large task often gets a higher effort and is merged less often, so a
                    difference may come from the task and not from the mode.{' '}
                    <button
                        type="button"
                        className="border-none bg-transparent p-0 font-normal text-accent underline"
                        onClick={() => choose('task_size', view.compare_size!)}
                    >
                        Compare {view.compare_size} tasks only
                    </button>
                </p>
            )}
            {view.compare === 'permission' && (
                <p className="text-xs text-muted">
                    Each agent has its own words for permissions. The same word of two agents is not the same
                    permission.
                </p>
            )}
            <div className="overflow-x-auto">
                <table className="my-2 text-sm">
                    <thead>
                        <tr>
                            <th>{DIMENSIONS[view.compare]}</th>
                            <th className="text-right">Tasks</th>
                            <th className="text-right">Merged</th>
                            <th className="text-right">Tested last edit</th>
                            <th className="text-right">Working time per merged</th>
                            <th className="text-right">Cost per merged</th>
                            <th className="text-right">Interruptions</th>
                        </tr>
                    </thead>
                    <tbody className="tabular-nums">
                        {view.comparison.map((group) => (
                            <tr key={`${group.is_value}${group.label}`} className={group.few ? 'text-muted' : ''}>
                                <td>
                                    <span className={group.is_value ? 'font-semibold' : 'italic'}>
                                        {group.label === 'unknown' && !group.is_value ? 'not available' : group.label}
                                    </span>
                                    {group.few && <div className="text-xs">too few to compare</div>}
                                </td>
                                <td className="text-right">{group.tasks}</td>
                                <td className="text-right">
                                    {share(group.merged, group.tasks)}
                                    <span className="block text-xs text-muted">
                                        {group.merged} of {group.tasks}
                                    </span>
                                </td>
                                <td className="text-right">
                                    {group.tested_known === 0 ? (
                                        '–'
                                    ) : (
                                        <span className={group.tested_known < view.few_tasks ? 'text-muted' : ''}>
                                            {share(group.tested, group.tested_known)}
                                            <span className="block text-xs text-muted">
                                                {group.tested} of {group.tested_known} known
                                            </span>
                                        </span>
                                    )}
                                </td>
                                <td className="text-right">
                                    {group.working_seconds_per_merged === null
                                        ? '–'
                                        : duration(group.working_seconds_per_merged)}
                                    {known(group.working_known, group.tasks)}
                                </td>
                                <td className="text-right">
                                    {cost(group.cost_usd_per_merged)}
                                    {known(group.priced, group.tasks)}
                                </td>
                                <td className="text-right">
                                    {group.interruptions_per_task?.toFixed(1) ?? '–'}
                                    {known(group.interruptions_known, group.tasks)}
                                </td>
                            </tr>
                        ))}
                    </tbody>
                </table>
            </div>
            <p className="mb-0 text-xs text-muted">
                A group with fewer than {view.few_tasks} tasks is marked, and a share of fewer is grey. A small line
                under a number says how many tasks it is from, when not all of them know it. A task whose sessions
                differ is “mixed”. Time and cost include the tasks that were not merged. Costs are estimates from list
                prices, over the tasks with a price.
            </p>
        </section>
    );
}

function flag(flag: Reading['flags'][number]): string {
    const times = (n: number) => (n === 1 ? 'once' : `${n} times`);
    switch (flag.rule) {
        case 'loop':
            return `Looped ${times(flag.times)}`;
        case 'untested_finish':
            return flag.tested === 'failed' ? 'Finished on a failed test' : 'Finished without testing';
        case 'cache_rebuild':
            return `Cache rebuilt ${times(flag.times)}`;
    }
}

function target(reading: Reading): string {
    return `${reading.repository}${reading.target_kind === 'pull' ? ' PR ' : ''}#${reading.target_number}`;
}

/** The Statistics page's answer to "what works?": how far tasks come, how the modes compare, what keeps failing. */
export default function WhatWorks({ view }: { view: TaskView }) {
    const { url } = usePage();
    // Everything else in the query string stays: the sessions' filters and the Boxes' range.
    const choose = (name: Choice, value: string) => {
        const query = Object.fromEntries(new URLSearchParams(url.split('?')[1] ?? ''));
        delete query[name];
        if (value !== '') query[name] = value;
        router.get('/stats', query, { preserveScroll: true, preserveState: true });
    };
    const select = (name: Choice, label: string, value: string, options: [string, string][]) => (
        <label className="m-0 min-w-0 text-xs text-muted">
            {label}
            <select value={value} onChange={(event) => choose(name, event.target.value)} className="w-auto text-sm">
                {options.map(([option, text]) => (
                    <option key={option} value={option}>
                        {text}
                    </option>
                ))}
            </select>
        </label>
    );
    const named = (values: string[], chosen: string | null): [string, string][] => [
        ['', 'All'],
        // A choice from a shared link stays visible when nothing in the range has it.
        ...[...values, ...(chosen && !values.includes(chosen) ? [chosen] : [])].map((value): [string, string] => [
            value,
            value === 'unknown' ? 'not available' : value,
        ]),
    ];
    const most = Math.max(0, ...view.calls.map((call) => call.failures));
    const empty = view.numbers.tasks === 0;

    return (
        <section aria-labelledby="works-heading">
            <h2 id="works-heading">What works?</h2>
            <div className="flex flex-wrap items-end gap-3">
                {select(
                    'weeks',
                    'Range',
                    String(view.weeks),
                    view.week_choices.map((weeks) => [String(weeks), `Last ${weeks} weeks`]),
                )}
                {select('task_repo', 'Repository', view.repository ?? '', named(view.repositories, view.repository))}
                {select('task_agent', 'Agent', view.agent ?? '', named(view.agents, view.agent))}
                {select('task_size', 'Task size', view.size ?? '', named(view.sizes, view.size))}
                <span className="pb-2 text-sm text-muted">{count(view.numbers.tasks, 'task')}</span>
            </div>
            <p className="text-xs text-muted">
                A task is an issue or a pull request. Its size is the lines its pull request changes: small up to{' '}
                {view.small_lines}, medium up to {view.medium_lines}. Without a pull request it has none, so a chosen
                size leaves out the tasks that stopped before one.{' '}
                {view.repository_sessions === 0
                    ? 'Boxes launched for a whole repository are not counted.'
                    : `${count(view.repository_sessions, 'session')} of Boxes launched for a whole repository ${view.repository_sessions === 1 ? 'is' : 'are'} not counted here.`}
            </p>
            {view.counts_others && (
                <p className="text-xs text-muted">
                    The numbers, the stages and the weeks also count shared Boxes that you cannot see. With a filter,
                    and in the comparison and the lists, only the Boxes that you see count.
                </p>
            )}
            {view.github_failed && (
                <p role="alert" className="text-sm text-bad">
                    GitHub did not answer, so for some repositories only what the sessions recorded counts.
                </p>
            )}
            {view.unread > 0 && (
                <p role="status" className="rounded-lg border border-border bg-code px-3 py-2 text-sm">
                    The Kitchen has not read {view.unread} of {count(view.archives, 'archive')} yet. Their sessions are
                    missing below, or parts of them show as not available. This page fills in as it reads them.
                </p>
            )}
            {empty ? (
                <p className="text-muted">
                    {view.unread > 0 ? 'No task has been read yet with these filters.' : 'No task matches.'}
                </p>
            ) : (
                <>
                    <Tiles numbers={view.numbers} />
                    <div className="grid gap-4 lg:grid-cols-2">
                        <Funnel view={view} />
                        <Trend weeks={view.trend} />
                    </div>
                    <Comparison view={view} choose={choose} />
                    <div className="grid gap-4 lg:grid-cols-2">
                        <Card
                            title="What fails most"
                            note="Failed calls of these tasks’ sessions in the range, each repository apart. A candidate for a fix in the setup or in CLAUDE.md."
                        >
                            {view.calls.length === 0 ? (
                                <p className="text-sm text-muted">
                                    {view.unread > 0 ? 'Not read yet.' : 'No call failed.'}
                                </p>
                            ) : (
                                <ul className="m-0 list-none p-0">
                                    {view.calls.map((call) => (
                                        <Bar
                                            key={`${call.repository} ${call.name}`}
                                            label={
                                                <>
                                                    <code>{call.name}</code>
                                                    <span className="block text-xs text-muted">{call.repository}</span>
                                                </>
                                            }
                                            part={call.failures}
                                            whole={most}
                                            value={
                                                <>
                                                    {call.failures} <span className="text-muted">of {call.calls}</span>
                                                </>
                                            }
                                        />
                                    ))}
                                </ul>
                            )}
                        </Card>
                        <Card title="Sessions worth reading" note="Flagged by a rule, not picked at random">
                            {view.reading.length === 0 ? (
                                <p className="text-sm text-muted">
                                    {view.unread > 0 ? 'Not read yet.' : 'No rule flagged a session.'}
                                </p>
                            ) : (
                                <ul className="m-0 list-none divide-y divide-border p-0 text-sm">
                                    {view.reading.map((row) => (
                                        <li key={row.id} className="py-2">
                                            <Link href={row.href} className="font-semibold break-words">
                                                {row.title ?? '(no title)'}
                                            </Link>
                                            <div>{row.flags.map(flag).join(' · ')}</div>
                                            <div className="text-xs text-muted">
                                                {AGENT_LABELS[row.agent]} · {target(row)} ·{' '}
                                                {STAGES[row.stage].replace(/^[A-Z](?=[a-z])/, (c) => c.toLowerCase())}
                                                {row.started_at && (
                                                    <>
                                                        {' · '}
                                                        <When at={row.started_at} />
                                                    </>
                                                )}
                                            </div>
                                        </li>
                                    ))}
                                </ul>
                            )}
                        </Card>
                    </div>
                </>
            )}
        </section>
    );
}
