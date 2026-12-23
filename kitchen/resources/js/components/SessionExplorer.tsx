import { Link, router } from '@inertiajs/react';
import { type FormEvent, useState } from 'react';

import { bytes, compact, rangeHref } from '@/components/statsFormat';
import When from '@/components/When';
import type { Tested } from '@/types/insights';
import type { Agent, SessionFilterName, SessionListing, SessionRow, StatsRange } from '@/types/stats';

type Filters = Partial<Record<SessionFilterName, string>>;

export const AGENT_LABELS: Record<Agent, string> = { claude: 'Claude Code', codex: 'Codex', t3: 'T3', agy: 'agy' };

const TESTED: Record<Tested, string> = {
    passed: 'tested',
    failed: 'last test failed',
    ran: 'tested, result unknown',
    not_run: 'not tested',
};

const SORTS: { key: string; label: string }[] = [
    { key: 'started', label: 'Started' },
    { key: 'duration', label: 'Duration' },
    { key: 'prompts', label: 'Prompts' },
    { key: 'tool_calls', label: 'Tool calls' },
    { key: 'errors', label: 'Errors' },
    { key: 'tokens', label: 'Tokens' },
    { key: 'cost', label: 'Cost' },
    { key: 'rating', label: 'Rating' },
    { key: 'peak_context', label: 'Peak context' },
    { key: 'over_200k_share', label: 'Cost >200k' },
];

/** 125 seconds as `2 min`, 7300 as `2 h 2 min`. */
export function duration(seconds: number): string {
    if (seconds < 60) return `${seconds} s`;
    const minutes = Math.round(seconds / 60);
    if (minutes < 60) return `${minutes} min`;
    const hours = Math.floor(minutes / 60);
    return minutes % 60 === 0 ? `${hours} h` : `${hours} h ${minutes % 60} min`;
}

export function cost(usd: number | null): string {
    return usd === null ? '–' : `$${usd.toFixed(2)}`;
}

/** The query string of the filters, with what else the page keeps in it, so a view can be shared. */
function query(filters: Filters, keep: Record<string, string>, page?: number): Record<string, string> {
    const kept = { ...keep };
    for (const [name, value] of Object.entries(filters)) {
        if (value && value.trim() !== '') {
            kept[name] = value.trim();
        }
    }
    if (page && page > 1) {
        kept.page = String(page);
    }
    return kept;
}

function visit(filters: Filters, keep: Record<string, string>, page?: number) {
    router.get('/stats', query(filters, keep, page), { preserveScroll: true, preserveState: true });
}

function Outcome({ row }: { row: SessionRow }) {
    const marks = [
        row.commits > 0 && `${row.commits} commit${row.commits === 1 ? '' : 's'}`,
        row.pushed_branch && 'pushed',
        row.pull_merged ? 'PR merged' : row.pull_opened && 'PR opened',
    ].filter(Boolean);
    return marks.length === 0 ? <span className="text-muted">–</span> : <>{marks.join(', ')}</>;
}

function Text({
    name,
    label,
    filters,
    set,
    type = 'text',
    width = 'w-32',
}: {
    name: SessionFilterName;
    label: string;
    filters: Filters;
    set: (name: SessionFilterName, value: string) => void;
    type?: string;
    width?: string;
}) {
    return (
        <label className="flex flex-col text-xs text-muted">
            {label}
            <input
                type={type}
                name={name}
                value={filters[name] ?? ''}
                onChange={(event) => set(name, event.target.value)}
                className={`${width} text-sm`}
            />
        </label>
    );
}

function Choice({
    name,
    label,
    options,
    filters,
    set,
}: {
    name: SessionFilterName;
    label: string;
    options: [string, string][];
    filters: Filters;
    set: (name: SessionFilterName, value: string) => void;
}) {
    return (
        <label className="flex flex-col text-xs text-muted">
            {label}
            <select
                name={name}
                value={filters[name] ?? ''}
                onChange={(event) => set(name, event.target.value)}
                className="text-sm"
            >
                <option value="">any</option>
                {options.map(([value, text]) => (
                    <option key={value} value={value}>
                        {text}
                    </option>
                ))}
            </select>
        </label>
    );
}

/** The sessions explorer: every session of the Boxes and archives the person may open, with
 * filters, a search over the prompts, sorting, paging and the export, all kept in the URL. */
export default function SessionExplorer({
    listing,
    filters: shown,
    agents,
    keep: others,
    range,
    storageBytes,
}: {
    listing: SessionListing;
    filters: Filters;
    agents: Agent[];
    /** The page's other choices, which stay in the query string. */
    keep: Record<string, string>;
    range: StatsRange;
    storageBytes: number;
}) {
    const keep = { range, ...others };
    const [filters, setFilters] = useState<Filters>(shown);
    const set = (name: SessionFilterName, value: string) => setFilters((current) => ({ ...current, [name]: value }));
    const submit = (event: FormEvent) => {
        event.preventDefault();
        visit(filters, keep);
    };
    const sortBy = (key: string) => {
        const dir = shown.sort === key && shown.dir !== 'asc' ? 'asc' : 'desc';
        const next = { ...shown, sort: key, dir };
        setFilters(next);
        visit(next, keep);
    };
    const exportQuery = new URLSearchParams(query(shown, keep)).toString();
    const active = (shown.sort ?? 'started') as string;

    return (
        <section aria-labelledby="sessions-heading">
            <h2 id="sessions-heading">Sessions</h2>
            <p className="text-muted">
                Every agent session of the Boxes you see and the archives you may read, kept for good. Archives and
                captures take {bytes(storageBytes)}.
            </p>
            <form onSubmit={submit} className="mb-3 flex flex-col gap-2" role="search">
                <div className="flex flex-wrap items-end gap-2">
                    <Text name="q" label="Search the prompts" filters={filters} set={set} type="search" width="w-64" />
                    <Text name="repo" label="Repository" filters={filters} set={set} />
                    <Text name="box" label="Box (B-42)" filters={filters} set={set} width="w-24" />
                    <Text name="target" label="Issue or PR" filters={filters} set={set} width="w-24" />
                    <Text name="launcher" label="Launcher" filters={filters} set={set} width="w-28" />
                    <Choice
                        name="agent"
                        label="Agent"
                        options={agents.map((agent) => [agent, AGENT_LABELS[agent]])}
                        filters={filters}
                        set={set}
                    />
                    <Text name="model" label="Model" filters={filters} set={set} />
                </div>
                <div className="flex flex-wrap items-end gap-2">
                    <Text name="from" label="From" filters={filters} set={set} type="date" width="w-36" />
                    <Text name="to" label="To" filters={filters} set={set} type="date" width="w-36" />
                    <Text
                        name="min_duration"
                        label="Min minutes"
                        filters={filters}
                        set={set}
                        type="number"
                        width="w-20"
                    />
                    <Text
                        name="max_duration"
                        label="Max minutes"
                        filters={filters}
                        set={set}
                        type="number"
                        width="w-20"
                    />
                    <Text name="min_tokens" label="Min tokens" filters={filters} set={set} type="number" width="w-24" />
                    <Text name="max_tokens" label="Max tokens" filters={filters} set={set} type="number" width="w-24" />
                    <Text name="min_cost" label="Min $" filters={filters} set={set} type="number" width="w-20" />
                    <Text name="max_cost" label="Max $" filters={filters} set={set} type="number" width="w-20" />
                    <Text
                        name="min_peak_context"
                        label="Min peak context"
                        filters={filters}
                        set={set}
                        type="number"
                        width="w-28"
                    />
                    <Text
                        name="min_over_200k_share"
                        label="Min cost share >200k (0–1)"
                        filters={filters}
                        set={set}
                        type="number"
                        width="w-28"
                    />
                    <Choice
                        name="outcome"
                        label="Outcome"
                        options={[
                            ['commit', 'a commit'],
                            ['pushed', 'pushed'],
                            ['pull', 'PR opened'],
                            ['merged', 'PR merged'],
                            ['none', 'none'],
                        ]}
                        filters={filters}
                        set={set}
                    />
                    <Choice
                        name="errors"
                        label="Errors"
                        options={[
                            ['yes', 'with errors'],
                            ['no', 'without'],
                        ]}
                        filters={filters}
                        set={set}
                    />
                    <Choice
                        name="rating"
                        label="Rating"
                        options={[
                            ['rated', 'rated'],
                            ['unrated', 'not rated'],
                            ['5', '5'],
                            ['4', '4'],
                            ['3', '3'],
                            ['2', '2'],
                            ['1', '1'],
                        ]}
                        filters={filters}
                        set={set}
                    />
                    <Choice
                        name="verdict"
                        label="Evaluation"
                        options={[
                            ['evaluated', 'evaluated'],
                            ['unevaluated', 'not evaluated'],
                            ['yes', 'goal reached'],
                            ['partly', 'partly'],
                            ['no', 'not reached'],
                        ]}
                        filters={filters}
                        set={set}
                    />
                    <Choice
                        name="via"
                        label="Runs in"
                        options={[
                            ['t3', 'T3'],
                            ['direct', 'direct'],
                        ]}
                        filters={filters}
                        set={set}
                    />
                    <Text name="effort" label="Effort" filters={filters} set={set} width="w-24" />
                    <Choice
                        name="tested"
                        label="Tested last edit"
                        options={[
                            ['passed', 'passed'],
                            ['failed', 'failed'],
                            ['ran', 'ran, result unknown'],
                            ['not_run', 'not run'],
                            ['unknown', 'not available'],
                        ]}
                        filters={filters}
                        set={set}
                    />
                    <Choice
                        name="loops"
                        label="Loops"
                        options={[
                            ['yes', 'looped'],
                            ['no', 'no loop'],
                        ]}
                        filters={filters}
                        set={set}
                    />
                    <button type="submit">Filter</button>
                    {Object.keys(shown).length > 0 && (
                        <Link href={rangeHref('/stats', range, others)} preserveScroll className="text-sm">
                            Clear
                        </Link>
                    )}
                </div>
            </form>

            <p className="flex flex-wrap items-center gap-3 text-sm">
                <span>
                    {listing.total} {listing.total === 1 ? 'session' : 'sessions'}
                </span>
                <a href={`/stats/sessions/export.jsonl?${exportQuery}`} download>
                    Export JSONL
                </a>
                <a href={`/stats/sessions/export.csv?${exportQuery}`} download>
                    Export CSV
                </a>
            </p>

            {listing.sessions.length === 0 ? (
                <p className="text-muted">No session matches.</p>
            ) : (
                <div className="overflow-x-auto">
                    <table>
                        <thead>
                            <tr>
                                <th>Session</th>
                                <th>Box</th>
                                {SORTS.map((sort) => (
                                    <th
                                        key={sort.key}
                                        aria-sort={
                                            active === sort.key
                                                ? shown.dir === 'asc'
                                                    ? 'ascending'
                                                    : 'descending'
                                                : 'none'
                                        }
                                    >
                                        <button
                                            type="button"
                                            className="whitespace-nowrap border-none bg-transparent p-0 font-semibold text-inherit"
                                            onClick={() => sortBy(sort.key)}
                                        >
                                            {sort.label}
                                            {active === sort.key ? (shown.dir === 'asc' ? ' ↑' : ' ↓') : ''}
                                        </button>
                                    </th>
                                ))}
                                <th>Outcome</th>
                            </tr>
                        </thead>
                        <tbody className="tabular-nums">
                            {listing.sessions.map((row) => (
                                <tr key={row.id}>
                                    <td className="min-w-56 max-w-sm">
                                        <Link href={row.href} className="font-semibold">
                                            {row.title ?? '(no title)'}
                                        </Link>
                                        <div className="text-xs text-muted">
                                            {AGENT_LABELS[row.agent]}
                                            {row.subagent && ' · subagent'}
                                            {row.models.length > 0 && ` · ${row.models.join(', ')}`}
                                            {row.via && ` · ${row.via === 't3' ? 'in T3' : 'direct'}`}
                                            {row.effort && ` · effort ${row.effort}`}
                                            {row.tested && ` · ${TESTED[row.tested]}`}
                                            {!!row.loops && ` · ${row.loops} ${row.loops === 1 ? 'loop' : 'loops'}`}
                                            {row.verdict &&
                                                ` · goal ${row.verdict === 'yes' ? 'reached' : row.verdict}`}
                                        </div>
                                        {row.snippet && (
                                            <div className="text-xs">
                                                {row.snippet.map((part, n) =>
                                                    part.hit ? (
                                                        <mark key={n}>{part.text}</mark>
                                                    ) : (
                                                        <span key={n}>{part.text}</span>
                                                    ),
                                                )}
                                            </div>
                                        )}
                                    </td>
                                    <td className="min-w-48">
                                        <span className="whitespace-nowrap font-mono">
                                            {row.box_id && <span className="mr-1 text-accent">{row.box_id}</span>}
                                            {row.machine}
                                        </span>
                                        {!row.live && <span className="ml-1 text-xs text-muted">deleted</span>}
                                        <div className="text-xs text-muted">
                                            {row.repository}
                                            {row.target_number !== null &&
                                                (row.target_kind === 'pull'
                                                    ? ` PR #${row.target_number}`
                                                    : `#${row.target_number}`)}
                                            {row.launcher && ` · ${row.launcher}`}
                                        </div>
                                    </td>
                                    <td>{row.started_at ? <When at={row.started_at} /> : '–'}</td>
                                    <td>{duration(row.duration_seconds)}</td>
                                    <td>{row.prompts}</td>
                                    <td>{compact(row.tool_calls)}</td>
                                    <td className={row.tool_errors + row.errors > 0 ? 'text-bad' : ''}>
                                        {row.tool_errors + row.errors}
                                    </td>
                                    <td>{compact(row.input_tokens + row.output_tokens)}</td>
                                    <td>{cost(row.cost_usd)}</td>
                                    <td>{row.rating === null ? '–' : '★'.repeat(row.rating)}</td>
                                    <td title={`${row.turns} turns, context now ${row.context_tokens}`}>
                                        {row.turns === 0 ? '–' : compact(row.peak_context_tokens)}
                                    </td>
                                    <td>
                                        {row.over_200k_share === null
                                            ? '–'
                                            : `${Math.round(row.over_200k_share * 100)}%`}
                                    </td>
                                    <td className="text-xs">
                                        <Outcome row={row} />
                                    </td>
                                </tr>
                            ))}
                        </tbody>
                    </table>
                </div>
            )}

            {listing.pages > 1 && (
                <nav aria-label="Pages" className="mt-2 flex items-center gap-3 text-sm">
                    {listing.page > 1 && (
                        <button type="button" onClick={() => visit(shown, keep, listing.page - 1)}>
                            Previous
                        </button>
                    )}
                    <span>
                        Page {listing.page} of {listing.pages}
                    </span>
                    {listing.page < listing.pages && (
                        <button type="button" onClick={() => visit(shown, keep, listing.page + 1)}>
                            Next
                        </button>
                    )}
                </nav>
            )}
        </section>
    );
}
