import type { Target } from '@/types/boxes';
import type { Tested, Via } from '@/types/insights';
import type { TaskView } from '@/types/tasks';

export type StatsRange = '1h' | '6h' | '24h' | '7d' | '30d';

/** One step of a Box's history. A `null` is a gap (no sample, or a counter reset), never zero. */
export interface StatsBucket {
    /** The start of the bucket. */
    at: string;
    cpu_percent: number | null;
    memory_bytes: number | null;
    memory_min_bytes: number | null;
    memory_max_bytes: number | null;
    processes: number | null;
    disk_read_bps: number | null;
    disk_write_bps: number | null;
    net_rx_bps: number | null;
    net_tx_bps: number | null;
    /** `agent/model` to the tokens in the bucket. */
    tokens: Record<string, number> | null;
    tool_calls: number | null;
    tool_errors: number | null;
}

export interface StatsTotals {
    cpu_percent: number | null;
    memory_bytes: number | null;
    disk_read_bytes: number;
    disk_write_bytes: number;
    net_rx_bytes: number;
    net_tx_bytes: number;
    input_tokens: number;
    output_tokens: number;
    cached_tokens: number;
    tokens: number;
    tool_calls: number;
    tool_errors: number;
    prompts: number;
}

export interface AgentStats {
    agent: string;
    input_tokens: number;
    output_tokens: number;
    cached_tokens: number;
    tool_calls: number;
    tool_errors: number;
    prompts: number;
    threads: number;
}

export interface ModelStats {
    agent: string;
    model: string;
    input_tokens: number;
    output_tokens: number;
    cached_tokens: number;
}

export interface ThreadStats {
    id: string;
    title: string;
    agent: string | null;
    tool_calls: number;
    tool_errors: number;
    prompts: number;
    last_at: string | null;
}

export interface ToolStats {
    name: string;
    calls: number;
    errors: number;
}

export interface ErrorStats {
    at: string;
    tool: string;
    thread_id: string | null;
    thread_title: string | null;
}

export interface BoxStats {
    from: string;
    to: string;
    /** Oldest first, one per step. */
    buckets: StatsBucket[];
    memory_limit_bytes: number | null;
    memory_peak_bytes: number | null;
    sampled_at: string | null;
    stale: boolean;
    totals: StatsTotals;
    agents: AgentStats[];
    models: ModelStats[];
    threads: ThreadStats[];
    tools: ToolStats[];
    errors: ErrorStats[];
}

/** `GET /boxes/{machine}/stats`. */
export interface BoxStatsPage {
    machine: string;
    box_id: string | null;
    title: string | null;
    target: Target;
    /** `deleted`: read through the archive. */
    state: 'live' | 'deleted';
    archive: number | null;
    /** Whether the person may open T3. */
    reach: boolean;
    range: StatsRange;
    ranges: StatsRange[];
    step_seconds: number;
    stats: BoxStats;
    /** Captures that could not be read, kept as they are, newest first. */
    set_aside: { file: string; why: string; at: string }[];
}

/** One Box in `GET /stats`. */
export interface StatsRow {
    machine: string;
    box_id: string | null;
    title: string | null;
    launcher: string | null;
    mine: boolean;
    state: 'live' | 'deleted';
    href: string;
    cpu_percent: number | null;
    memory_bytes: number | null;
    memory_limit_bytes: number | null;
    /** Disk read and write plus network received and sent in the range. */
    io_bytes: number;
    tokens: number;
    tool_calls: number;
    tool_errors: number;
    sampled_at: string | null;
    stale: boolean;
}

/** `GET /stats`. */
export interface StatsIndexPage {
    /** What works: the tasks of the sessions the person may see. */
    tasks: TaskView;
    range: StatsRange;
    ranges: StatsRange[];
    /** A Kitchen admin: the totals count shared Boxes that have no row. */
    everyone: boolean;
    boxes: StatsRow[];
    models: ModelStats[];
    agents: AgentStats[];
    /** Boxes counted in the totals without a row, because the person cannot see them. 0 unless `everyone`. */
    others: number;
    github_error: string | null;
    /** The sessions explorer (#436): one page of the sessions the filters match. */
    sessions: SessionListing;
    /** The filters that took, by their query-string names. */
    filters: Partial<Record<SessionFilterName, string>>;
    agent_names: Agent[];
    /** What every archive and capture takes in the Kitchen's storage, compressed. */
    storage_bytes: number;
    /** The cache rebuilds of the sessions the filters match (#524). */
    rebuilds: RebuildListing;
}

/** A turn that wrote most of an unshrunk context to the cache again. */
export interface RebuildRow {
    at: string | null;
    context_tokens: number;
    cache_write_tokens: number;
    seconds_since_previous: number | null;
    session_id: number;
    href: string;
    agent: Agent;
    title: string | null;
    box_id: string | null;
    machine: string;
}

export interface RebuildListing {
    total: number;
    /** The newest 100. */
    rebuilds: RebuildRow[];
}

export type Agent = 'claude' | 'codex' | 't3' | 'agy';
export type Verdict = 'yes' | 'partly' | 'no';

export type SessionFilterName =
    | 'repo'
    | 'box'
    | 'target'
    | 'launcher'
    | 'agent'
    | 'model'
    | 'from'
    | 'to'
    | 'min_duration'
    | 'max_duration'
    | 'min_tokens'
    | 'max_tokens'
    | 'min_cost'
    | 'max_cost'
    | 'min_peak_context'
    | 'min_over_200k_share'
    | 'outcome'
    | 'errors'
    | 'rating'
    | 'verdict'
    | 'via'
    | 'effort'
    | 'tested'
    | 'loops'
    | 'q'
    | 'sort'
    | 'dir';

/** Where a search found its words: runs of text, `hit` marking the words. */
export interface SnippetPart {
    text: string;
    hit: boolean;
}

/** One session in the explorer's list. Every text is redacted. */
export interface SessionRow {
    id: number;
    href: string;
    agent: Agent;
    title: string | null;
    box_id: string | null;
    machine: string;
    repository: string;
    target_kind: string;
    target_number: number | null;
    launcher: string | null;
    models: string[];
    /** A subagent of another session. */
    subagent: boolean;
    /** Its Box still exists. */
    live: boolean;
    started_at: string | null;
    ended_at: string | null;
    duration_seconds: number;
    prompts: number;
    tool_calls: number;
    tool_errors: number;
    retries: number;
    input_tokens: number;
    output_tokens: number;
    /** Only when the agent said what the session cost. */
    cost_usd: number | null;
    errors: number;
    commits: number;
    pushed_branch: boolean;
    pull_opened: boolean;
    pull_merged: boolean;
    first_commit_seconds: number | null;
    pull_seconds: number | null;
    rating: number | null;
    verdict: Verdict | null;
    /** Model calls (#524). */
    turns: number;
    /** The last turn's context. */
    context_tokens: number;
    peak_context_tokens: number;
    cache_read_tokens: number;
    cache_write_tokens: number;
    rebuilds: number;
    last_turn_cost_usd: number | null;
    turn_cost_usd: number | null;
    /** The share of the cost spent on turns with a context over 200,000 tokens. */
    over_200k_share: number | null;
    /** What happened in it (`types/insights.ts`): `null` is what its agent does not record. */
    via: Via | null;
    effort: string | null;
    permission_mode: string | null;
    plan_mode: boolean | null;
    cli_version: string | null;
    model_seconds: number | null;
    tool_seconds: number | null;
    waiting_seconds: number | null;
    interruptions: number | null;
    tested: Tested | null;
    loops: number | null;
    snippet: SnippetPart[] | null;
}

export interface SessionListing {
    total: number;
    page: number;
    pages: number;
    per_page: number;
    sessions: SessionRow[];
}
