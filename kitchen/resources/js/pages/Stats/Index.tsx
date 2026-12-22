import { Link } from '@inertiajs/react';
import { useMemo, useState } from 'react';

import RangeSwitcher from '@/components/RangeSwitcher';
import RebuildList from '@/components/RebuildList';
import SessionExplorer from '@/components/SessionExplorer';
import WhatWorks, { taskQuery } from '@/components/WhatWorks';
import { bytes, compact, percent } from '@/components/statsFormat';
import When from '@/components/When';
import AppLayout from '@/layouts/AppLayout';
import type { StatsIndexPage, StatsRow } from '@/types/stats';

type SortKey = 'cpu' | 'memory' | 'io' | 'tokens' | 'errors';

const sorts: { key: SortKey; label: string; value: (row: StatsRow) => number | null }[] = [
    { key: 'cpu', label: 'CPU', value: (r) => r.cpu_percent },
    { key: 'memory', label: 'Memory', value: (r) => r.memory_bytes },
    { key: 'io', label: 'I/O', value: (r) => r.io_bytes },
    { key: 'tokens', label: 'Tokens', value: (r) => r.tokens },
    { key: 'errors', label: 'Errors', value: (r) => r.tool_errors },
];

export default function Index({
    tasks,
    range,
    ranges,
    everyone,
    boxes,
    models,
    agents,
    others,
    github_error,
    sessions,
    filters,
    agent_names,
    storage_bytes,
    rebuilds,
}: StatsIndexPage) {
    const [sort, setSort] = useState<SortKey>('tokens');
    const sorted = useMemo(() => {
        const value = sorts.find((s) => s.key === sort)!.value;
        // A Box without a value sorts last, never as zero.
        return [...boxes].sort((a, b) => (value(b) ?? -1) - (value(a) ?? -1));
    }, [boxes, sort]);
    const busiest = useMemo(() => [...boxes].sort((a, b) => b.tokens - a.tokens).slice(0, 5), [boxes]);

    return (
        <AppLayout wide>
            <h1>Statistics</h1>
            <p className="text-muted">
                Your Boxes and the Boxes of repositories you can read.
                {everyone && ' The totals below also count the Boxes shared with others that you cannot see.'}
            </p>
            {github_error && (
                <p role="alert" className="text-bad">
                    {github_error}
                </p>
            )}

            <WhatWorks view={tasks} />

            <h2 className="mt-10">Usage of the Boxes</h2>
            <div className="mb-4">
                <RangeSwitcher path="/stats" range={range} ranges={ranges} keep={taskQuery(tasks)} />
            </div>

            <h2>Busiest Boxes</h2>
            {busiest.length === 0 ? (
                <p className="text-muted">No Box.</p>
            ) : (
                <ol className="tabular-nums">
                    {busiest.map((row) => (
                        <li key={row.machine}>
                            <Link href={row.href}>{row.machine}</Link> &middot; {compact(row.tokens)} tokens
                        </li>
                    ))}
                </ol>
            )}

            <h2>Boxes</h2>
            {boxes.length === 0 ? (
                <p className="text-muted">No Box to show.</p>
            ) : (
                <table>
                    <thead>
                        <tr>
                            <th>Box</th>
                            {sorts.map((s) => (
                                <th key={s.key} aria-sort={sort === s.key ? 'descending' : 'none'}>
                                    <button type="button" className="font-semibold" onClick={() => setSort(s.key)}>
                                        {s.label}
                                        {sort === s.key ? ' ↓' : ''}
                                    </button>
                                </th>
                            ))}
                            <th>Last sample</th>
                        </tr>
                    </thead>
                    <tbody className="tabular-nums">
                        {sorted.map((row) => (
                            <tr key={row.machine}>
                                <td className="max-w-xs">
                                    <Link href={row.href} className="font-mono font-semibold">
                                        {row.box_id && <span className="mr-1 text-accent">{row.box_id}</span>}
                                        {row.machine}
                                    </Link>
                                    {row.state === 'deleted' && (
                                        <span className="ml-2 text-xs text-muted">deleted</span>
                                    )}
                                    {row.title && <div className="truncate text-xs text-muted">{row.title}</div>}
                                    {!row.mine && row.launcher && (
                                        <div className="text-xs text-muted">by {row.launcher}</div>
                                    )}
                                </td>
                                <td>{percent(row.cpu_percent)}</td>
                                <td>
                                    {row.memory_bytes === null
                                        ? '–'
                                        : row.memory_limit_bytes
                                          ? `${bytes(row.memory_bytes)} / ${bytes(row.memory_limit_bytes)}`
                                          : bytes(row.memory_bytes)}
                                </td>
                                <td>{bytes(row.io_bytes)}</td>
                                <td>{compact(row.tokens)}</td>
                                <td className={row.tool_errors > 0 ? 'text-bad' : ''}>{compact(row.tool_errors)}</td>
                                <td className={row.stale ? 'text-muted italic' : ''}>
                                    {row.sampled_at ? (
                                        <>
                                            <When at={row.sampled_at} />
                                            {row.stale && ' · stale'}
                                        </>
                                    ) : (
                                        'none'
                                    )}
                                </td>
                            </tr>
                        ))}
                    </tbody>
                </table>
            )}

            {others > 0 && (
                <p className="text-muted">
                    and {others} more {others === 1 ? 'Box' : 'Boxes'} you cannot see, counted in the totals
                </p>
            )}

            <h2>Tokens by agent</h2>
            {agents.length === 0 ? (
                <p className="text-muted">No agent activity in this range.</p>
            ) : (
                <table>
                    <thead>
                        <tr>
                            <th>Agent</th>
                            <th>Input</th>
                            <th>Output</th>
                            <th>Cached</th>
                            <th>Tool calls</th>
                            <th>Errors</th>
                        </tr>
                    </thead>
                    <tbody className="tabular-nums">
                        {agents.map((a) => (
                            <tr key={a.agent}>
                                <td className="font-semibold">{a.agent}</td>
                                <td>{compact(a.input_tokens)}</td>
                                <td>{compact(a.output_tokens)}</td>
                                <td>{compact(a.cached_tokens)}</td>
                                <td>{compact(a.tool_calls)}</td>
                                <td className={a.tool_errors > 0 ? 'text-bad' : ''}>{compact(a.tool_errors)}</td>
                            </tr>
                        ))}
                    </tbody>
                </table>
            )}

            <h2>Tokens by model</h2>
            {models.length === 0 ? (
                <p className="text-muted">No model usage in this range.</p>
            ) : (
                <table>
                    <thead>
                        <tr>
                            <th>Agent</th>
                            <th>Model</th>
                            <th>Input</th>
                            <th>Output</th>
                            <th>Cached</th>
                        </tr>
                    </thead>
                    <tbody className="tabular-nums">
                        {models.map((m) => (
                            <tr key={`${m.agent}/${m.model}`}>
                                <td>{m.agent}</td>
                                <td className="font-mono">{m.model}</td>
                                <td>{compact(m.input_tokens)}</td>
                                <td>{compact(m.output_tokens)}</td>
                                <td>{compact(m.cached_tokens)}</td>
                            </tr>
                        ))}
                    </tbody>
                </table>
            )}

            <SessionExplorer
                listing={sessions}
                filters={filters}
                agents={agent_names}
                keep={taskQuery(tasks)}
                range={range}
                storageBytes={storage_bytes}
            />

            <RebuildList listing={rebuilds} />

            <p className="mt-6">
                <Link href="/">Back to the Dashboard</Link>
            </p>
        </AppLayout>
    );
}
