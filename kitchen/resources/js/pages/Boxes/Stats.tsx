import { Link } from '@inertiajs/react';
import type { ReactNode } from 'react';

import RangeSwitcher from '@/components/RangeSwitcher';
import { color, Legend, LineChart, StackedBars } from '@/components/StatsChart';
import { bytes, compact, percent, rate, stepLabel } from '@/components/statsFormat';
import When from '@/components/When';
import usePollWhile from '@/hooks/usePollWhile';
import AppLayout from '@/layouts/AppLayout';
import type { BoxStatsPage } from '@/types/stats';

function Chart({ title, note, children }: { title: string; note?: string; children: ReactNode }) {
    return (
        <section className="mb-6">
            <h3 className="mb-1 flex items-baseline gap-2">
                {title}
                {note && <span className="text-xs font-normal text-muted">{note}</span>}
            </h3>
            {children}
        </section>
    );
}

export default function Stats({
    machine,
    box_id,
    title,
    target,
    state,
    archive,
    reach,
    range,
    ranges,
    step_seconds,
    stats,
    set_aside,
}: BoxStatsPage) {
    usePollWhile(state === 'live', ['stats']);

    const { buckets, totals } = stats;
    const times = buckets.map((b) => b.at);
    const per = `per ${stepLabel(step_seconds)}`;
    const limit = stats.memory_limit_bytes;
    const names = [...new Set(buckets.flatMap((b) => Object.keys(b.tokens ?? {})))].sort();
    const noSample = stats.sampled_at === null;

    return (
        <AppLayout wide>
            <h1>
                {box_id && <span className="text-accent">{box_id} </span>}
                {machine} <span className="text-base font-normal text-muted">statistics</span>
            </h1>
            <p>
                <a href={target.github_url}>{target.label}</a>
                {title && <> &middot; {title}</>}
                {state === 'deleted' && <> &middot; deleted</>} &middot;{' '}
                <Link href={`/stats?box=${box_id ?? machine}`}>Its agent sessions</Link>
            </p>
            {set_aside.map((capture) => (
                <p key={capture.file} className="text-sm text-bad">
                    A capture of this Box could not be read, <When at={capture.at} />: {capture.why}. It is kept as it
                    is in <span className="font-mono">archives/{capture.file}</span>, and captures go on in a new one.
                </p>
            ))}
            <div className="mb-4 flex flex-wrap items-center justify-between gap-3">
                <RangeSwitcher path={`/boxes/${machine}/stats`} range={range} ranges={ranges} />
                <span className="text-xs text-muted">
                    {new Date(stats.from).toLocaleString()} to {new Date(stats.to).toLocaleString()}
                </span>
            </div>
            {noSample ? (
                <p role="status" className="rounded-lg bg-code px-3 py-2 text-sm text-muted">
                    The Kitchen has no sample of this Box in this range.
                </p>
            ) : (
                stats.stale &&
                state === 'live' && (
                    <p role="status" className="rounded-lg bg-code px-3 py-2 text-sm text-muted">
                        The newest sample is old, so sampling may have failed since. Last sample{' '}
                        <When at={stats.sampled_at as string} />.
                    </p>
                )
            )}

            <div className="my-4 flex flex-wrap gap-2 text-xs tabular-nums">
                {[
                    `CPU ${percent(totals.cpu_percent)}`,
                    `memory ${totals.memory_bytes === null ? '–' : bytes(totals.memory_bytes)}`,
                    `${compact(totals.tokens)} tokens`,
                    `${compact(totals.tool_calls)} tool calls`,
                    `${compact(totals.tool_errors)} errors`,
                    `${compact(totals.prompts)} prompts`,
                    `disk ${bytes(totals.disk_read_bytes)} read, ${bytes(totals.disk_write_bytes)} written`,
                    `network ${bytes(totals.net_rx_bytes)} in, ${bytes(totals.net_tx_bytes)} out`,
                ].map((text) => (
                    <span key={text} className="rounded-full bg-code px-3 py-1.5">
                        {text}
                    </span>
                ))}
            </div>

            <div className="grid gap-x-8 lg:grid-cols-2">
                <Chart title="CPU" note="% of the allowance">
                    <LineChart
                        label="CPU as a share of the allowance"
                        times={times}
                        max={100}
                        format={(n) => `${Math.round(n)}%`}
                        series={[{ name: 'CPU', values: buckets.map((b) => b.cpu_percent), color: color(0) }]}
                    />
                </Chart>
                <Chart
                    title="Memory"
                    note={`band is min to max${stats.memory_peak_bytes === null ? '' : `, peak ${bytes(stats.memory_peak_bytes)}`}${limit ? `, limit ${bytes(limit)} (dashed)` : ''}`}
                >
                    <LineChart
                        label="Memory against its limit"
                        times={times}
                        limit={limit}
                        format={bytes}
                        band={{
                            min: buckets.map((b) => b.memory_min_bytes),
                            max: buckets.map((b) => b.memory_max_bytes),
                        }}
                        series={[
                            { name: 'memory', values: buckets.map((b) => b.memory_bytes), color: color(0) },
                            ...(stats.memory_peak_bytes === null
                                ? []
                                : [
                                      {
                                          name: 'peak',
                                          values: buckets.map(() => stats.memory_peak_bytes),
                                          color: color(7),
                                      },
                                  ]),
                        ]}
                    />
                </Chart>
                <Chart title="Disk" note="read and written a second">
                    <LineChart
                        label="Disk read and write rates"
                        times={times}
                        format={rate}
                        series={[
                            { name: 'read', values: buckets.map((b) => b.disk_read_bps), color: color(0) },
                            { name: 'write', values: buckets.map((b) => b.disk_write_bps), color: color(2) },
                        ]}
                    />
                    <Legend
                        items={[
                            { name: 'read', color: color(0) },
                            { name: 'write', color: color(2) },
                        ]}
                    />
                </Chart>
                <Chart title="Network" note="received and sent a second">
                    <LineChart
                        label="Network receive and transmit rates"
                        times={times}
                        format={rate}
                        series={[
                            { name: 'received', values: buckets.map((b) => b.net_rx_bps), color: color(1) },
                            { name: 'sent', values: buckets.map((b) => b.net_tx_bps), color: color(3) },
                        ]}
                    />
                    <Legend
                        items={[
                            { name: 'received', color: color(1) },
                            { name: 'sent', color: color(3) },
                        ]}
                    />
                </Chart>
                <Chart title="Tokens" note={`${per}, by agent and model`}>
                    <StackedBars
                        label={`Tokens ${per} by agent and model`}
                        times={times}
                        format={compact}
                        names={names}
                        stacks={buckets.map((b) => b.tokens)}
                    />
                    <Legend items={names.map((name, i) => ({ name, color: color(i) }))} />
                </Chart>
                <Chart title="Tool calls and errors" note={per}>
                    <LineChart
                        label={`Tool calls and errors ${per}`}
                        times={times}
                        format={compact}
                        series={[
                            { name: 'tool calls', values: buckets.map((b) => b.tool_calls), color: color(0) },
                            { name: 'errors', values: buckets.map((b) => b.tool_errors), color: color(7) },
                        ]}
                    />
                    <Legend
                        items={[
                            { name: 'tool calls', color: color(0) },
                            { name: 'errors', color: color(7) },
                        ]}
                    />
                </Chart>
            </div>

            <h2>Agents</h2>
            {stats.agents.length === 0 ? (
                <p className="text-muted">No agent activity in this range.</p>
            ) : (
                <table>
                    <thead>
                        <tr>
                            <th>Agent</th>
                            <th>Input tokens</th>
                            <th>Output tokens</th>
                            <th>Cached</th>
                            <th>Tool calls</th>
                            <th>Errors</th>
                            <th>Prompts</th>
                            <th>Threads</th>
                        </tr>
                    </thead>
                    <tbody className="tabular-nums">
                        {stats.agents.map((a) => (
                            <tr key={a.agent}>
                                <td className="font-semibold">{a.agent}</td>
                                <td>{compact(a.input_tokens)}</td>
                                <td>{compact(a.output_tokens)}</td>
                                <td>{compact(a.cached_tokens)}</td>
                                <td>{compact(a.tool_calls)}</td>
                                <td className={a.tool_errors > 0 ? 'text-bad' : ''}>{compact(a.tool_errors)}</td>
                                <td>{compact(a.prompts)}</td>
                                <td>{a.threads}</td>
                            </tr>
                        ))}
                    </tbody>
                </table>
            )}

            <h2>Threads</h2>
            {stats.threads.length === 0 ? (
                <p className="text-muted">No thread.</p>
            ) : (
                <table>
                    <thead>
                        <tr>
                            <th>Thread</th>
                            <th>Agent</th>
                            <th>Tool calls</th>
                            <th>Errors</th>
                            <th>Last activity</th>
                            <th />
                        </tr>
                    </thead>
                    <tbody className="tabular-nums">
                        {stats.threads.map((t) => (
                            <tr key={t.id}>
                                <td className="max-w-md truncate" title={t.title}>
                                    {t.title}
                                </td>
                                <td>{t.agent ?? '–'}</td>
                                <td>{compact(t.tool_calls)}</td>
                                <td className={t.tool_errors > 0 ? 'text-bad' : ''}>{compact(t.tool_errors)}</td>
                                <td>{t.last_at ? <When at={t.last_at} /> : '–'}</td>
                                <td>
                                    {reach && state === 'live' && (
                                        <a href={`/boxes/${machine}/t3/open`} target="_blank" rel="noreferrer">
                                            Open in T3
                                        </a>
                                    )}
                                </td>
                            </tr>
                        ))}
                    </tbody>
                </table>
            )}

            <div className="grid gap-x-8 lg:grid-cols-2">
                <div>
                    <h2>Top tools</h2>
                    {stats.tools.length === 0 ? (
                        <p className="text-muted">No tool calls.</p>
                    ) : (
                        <table>
                            <thead>
                                <tr>
                                    <th>Tool</th>
                                    <th>Calls</th>
                                    <th>Errors</th>
                                </tr>
                            </thead>
                            <tbody className="tabular-nums">
                                {stats.tools.map((t) => (
                                    <tr key={t.name}>
                                        <td className="font-mono">{t.name}</td>
                                        <td>{compact(t.calls)}</td>
                                        <td className={t.errors > 0 ? 'text-bad' : ''}>{compact(t.errors)}</td>
                                    </tr>
                                ))}
                            </tbody>
                        </table>
                    )}
                </div>
                <div>
                    <h2>Latest errors</h2>
                    {stats.errors.length === 0 ? (
                        <p className="text-muted">No failed tool call in this range.</p>
                    ) : (
                        <table>
                            <thead>
                                <tr>
                                    <th>When</th>
                                    <th>Tool</th>
                                    <th>Thread</th>
                                </tr>
                            </thead>
                            <tbody>
                                {stats.errors.map((e, i) => (
                                    <tr key={`${e.at}${i}`}>
                                        <td>
                                            <When at={e.at} />
                                        </td>
                                        <td className="font-mono">{e.tool}</td>
                                        <td>{e.thread_title ?? '–'}</td>
                                    </tr>
                                ))}
                            </tbody>
                        </table>
                    )}
                </div>
            </div>

            <p className="mt-6 flex flex-wrap gap-4">
                <Link href="/">Back to the Dashboard</Link>
                <Link href={`/stats?range=${range}`}>All Boxes</Link>
                {state === 'deleted' && archive !== null && <Link href={`/archives/${archive}`}>The archive</Link>}
            </p>
        </AppLayout>
    );
}
