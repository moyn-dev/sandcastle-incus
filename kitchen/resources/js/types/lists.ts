import type { JobState, JobSummary, MachineState, Target, Work } from '@/types/boxes';
import type { ChangeSummary } from '@/types/changes';
import type { LinkChoiceWord } from '@/types/workstations';

/** Where an issue or a pull request stands on GitHub. */
export type IssueState = 'open' | 'closed' | 'merged';

/** A Box in the Box list. */
export interface ListedBox {
    /** The Box's short visible ID, such as `B-42`. A launch after a delete gets a new one. */
    id: string;
    machine: string;
    /** The Box's Sandcastle Path, for `sc connect`. */
    path: string;
    target: Target;
    title: string | null;
    /** `null` for a Box of a repository, and when GitHub does not show the issue. */
    issue_state: IssueState | null;
    /** The launcher's login. */
    launcher: string | null;
    mine: boolean;
    /** Whether the person reaches the Box: its launcher, or someone who can write to its repository. */
    reach: boolean;
    /** What Sandcastle says: `running`, `stopped`, `absent` when it lists no such Machine, or `unknown`. */
    state: MachineState;
    launched_at: string;
    launch_job: number | null;
    last_launch: 'done' | 'failed' | null;
    paired_at: string | null;
    /** The newest job of the Box. */
    job: JobSummary | null;
    /** What the last stop through the Kitchen found. */
    work: Work | null;
    /** Set when herdr links are on and the Box runs. */
    herdr_link: string | null;
    /** The Box's Link to, on the person's own Boxes alone. */
    link_to?: BoxLinkTo | null;
    /** Keep this, on the person's own Link Box alone (#613). */
    keep?: KeepOffer | null;
}

/** What a Link Box's card offers its launcher: GitHub's new-repository page, prefilled, and where the newest Keep went. */
export interface KeepOffer {
    new_repository_url: string;
    kept: { repository: string; url: string } | null;
}

/** A Box's Link to: its own choice, and the Workstation that links it now (`null` for none). */
export interface BoxLinkTo {
    choice: LinkChoiceWord;
    workstation: string | null;
}

/** A job in the jobs list. */
export interface ListedJob {
    id: number;
    kind: JobSummary['kind'];
    state: JobState;
    machine: string;
    repository: string;
    login: string | null;
    started_at: string | null;
    seconds: number | null;
}

/** The job the toast follows. */
export interface ToastJob {
    id: number;
    kind: JobSummary['kind'];
    state: JobState;
    machine: string;
}

/** A pull request on GitHub, as `/boxes/{machine}/status` answers it. */
export interface PullStatus {
    number: number;
    url: string;
    title: string;
    state: 'draft' | 'open' | 'merged' | 'closed';
    checks: 'passing' | 'failing' | 'pending' | 'none';
    review: 'approved' | 'changes_requested' | 'required';
    mergeable: 'clean' | 'conflicts' | 'unknown';
    head_sha: string;
    updated_at: string;
}

/** Where a Box's issue and pull request stand on GitHub: `GET /boxes/{machine}/status`. */
export interface BoxStatus {
    /** The pull request Box's own, else the newest one opened from the Box's branch. */
    pull: PullStatus | null;
    /** Every pull request made for the Box's target, newest first: from its branch, or a follow-up branch of its issue. */
    pulls: PullStatus[];
    /** The label beside the target; `null` for a repository, or a pull request Box whose `pull` is shown. */
    issue_state: IssueState | null;
    title: string | null;
    /** GitHub did not answer now: this is the last status known. */
    stale: boolean;
    checked_at: string | null;
    /** The Kitchen asks GitHub behind this answer, which is older than 20 seconds or not GitHub's yet. */
    refreshing: boolean;
    /** GitHub's fields are withheld from this viewer: the card shows this status's title and issue state, never its row's. */
    github_hidden: boolean;
    /** GitHub's fields are withheld because GitHub refused this viewer the repository, not because an ask has not answered yet. */
    github_refused: boolean;
    /** The Box's CPU and memory over the last hour; `null` when the Kitchen has no sample of it. */
    usage: BoxUsage | null;
    /** What the agents on the Box did; `null` when the Kitchen has no sample of it. */
    activity: BoxActivity | null;
    /** The Box's T3 threads as the Kitchen last read them; `null` when it is not running or was not read yet. */
    threads: BoxThreads | null;
    /** What a relaunch would change (#548); `null` from a Kitchen before it. */
    changes: ChangeSummary | null;
}

/** A thread's state in T3. */
export type ThreadState = 'waiting' | 'working' | 'settled';

/** A running Box's T3 threads, read by the Kitchen in the background every 15 seconds. */
export interface BoxThreads {
    /** When they were read; `null` when the Box's T3 has not answered since the Launch. */
    observed_at: string | null;
    /** The last read is too old or the latest failed: `threads` are as of `observed_at`, not live. */
    stale: boolean;
    threads: DashboardThread[];
    /** Which T3 the Box runs and has installed; `null` with no read since the Launch. */
    t3: T3Versions | null;
}

export interface T3Versions {
    running: string | null;
    /** Newer than `running` after a Launch, which leaves a T3 that answers running. */
    installed: string | null;
    /** The version an update brings the Box to; `null` when it runs that one or a newer. */
    update: string | null;
    /** The agent CLIs the running T3 keeps older than the installed ones; Update T3 restarts T3 onto them. */
    agents?: OlderAgent[];
}

/** An agent CLI T3 started at `running`, from its start, while `installed` is newer. */
export interface OlderAgent {
    name: string;
    running: string;
    installed: string;
}

/** Why a thread has its health, with the numbers the rule rests on (`actions::health`). */
export type Health =
    | { state: 'waiting'; since: string | null }
    | { state: 'looping'; since: string | null; times: number; tool: string; text: string | null }
    | { state: 'stalled'; since: string }
    | { state: 'slow'; since: string; usual_seconds: number; tool: string; text: string | null }
    | { state: 'healthy' };

export type Phase =
    | { kind: 'waiting'; since: string | null }
    | { kind: 'tool'; tool: string; text: string | null; since: string | null }
    | { kind: 'background' }
    | { kind: 'model'; since: string | null };

/** What a thread does now, from the Box's newest activity sample (`actions::live`). `null` is not known, never zero. */
export interface Live {
    /** `null` for a settled thread. */
    health: Health | null;
    /** The Box did not answer lately: all of this is as it was last read. */
    stale: boolean;
    phase: Phase | null;
    context: {
        tokens: number;
        /** `null` for a model whose window is not known. */
        window: number | null;
        /** Percent of the window. */
        share: number | null;
        /** Tokens a turn over the last ten turns. */
        growth: number | null;
        as_of: string;
    } | null;
    /** Estimates at list prices; `null` for a model without one. */
    cost: { last_hour_usd: number | null; since_commit_usd: number | null } | null;
    /** `null` for what has not happened yet. */
    progress: {
        edit_at: string | null;
        test_at: string | null;
        commit_at: string | null;
        push_at: string | null;
    } | null;
    modes: {
        model: string | null;
        effort: string | null;
        permission: string | null;
        plan: boolean | null;
        subagents: number;
    } | null;
}

export interface DashboardThread {
    /** Names the thread across polls. */
    key: string;
    /** A session run without T3. */
    direct: boolean;
    live: Live;
    /** Redacted. */
    title: string;
    state: ThreadState;
    /** What a waiting thread asks, redacted. */
    question: string | null;
    asked_at: string | null;
    /** The background work a working thread waits on. */
    waits_on: { subagents: number; commands: number; other: number };
    /** From the Box's activity samples; `null` for a thread they have not seen yet. */
    detail: ThreadDetail | null;
    /** Its context and cost per turn from the index of the Box's capture (#524); absent until the index read its session. */
    context?: ThreadContext;
}

/** A session's context and cost per turn, as the index read it from the Box's capture (`agent_sessions::context`). */
export interface ThreadContext {
    agent: 'claude' | 'codex';
    session: string;
    turns: number;
    /** The last turn's context: the tokens it sent. */
    context_tokens: number;
    peak_context_tokens: number;
    cache_read_tokens: number;
    cache_write_tokens: number;
    rebuilds: number;
    /** At list prices; `null` for a model without a price (Codex). */
    last_turn_cost_usd: number | null;
    turn_cost_usd: number | null;
    over_200k_share: number | null;
    /** When the capture the numbers come from was taken. */
    as_of: string;
}

export interface ThreadDetail {
    agent: string | null;
    prompts: number;
    tool_calls: number;
    tool_errors: number;
    last_at: string | null;
    /** The thread's newest tool call: its name and its text in one line, redacted; `null` text in an older sample. */
    last_tool: { at: string; name: string; text: string | null; failed: boolean } | null;
}

/** The person's own Boxes at a glance: the Dashboard's `attention` prop. */
export interface DashboardAttention {
    summary: {
        /** Threads by health. */
        waiting: number;
        looping: number;
        stalled: number;
        slow: number;
        healthy: number;
        /** Every thread that works, whatever its health. */
        working: number;
        boxes_running: number;
        tokens_last_hour: number;
        /** What the threads with a price spent in the last hour. */
        cost_last_hour_usd: number;
        /** Working threads without a price. */
        unpriced: number;
    };
    /** The threads waiting for the person, the longest first. */
    waiting: WaitingThread[];
}

export interface WaitingThread {
    box_id: string;
    machine: string;
    key: string;
    direct: boolean;
    thread_title: string;
    agent: string | null;
    /** What a waiting T3 thread asks. */
    question: string | null;
    live: Live;
    /** Whether the person may open the Box's T3 and its terminal. */
    can_reach: boolean;
}

/** A warning of one of the person's own Boxes (#551), in the order the page lists them. */
export interface Warning {
    /** The occurrence's row: a condition that clears and comes back is a new warning. */
    id: number;
    kind: 'looping' | 'stalled' | 'failing_pull' | 'large_context';
    /** `null` when the caches no longer name the Box: a pull request no fresh status lists. */
    box_id: string | null;
    machine: string | null;
    thread_title: string | null;
    agent: string | null;
    /** A session run without T3. */
    direct: boolean;
    /** A looping or stalled thread's live status. */
    live: Live | null;
    /** A large context's numbers. */
    context: ThreadContext | null;
    pull: { number: number; url: string; title: string } | null;
    /** Since when: the health's, the context's `as_of` or the pull request's last update. */
    since: string | null;
    can_reach: boolean;
}

/** A running Box's CPU and memory from the Kitchen's samples, one a minute for the last hour. */
export interface BoxUsage {
    /** Oldest first. */
    points: UsagePoint[];
    memory_limit_bytes: number;
    /** When the newest sample was taken. */
    sampled_at: string;
    /** No sample for over three minutes: sampling failed since. */
    stale: boolean;
}

export interface UsagePoint {
    at: string;
    /** Share of the Box's CPU allowance; `null` for the first point and after a restart. */
    cpu_percent: number | null;
    memory_bytes: number;
}

/** What the agents on a running Box did, from the Kitchen's samples, one a minute for the last hour. */
export interface BoxActivity {
    /** Oldest first. */
    points: ActivityPoint[];
    /** Sums over the stored hour. */
    hour: {
        tokens: number;
        input_tokens: number;
        output_tokens: number;
        tool_calls: number;
        tool_errors: number;
        prompts: number;
    };
    /** Since the Box was made, earlier Launches of it included. */
    total: {
        input_tokens: number;
        output_tokens: number;
        tool_calls: number;
        tool_errors: number;
        prompts: number;
        agents: Record<string, { input: number; output: number }>;
    };
    /** Redacted before the Kitchen stored it. */
    last_prompt: { at: string; text: string } | null;
    last_tool: { at: string; kind: string; text: string; failed: boolean } | null;
    sampled_at: string;
    /** No sample for over three minutes: reading the Box failed since. */
    stale: boolean;
}

export interface ActivityPoint {
    at: string;
    /** What grew since the point before; `null` for the first point and where a counter went down. */
    tokens: number | null;
    tool_calls: number | null;
    tool_errors: number | null;
}
