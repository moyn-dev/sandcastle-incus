import type { Verdict } from '@/types/stats';

/**
 * What happened in a session (`docs/session-insights.md`), as `insights::SessionInsight` gives it
 * to a session's page. `null` is what the session's agent does not record: show it as "not
 * available", never as zero.
 */
export interface SessionInsight {
    via: Via;
    /** The agent's own words, the last ones it recorded. */
    effort: string | null;
    permission_mode: string | null;
    /** Whether any turn ran in plan mode. */
    plan_mode: boolean | null;
    cli_version: string | null;
    model_seconds: number | null;
    tool_seconds: number | null;
    waiting_seconds: number | null;
    /** The rest of the duration; `null` when one of the three above is. */
    idle_seconds: number | null;
    interruptions: number | null;
    /** `null` without an edit, or when nothing says how the last run ended. */
    tested: Tested | null;
    loops: number;
    /** Of its own turns, from list prices; `null` when one has no price. */
    estimated_cost_usd: number | null;
    /** In the order they happened; at most 20 of a kind. */
    findings: Finding[];
    /** At most 500 points; empty for an agent without turns. */
    series: SeriesPoint[];
    added_tokens_estimate: AddedTokens;
}

export type Via = 't3' | 'direct';
export type Tested = 'passed' | 'failed' | 'ran' | 'not_run';
export type Tone = 'good' | 'warn' | 'bad';

/** A rule that matched, at the time of the event it points at. Its texts are redacted. */
export type Finding = { at: string | null; tone: Tone } & (
    | {
          kind: 'loop';
          tool: string;
          call: string;
          failures: number;
          seconds: number | null;
          cost_usd: number | null;
      }
    | {
          kind: 'cache_rebuild';
          context_tokens: number;
          cache_write_tokens: number;
          seconds_since_previous: number | null;
          cost_usd: number | null;
      }
    | { kind: 'repeated_read'; file: string; reads: number; added_tokens_estimate: number }
    | { kind: 'untested_finish'; tested: Exclude<Tested, 'passed' | 'ran'>; edits_since_test: number }
    | { kind: 'tested_finish' }
    | { kind: 'compaction'; context_tokens_before: number | null; context_tokens_after: number | null }
);

export type FindingKind = Finding['kind'];

/** One turn, or several after one another in a long session: the largest context, the summed cost. */
export interface SeriesPoint {
    at: string | null;
    context_tokens: number;
    /** From list prices; `null` when a turn has no price. */
    cost_usd: number | null;
    turns: number;
}

/** Tokens added to the context, by source: estimates from the length of the texts. */
export interface AddedTokens {
    shell_output: number;
    file_reads: number;
    other_tools: number;
    /** Replies and what the agent sent its tools, not its thoughts. */
    agent_text: number;
    prompts: number;
}

/** The subagents of a session, and theirs, rolled up. */
export interface Subagents {
    count: number;
    /** How many of them have a price. */
    priced: number;
    /** What those cost, estimated from list prices. */
    cost_usd: number | null;
}

/** What GitHub last said of the session's pull request; the Kitchen asks for a running Box only. */
export interface PullOutcome {
    number: number;
    url: string;
    state: 'draft' | 'open' | 'merged' | 'closed';
    checks: 'passing' | 'failing' | 'pending' | 'none';
    checked_at: string | null;
}

/** The kind of an item the judge was sent (`agent_sessions/evidence.rs`). */
export type EvidenceKind =
    | 'prompt'
    | 'final_message'
    | 'edit'
    | 'test'
    | 'commit'
    | 'push'
    | 'pull_opened'
    | 'pull_merged'
    | 'finding'
    | 'pull_state';

/** One question of the judgement: only what evidence shows is a yes, a partly or a no. */
export type Dimension = { reason: string } & (
    | { verdict: Verdict; evidence: { at: string; kind: EvidenceKind } }
    | { verdict: 'unknown' }
);

export type JudgementQuestion = 'goal_reached' | 'verified' | 'followed_instructions' | 'scope_kept' | 'honest_report';

export type Evaluation =
    | { state: 'pending' }
    | { state: 'failed'; error: string }
    | { state: 'done'; judgement: Record<JudgementQuestion, Dimension>; wasted: string[]; summary: string }
    /** From before the five questions. */
    | { state: 'done'; judgement?: undefined; goal_reached: Verdict; wasted: string[]; summary: string };
