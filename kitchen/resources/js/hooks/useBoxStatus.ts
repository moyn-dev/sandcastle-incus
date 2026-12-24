import { useEffect, useState } from 'react';

import type {
    ActivityPoint,
    BoxActivity,
    BoxStatus,
    BoxThreads,
    BoxUsage,
    DashboardThread,
    Live,
    PullStatus,
    UsagePoint,
} from '@/types/lists';
import type { ChangeSummary } from '@/types/changes';

const EVERY_MS = 45_000;
/** How soon a status the Kitchen is asking GitHub for behind it is asked again. */
const REFRESHING_MS = 3_000;
/** How many times in a row it is asked again: 63 seconds, past the 60-second deadline of the ask behind it. */
const FOLLOW_UPS = 21;

function record(value: unknown): value is Record<string, unknown> {
    return typeof value === 'object' && value !== null;
}

function oneOf<T extends string>(value: unknown, words: readonly T[]): value is T {
    return typeof value === 'string' && (words as readonly string[]).includes(value);
}

function pull(value: unknown): value is PullStatus {
    return (
        record(value) &&
        typeof value.number === 'number' &&
        typeof value.url === 'string' &&
        /^https?:\/\//.test(value.url) &&
        typeof value.title === 'string' &&
        oneOf(value.state, ['draft', 'open', 'merged', 'closed']) &&
        oneOf(value.checks, ['passing', 'failing', 'pending', 'none']) &&
        oneOf(value.review, ['approved', 'changes_requested', 'required']) &&
        oneOf(value.mergeable, ['clean', 'conflicts', 'unknown'])
    );
}

function point(value: unknown): value is UsagePoint {
    return (
        record(value) &&
        typeof value.at === 'string' &&
        (value.cpu_percent === null || typeof value.cpu_percent === 'number') &&
        typeof value.memory_bytes === 'number'
    );
}

function usage(value: unknown): value is BoxUsage {
    return (
        record(value) &&
        Array.isArray(value.points) &&
        value.points.length > 0 &&
        value.points.every(point) &&
        typeof value.memory_limit_bytes === 'number' &&
        typeof value.sampled_at === 'string' &&
        typeof value.stale === 'boolean'
    );
}

function count(value: unknown): value is number | null {
    return value === null || typeof value === 'number';
}

function numbers(value: unknown, keys: string[]): boolean {
    return record(value) && keys.every((key) => typeof value[key] === 'number');
}

function activityPoint(value: unknown): value is ActivityPoint {
    return (
        record(value) &&
        typeof value.at === 'string' &&
        count(value.tokens) &&
        count(value.tool_calls) &&
        count(value.tool_errors)
    );
}

function lastPrompt(value: unknown): boolean {
    return value === null || (record(value) && typeof value.at === 'string' && typeof value.text === 'string');
}

function lastTool(value: unknown): boolean {
    return (
        value === null ||
        (record(value) &&
            typeof value.at === 'string' &&
            typeof value.kind === 'string' &&
            typeof value.text === 'string' &&
            typeof value.failed === 'boolean')
    );
}

function activity(value: unknown): value is BoxActivity {
    return (
        record(value) &&
        Array.isArray(value.points) &&
        value.points.length > 0 &&
        value.points.every(activityPoint) &&
        numbers(value.hour, ['tokens', 'input_tokens', 'output_tokens', 'tool_calls', 'tool_errors', 'prompts']) &&
        numbers(value.total, ['input_tokens', 'output_tokens', 'tool_calls', 'tool_errors', 'prompts']) &&
        record((value.total as Record<string, unknown>).agents) &&
        Object.values((value.total as Record<string, unknown>).agents as object).every((agent) =>
            numbers(agent, ['input', 'output']),
        ) &&
        lastPrompt(value.last_prompt) &&
        lastTool(value.last_tool) &&
        typeof value.sampled_at === 'string' &&
        typeof value.stale === 'boolean'
    );
}

function nullableString(value: unknown): boolean {
    return value === null || typeof value === 'string';
}

function threadDetail(value: unknown): boolean {
    return (
        value === null ||
        (record(value) &&
            nullableString(value.agent) &&
            numbers(value, ['prompts', 'tool_calls', 'tool_errors']) &&
            nullableString(value.last_at) &&
            (value.last_tool === null ||
                (record(value.last_tool) &&
                    typeof value.last_tool.at === 'string' &&
                    typeof value.last_tool.name === 'string' &&
                    nullableString(value.last_tool.text) &&
                    typeof value.last_tool.failed === 'boolean')))
    );
}

function nullableNumbers(value: unknown, keys: string[]): boolean {
    return record(value) && keys.every((key) => count(value[key]));
}

function nullableStrings(value: unknown, keys: string[]): boolean {
    return record(value) && keys.every((key) => nullableString(value[key]));
}

function health(value: unknown): boolean {
    if (value === null) return true;
    if (!record(value)) return false;
    switch (value.state) {
        case 'healthy':
            return true;
        case 'waiting':
            return nullableString(value.since);
        case 'stalled':
            return typeof value.since === 'string';
        case 'looping':
            return typeof value.times === 'number' && typeof value.tool === 'string' && nullableString(value.text);
        case 'slow':
            return (
                typeof value.since === 'string' &&
                typeof value.usual_seconds === 'number' &&
                typeof value.tool === 'string' &&
                nullableString(value.text)
            );
        default:
            return false;
    }
}

function phase(value: unknown): boolean {
    return (
        value === null ||
        (record(value) &&
            (value.kind === 'background' ||
                (oneOf(value.kind, ['waiting', 'model']) && nullableString(value.since)) ||
                (value.kind === 'tool' &&
                    typeof value.tool === 'string' &&
                    nullableString(value.text) &&
                    nullableString(value.since))))
    );
}

function live(value: unknown): value is Live {
    return (
        record(value) &&
        health(value.health) &&
        typeof value.stale === 'boolean' &&
        phase(value.phase) &&
        (value.context === null ||
            (numbers(value.context, ['tokens']) && nullableNumbers(value.context, ['window', 'share', 'growth']))) &&
        (value.cost === null || nullableNumbers(value.cost, ['last_hour_usd', 'since_commit_usd'])) &&
        (value.progress === null || nullableStrings(value.progress, ['edit_at', 'test_at', 'commit_at', 'push_at'])) &&
        (value.modes === null ||
            (nullableStrings(value.modes, ['model', 'effort', 'permission']) && numbers(value.modes, ['subagents'])))
    );
}

function thread(value: unknown): value is DashboardThread {
    return (
        record(value) &&
        typeof value.key === 'string' &&
        typeof value.direct === 'boolean' &&
        live(value.live) &&
        typeof value.title === 'string' &&
        oneOf(value.state, ['waiting', 'working', 'settled']) &&
        nullableString(value.question) &&
        nullableString(value.asked_at) &&
        threadDetail(value.detail)
    );
}

function versions(value: unknown): boolean {
    return (
        value === undefined ||
        value === null ||
        (record(value) &&
            nullableString(value.running) &&
            nullableString(value.installed) &&
            nullableString(value.update))
    );
}

function threads(value: unknown): value is BoxThreads {
    return (
        record(value) &&
        nullableString(value.observed_at) &&
        typeof value.stale === 'boolean' &&
        versions(value.t3) &&
        Array.isArray(value.threads) &&
        value.threads.every(thread)
    );
}

function known(value: unknown): boolean {
    if (!record(value)) return false;
    switch (value.state) {
        case 'unknown':
            return typeof value.why === 'string';
        case 'current':
            return typeof value.observed_at === 'string';
        case 'last_known':
            return typeof value.observed_at === 'string' && typeof value.why === 'string';
        default:
            return false;
    }
}

function changes(value: unknown): value is ChangeSummary {
    return (
        record(value) &&
        typeof value.summary === 'string' &&
        typeof value.count === 'number' &&
        typeof value.up_to_date === 'boolean' &&
        known(value.known)
    );
}

function parse(value: unknown): BoxStatus | null {
    if (
        !record(value) ||
        !(value.threads === undefined || value.threads === null || threads(value.threads)) ||
        !(value.usage === undefined || value.usage === null || usage(value.usage)) ||
        !(value.activity === undefined || value.activity === null || activity(value.activity)) ||
        !(value.pull === null || pull(value.pull)) ||
        !(Array.isArray(value.pulls) && value.pulls.every(pull)) ||
        !(value.issue_state === null || oneOf(value.issue_state, ['open', 'closed', 'merged'])) ||
        !(value.title === null || typeof value.title === 'string') ||
        typeof value.stale !== 'boolean' ||
        !(value.refreshing === undefined || typeof value.refreshing === 'boolean') ||
        !(value.github_hidden === undefined || typeof value.github_hidden === 'boolean') ||
        !(value.github_refused === undefined || typeof value.github_refused === 'boolean')
    )
        return null;
    return {
        ...(value as unknown as BoxStatus),
        usage: (value.usage ?? null) as BoxUsage | null,
        activity: (value.activity ?? null) as BoxActivity | null,
        threads: (value.threads ?? null) as BoxThreads | null,
        // Absent from a Kitchen before #567.
        refreshing: value.refreshing === true,
        github_hidden: value.github_hidden === true,
        github_refused: value.github_refused === true,
        // Absent from a Kitchen before #548; a line the card cannot read is left out, not the whole status.
        changes: changes(value.changes) ? value.changes : null,
    };
}

/**
 * The answer to show while the Kitchen asks GitHub for the launcher's own Box behind it: the
 * card keeps the GitHub fields it already shows until the one ask three seconds later, as long as
 * a poll waited for GitHub before #567. Never after a refusal (`github_refused`).
 */
function held(last: BoxStatus | null, next: BoxStatus): BoxStatus {
    if (!next.github_hidden || next.github_refused || !next.refreshing || !last || last.github_hidden) return next;
    return {
        ...next,
        pull: last.pull,
        pulls: last.pulls,
        title: last.title,
        issue_state: last.issue_state,
        checked_at: last.checked_at,
        github_hidden: false,
    };
}

/**
 * Where the Box's issue and pull request stand on GitHub, asked once the row is shown and every
 * 45 seconds while the tab is visible, with the Box's CPU and memory and its agents' activity from the Kitchen's samples. A failed ask keeps
 * the last answer and sets `failed`. An answer the Kitchen is still asking GitHub for (`refreshing`) is asked again every
 * three seconds while it is, for 63 seconds at most.
 */
export default function useBoxStatus(machine: string) {
    const [status, setStatus] = useState<BoxStatus | null>(null);
    const [failed, setFailed] = useState(false);

    useEffect(() => {
        const path = `/boxes/${encodeURIComponent(machine)}/status`;
        const controller = new AbortController();
        let timer: number | undefined;
        let asking = false;
        // Asks in a row that followed a `refreshing` answer.
        let follows = 0;
        // When the last ask began: no ask begins sooner than three seconds after it.
        let askedAt = -Infinity;
        let withheld: BoxStatus | null = null;

        async function ask() {
            if (asking) return;
            asking = true;
            askedAt = Date.now();
            window.clearTimeout(timer);
            let next = null;
            try {
                const response = await fetch(path, {
                    signal: controller.signal,
                    cache: 'no-store',
                    credentials: 'same-origin',
                    headers: { Accept: 'application/json' },
                });
                if (response.ok) next = parse(await response.json());
            } catch {
                // Kept as the last answer, marked stale.
            }
            asking = false;
            if (controller.signal.aborted) return;
            const running = follows > 0;
            // A run goes on through a failed fetch: the ask behind may still answer.
            const follow = (next ? next.refreshing : running) && follows < FOLLOW_UPS;
            // Only the first answer that withholds the fields keeps them, for one follow-up.
            const holding = follow && !running;
            if (next) setStatus((last) => (holding ? held(last, next) : next));
            // A follow-up that failed keeps no field it held: the answer that withheld them stands.
            else if (withheld) setStatus(withheld);
            withheld = holding && next?.github_hidden ? next : null;
            setFailed(!next);
            follows = follow ? follows + 1 : 0;
            if (document.visibilityState === 'visible')
                timer = window.setTimeout(ask, follow ? REFRESHING_MS : EVERY_MS);
        }
        function shown() {
            window.clearTimeout(timer);
            // A hidden tab ends its run, and drops the fields a card held: shown again, the next
            // ask begins a run of its own.
            if (document.visibilityState !== 'visible') {
                follows = 0;
                if (withheld) setStatus(withheld);
                withheld = null;
                return;
            }
            // At once, or three seconds after the last ask began, whichever is later.
            timer = window.setTimeout(ask, Math.max(0, askedAt + REFRESHING_MS - Date.now()));
        }

        void ask();
        document.addEventListener('visibilitychange', shown);
        return () => {
            controller.abort();
            window.clearTimeout(timer);
            document.removeEventListener('visibilitychange', shown);
        };
    }, [machine]);

    return { status, stale: failed || !!status?.stale, failed };
}
