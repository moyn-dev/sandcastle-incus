import type { ReactNode } from 'react';

import type { Health, Live, Phase } from '@/types/lists';
import Age, { duration } from './Age';
import { turnCost } from './statsFormat';

const chips: Record<Health['state'], { icon: string; word: string; tone: string }> = {
    waiting: { icon: '?', word: 'Waiting', tone: 'text-done' },
    looping: { icon: '↻', word: 'Looping', tone: 'text-bad' },
    stalled: { icon: '■', word: 'Stalled', tone: 'text-bad' },
    slow: { icon: '◷', word: 'Slow', tone: 'text-amber-800 dark:text-amber-300' },
    healthy: { icon: '✓', word: 'Healthy', tone: 'text-ok' },
};

/** A thread's health as an icon and a word; a settled thread has none and says so. */
export function HealthChip({ live }: { live: Live }) {
    const chip = live.health ? chips[live.health.state] : { icon: '–', word: 'Settled', tone: 'text-muted' };
    return (
        <span
            className={`inline-flex shrink-0 items-center gap-1 rounded-full border border-current px-2 text-xs leading-5 font-semibold whitespace-nowrap ${live.stale ? 'text-muted' : chip.tone}`}
        >
            <span aria-hidden="true">{chip.icon}</span>
            {live.stale && <span className="font-normal">was</span>}
            {chip.word}
        </span>
    );
}

/** T3's turn item types, in a word, for a tool line; a dynamic tool's own name is already a word. */
const toolWords: Record<string, string> = { command_execution: 'command', file_change: 'edit', subagent: 'subagent' };
const shells = ['Bash', 'shell', 'exec_command', 'local_shell', 'command_execution', 'run_command'];

export function toolWord(name: string): string {
    return toolWords[name] ?? name;
}

/** A call as the person knows it: the command of a shell, else the tool with what it works on. */
function Call({ tool, text }: { tool: string; text: string | null }) {
    const said = text && shells.includes(tool) ? text : text ? `${toolWord(tool)} ${text}` : toolWord(tool);
    return <code className="wrap-anywhere">{said}</code>;
}

/** Why the thread has its health, in a sentence. */
export function Reason({ live, question }: { live: Live; question: string | null }): ReactNode {
    const { health, progress, cost } = live;
    switch (health?.state) {
        case 'waiting':
            return question ? <>“{question}”</> : 'Its question is open in the terminal.';
        case 'looping':
            return (
                <>
                    <Call tool={health.tool} text={health.text} /> failed {health.times} times with the same error.
                    {cost && cost.since_commit_usd !== null && (
                        <>
                            {' '}
                            {turnCost(cost.since_commit_usd)} spent{' '}
                            {progress?.commit_at ? 'since the last commit' : 'and no commit yet'}.
                        </>
                    )}
                </>
            );
        case 'stalled':
            return (
                <>
                    No new event for <Age at={health.since} />, and no tool is running.
                </>
            );
        case 'slow':
            return (
                <>
                    <Call tool={health.tool} text={health.text} /> usually takes {duration(health.usual_seconds)} here.
                    It has run for <Age at={health.since} />.
                </>
            );
        case 'healthy':
            return 'It works, and nothing looks wrong.';
        default:
            return 'The agent ended its turn.';
    }
}

/** The rules of `docs/session-insights.md`, "Live health"; the limits are `actions::health`'s. */
export function rule(health: Health | null, direct: boolean): string {
    switch (health?.state) {
        case 'waiting':
            return direct ? 'The agent’s question tool is open.' : 'T3 has an open question for this thread.';
        case 'looping':
            return 'The same call failed 3 times with the same error, with no commit between.';
        case 'stalled':
            return 'Working, no tool running, no background task, and no event for 10 minutes.';
        case 'slow':
            return 'A tool has run for more than twice its usual time in this Box, and for 5 minutes or more.';
        case 'healthy':
            return 'No rule matches.';
        default:
            return 'A settled thread has no health.';
    }
}

/** What the thread does now: `Running a tool: cargo test`, `Model is thinking`. */
export function PhaseWords({ phase }: { phase: Phase | null }) {
    switch (phase?.kind) {
        case 'waiting':
            return 'Waiting for you';
        case 'tool':
            return (
                <>
                    Running a tool: <Call tool={phase.tool} text={phase.text} />
                </>
            );
        case 'background':
            return 'Waiting for its background work';
        case 'model':
            return 'Model is thinking';
        default:
            return 'Nothing';
    }
}

export function phaseSince(phase: Phase | null): string | null {
    return phase && phase.kind !== 'background' ? phase.since : null;
}

/** The modes a thread runs in, in words. An effort the agent does not record says so. */
export function modeWords({ modes }: Live): string[] {
    if (!modes) return [];
    return [
        modes.plan ? 'plan mode' : null,
        modes.permission && words(modes.permission),
        modes.effort ? `effort ${modes.effort}` : 'effort not recorded',
        modes.subagents > 0 && `${modes.subagents} subagent${modes.subagents === 1 ? '' : 's'}`,
        modes.model,
    ].filter((word): word is string => !!word);
}

/** `full-access` and `bypassPermissions` as `full access` and `bypass permissions`. */
function words(name: string): string {
    return name
        .replace(/([a-z])([A-Z])/g, '$1 $2')
        .replace(/[-_]/g, ' ')
        .toLowerCase();
}
