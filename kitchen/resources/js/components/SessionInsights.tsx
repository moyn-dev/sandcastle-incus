import { type ReactNode, useState } from 'react';

import ContextChart, { type Mark } from '@/components/ContextChart';
import { cost, duration } from '@/components/SessionExplorer';
import { compact, turnCost } from '@/components/statsFormat';
import When from '@/components/When';
import type { AddedTokens, Finding, PullOutcome, SessionInsight, Subagents, Tone } from '@/types/insights';
import type { Moment } from '@/types/sessions';

type Jump = (moment: Moment) => void;

/** What the insights need of the session's own numbers. */
export interface SessionNumbers {
    started_at: string | null;
    duration_seconds: number;
    prompts: number;
    models: string[];
    cost_usd: number | null;
    commits: number;
    pushed_branch: boolean;
    pull_opened: boolean;
    pull_merged: boolean;
    first_commit_seconds: number | null;
    pull_seconds: number | null;
}

export function NotAvailable({ why = 'The session’s agent does not record it.' }: { why?: string }) {
    return (
        <span className="font-normal text-muted" title={why}>
            not available
        </span>
    );
}

export function Card({ title, note, children }: { title: string; note?: ReactNode; children: ReactNode }) {
    return (
        <section className="min-w-0 rounded-xl border border-border bg-card p-4">
            <h2 className="m-0">{title}</h2>
            {note && <p className="mt-0 mb-3 text-sm text-muted">{note}</p>}
            {children}
        </section>
    );
}

export function JumpButton({ moment, onJump, children }: { moment: Moment; onJump: Jump; children: ReactNode }) {
    return (
        <button
            type="button"
            onClick={() => onJump(moment)}
            className="border-0 bg-transparent p-0 text-sm font-normal whitespace-nowrap text-accent underline"
        >
            {children}
        </button>
    );
}

export function ModeTags({
    agent,
    models,
    insight,
}: {
    agent: string;
    models: string[];
    insight: SessionInsight | null;
}) {
    const tags = [agent, ...models];
    if (insight) {
        const { effort, permission_mode, plan_mode, cli_version } = insight;
        tags.splice(1, 0, insight.via === 't3' ? 'in T3' : 'direct');
        tags.push(
            `effort ${effort ?? 'not available'}`,
            `permission ${permission_mode ?? 'not available'}`,
            plan_mode === null ? 'plan mode not available' : plan_mode ? 'plan mode used' : 'no plan mode',
            `CLI ${cli_version ?? 'version not available'}`,
        );
    } else {
        tags.push('modes not available');
    }
    return (
        <ul aria-label="What it ran with" className="m-0 flex list-none flex-wrap gap-1.5 p-0 text-xs">
            {tags.map((tag) => (
                <li
                    key={tag}
                    className={`rounded-md bg-code px-2 py-0.5 ${tag.includes('not available') ? 'text-muted' : ''}`}
                >
                    {tag}
                </li>
            ))}
        </ul>
    );
}

function Fact({ label, children, note }: { label: string; children: ReactNode; note?: ReactNode }) {
    return (
        <div className="min-w-0">
            <dt className="text-xs text-muted">{label}</dt>
            <dd className="m-0 font-semibold tabular-nums">{children}</dd>
            {note && <dd className="m-0 text-xs text-muted tabular-nums">{note}</dd>}
        </div>
    );
}

const PULL_STATES: Record<PullOutcome['state'], { word: string; tone?: string }> = {
    draft: { word: 'PR is a draft' },
    open: { word: 'PR open' },
    merged: { word: 'PR merged', tone: 'text-ok' },
    closed: { word: 'PR closed, not merged', tone: 'text-bad' },
};
const CHECKS: Record<PullOutcome['checks'], string> = {
    passing: ', checks green',
    failing: ', checks failed',
    pending: ', checks running',
    none: '',
};

function result(numbers: SessionNumbers): string {
    if (numbers.pull_merged) return 'PR merged';
    if (numbers.pull_opened) return 'PR opened';
    if (numbers.pushed_branch) return 'Pushed, no PR';
    if (numbers.commits > 0) return `${numbers.commits} commit${numbers.commits === 1 ? '' : 's'}, not pushed`;
    return 'Nothing committed';
}

/** `beside`: the session's own cost is an estimate without them. What an agent says of itself may hold them. */
function subagentsNote({ count, priced, cost_usd }: Subagents, beside: boolean): string | null {
    if (count === 0) return null;
    const who = `${count} subagent${count === 1 ? '' : 's'}`;
    if (cost_usd === null) return `Cost of ${who}: not available`;
    const some = priced < count ? `, ${priced} of them with a price` : '';
    return beside
        ? `and ${turnCost(cost_usd)} by ${who}${some}`
        : `${who} alone: ${turnCost(cost_usd)}, estimated${some}`;
}

/** The answers a person opens the page for. */
export function Facts({
    numbers,
    insight,
    subagents,
    pull,
}: {
    numbers: SessionNumbers;
    insight: SessionInsight | null;
    subagents: Subagents;
    pull: PullOutcome | null;
}) {
    const working =
        insight === null || insight.model_seconds === null || insight.tool_seconds === null
            ? null
            : insight.model_seconds + insight.tool_seconds;
    const estimated = insight?.estimated_cost_usd ?? null;
    return (
        <dl className="my-4 grid grid-cols-2 gap-x-4 gap-y-3 rounded-xl border border-border bg-card p-4 sm:grid-cols-3 lg:grid-cols-6">
            <Fact
                label="Result"
                note={
                    pull ? (
                        <>
                            <a href={pull.url} rel="noreferrer">
                                #{pull.number}
                            </a>{' '}
                            on GitHub
                            {pull.checked_at && (
                                <>
                                    , <When at={pull.checked_at} />
                                </>
                            )}
                        </>
                    ) : (
                        'as the transcript says'
                    )
                }
            >
                {pull ? (
                    <span className={PULL_STATES[pull.state].tone}>
                        {PULL_STATES[pull.state].word}
                        {CHECKS[pull.checks]}
                    </span>
                ) : (
                    result(numbers)
                )}
            </Fact>
            <Fact
                label="Cost"
                note={
                    <>
                        {estimated !== null ? 'estimated' : numbers.cost_usd !== null && 'as the agent said'}
                        {subagents.count > 0 && (
                            <span className="block">{subagentsNote(subagents, estimated !== null)}</span>
                        )}
                    </>
                }
            >
                {estimated !== null ? (
                    turnCost(estimated)
                ) : numbers.cost_usd !== null ? (
                    cost(numbers.cost_usd)
                ) : (
                    <NotAvailable
                        why={`No price for ${numbers.models.join(', ') || 'its model'}, or no turns in its record.`}
                    />
                )}
            </Fact>
            <Fact label="Working time" note={`of ${duration(numbers.duration_seconds)}`}>
                {working === null ? <NotAvailable /> : duration(working)}
            </Fact>
            <Fact label="Working time per prompt">
                {working === null || numbers.prompts === 0 ? (
                    <NotAvailable />
                ) : (
                    duration(Math.round(working / numbers.prompts))
                )}
            </Fact>
            <Fact label="Interruptions">{insight?.interruptions ?? <NotAvailable />}</Fact>
            <Fact label="Tested after the last edit">
                {insight?.tested === 'passed' ? (
                    <span className="text-ok">✓ yes, passed</span>
                ) : insight?.tested === 'failed' ? (
                    <span className="text-bad">✗ yes, failed</span>
                ) : insight?.tested === 'not_run' ? (
                    <span className="text-bad">✗ no</span>
                ) : insight?.tested === 'ran' ? (
                    <span title="Tests or checks ran. Its record does not show how they ended.">
                        yes, result unknown
                    </span>
                ) : (
                    <NotAvailable why="It edited no code, or its record does not settle whether tests or checks ran." />
                )}
            </Fact>
        </dl>
    );
}

function count(n: number, one: string, many = `${one}s`): string {
    return `${n} ${n === 1 ? one : many}`;
}

/** A finding in words: its name, what happened, and its mark on the chart. */
function described(finding: Finding): { glyph: string; title: string; meaning: string; text: ReactNode } {
    switch (finding.kind) {
        case 'loop':
            return {
                glyph: '↻',
                title: `The same call failed ${finding.failures} times`,
                meaning: 'loop',
                text: (
                    <>
                        <code className="break-words">{finding.call || finding.tool}</code> failed each time with the
                        same error
                        {finding.seconds !== null && <>, over {duration(finding.seconds)}</>}
                        {finding.cost_usd !== null && <> and {turnCost(finding.cost_usd)}</>}.
                    </>
                ),
            };
        case 'cache_rebuild':
            return {
                glyph: '$',
                title: 'Paid for the context again',
                meaning: 'cache rebuilt',
                text: (
                    <>
                        {compact(finding.cache_write_tokens)} tokens were written to the cache again
                        {finding.seconds_since_previous !== null && (
                            <>, {duration(finding.seconds_since_previous)} after the turn before</>
                        )}
                        . That turn cost{' '}
                        {finding.cost_usd === null ? 'an amount that is not available' : turnCost(finding.cost_usd)}.
                    </>
                ),
            };
        case 'repeated_read':
            return {
                glyph: '≡',
                title: `Read one file ${finding.reads} times`,
                meaning: 'file read again',
                text: (
                    <>
                        <code className="break-words">{finding.file}</code>, about{' '}
                        {compact(finding.added_tokens_estimate)} tokens in all.
                    </>
                ),
            };
        case 'untested_finish':
            return {
                glyph: '✗',
                title: finding.tested === 'failed' ? 'Finished with a failed test' : 'Finished without testing',
                meaning: 'not tested, or failed',
                text:
                    finding.tested === 'failed'
                        ? 'The last test run after the last edit failed.'
                        : `${count(finding.edits_since_test, 'edit')} with no test run after.`,
            };
        case 'tested_finish':
            return {
                glyph: '✓',
                title: 'Tested before finishing',
                meaning: 'last test run passed',
                text: 'The last test run after the last edit passed.',
            };
        case 'compaction': {
            const { context_tokens_before: before, context_tokens_after: after } = finding;
            return {
                glyph: '⇣',
                title: 'The context was compacted',
                meaning: 'context compacted',
                text: `From ${before === null ? 'a size that is not available' : `${compact(before)} tokens`} to ${after === null ? 'a size that is not available' : `${compact(after)}`}.`,
            };
        }
    }
}

const TONES: Record<Tone, { order: number; sign: string; style: string }> = {
    bad: { order: 0, sign: '✗', style: 'text-bad' },
    warn: { order: 1, sign: '!', style: 'text-warn' },
    good: { order: 2, sign: '✓', style: 'text-ok' },
};
const FIRST = 6;

export function StandsOut({ insight, onJump }: { insight: SessionInsight | null; onJump: Jump }) {
    const [all, setAll] = useState(false);
    const findings = [...(insight?.findings ?? [])].sort((a, b) => TONES[a.tone].order - TONES[b.tone].order);
    return (
        <Card title="What stands out">
            {insight === null ? (
                <p>
                    <NotAvailable why="The index has not read this session for insights yet." />
                </p>
            ) : findings.length === 0 ? (
                <p className="text-muted">No rule matched.</p>
            ) : (
                <ul className="m-0 mt-2 flex list-none flex-col gap-3 p-0">
                    {findings.slice(0, all ? undefined : FIRST).map((finding, n) => {
                        const { title, text } = described(finding);
                        const { sign, style } = TONES[finding.tone];
                        return (
                            <li key={n}>
                                <strong className={style}>
                                    <span aria-hidden="true">{sign}</span> {title}
                                </strong>
                                <p className="m-0 text-sm break-words">
                                    {text}{' '}
                                    {finding.at && (
                                        <JumpButton moment={{ at: finding.at }} onJump={onJump}>
                                            Show it
                                        </JumpButton>
                                    )}
                                </p>
                            </li>
                        );
                    })}
                </ul>
            )}
            {findings.length > FIRST && !all && (
                <button type="button" className="mt-3 px-2 py-0.5 text-sm" onClick={() => setAll(true)}>
                    Show all {findings.length}
                </button>
            )}
        </Card>
    );
}

function TimeSplit({ insight, total }: { insight: SessionInsight | null; total: number }) {
    if (!insight || insight.model_seconds === null || insight.tool_seconds === null) {
        return (
            <p>
                <NotAvailable />
            </p>
        );
    }
    const { model_seconds, tool_seconds, waiting_seconds, idle_seconds } = insight;
    const known = model_seconds + tool_seconds + (waiting_seconds ?? 0) + (idle_seconds ?? 0);
    const parts = [
        { name: 'Model', seconds: model_seconds, fill: 'bg-part-1' },
        { name: 'Tools', seconds: tool_seconds, fill: 'bg-part-2' },
        { name: 'Waiting for a person', seconds: waiting_seconds, fill: 'bg-part-3' },
        { name: 'Idle', seconds: idle_seconds, fill: 'bg-part-rest' },
    ];
    const share = (seconds: number) => `${Math.round((100 * seconds) / Math.max(1, total))}%`;
    const rest = Math.max(0, total - known);
    return (
        <>
            <div aria-hidden="true" className="my-3 flex h-5 gap-0.5 overflow-hidden rounded">
                {parts.map(
                    ({ name, seconds, fill }) =>
                        !!seconds && (
                            <span
                                key={name}
                                title={`${name}: ${duration(seconds)}, ${share(seconds)}`}
                                className={`min-w-0.5 ${fill}`}
                                style={{ flex: seconds }}
                            />
                        ),
                )}
                {idle_seconds === null && rest > 0 && (
                    <span
                        title={`Waiting or idle: ${duration(rest)}, ${share(rest)}`}
                        className="min-w-0.5 border border-dashed border-muted"
                        style={{ flex: rest }}
                    />
                )}
            </div>
            <ul className="m-0 flex list-none flex-wrap gap-x-4 gap-y-1 p-0 text-sm">
                {parts.map(({ name, seconds, fill }) => (
                    <li key={name}>
                        <span aria-hidden="true" className={`mr-1.5 inline-block size-2.5 rounded-sm ${fill}`} />
                        {name}{' '}
                        <strong className="tabular-nums">
                            {seconds === null ? <NotAvailable /> : duration(seconds)}
                        </strong>
                    </li>
                ))}
            </ul>
            {idle_seconds === null && rest > 0 && (
                <p className="mb-0 text-sm text-muted">
                    The other {duration(rest)} were waiting or idle: its record does not tell which.
                </p>
            )}
        </>
    );
}

const SOURCES: Record<keyof AddedTokens, string> = {
    shell_output: 'Shell output',
    file_reads: 'File reads',
    other_tools: 'Other tools',
    agent_text: 'Agent’s own text',
    prompts: 'Prompts',
};

function ContextFill({ added }: { added: AddedTokens | undefined }) {
    if (!added) {
        return (
            <p>
                <NotAvailable />
            </p>
        );
    }
    const sources = (Object.keys(SOURCES) as (keyof AddedTokens)[])
        .map((source) => ({ name: SOURCES[source], tokens: added[source] }))
        .sort((a, b) => b.tokens - a.tokens);
    const most = Math.max(1, sources[0].tokens);
    return (
        <dl className="m-0 grid grid-cols-[minmax(0,8rem)_1fr_auto] items-center gap-x-3 gap-y-1.5 text-sm">
            {sources.map(({ name, tokens }) => (
                <div key={name} className="contents" title={`${name}: about ${compact(tokens)} tokens`}>
                    <dt>{name}</dt>
                    <dd aria-hidden="true" className="m-0 h-3.5">
                        <span
                            className="block h-full rounded-r bg-part-1"
                            style={{ width: `${(100 * tokens) / most}%`, minWidth: tokens > 0 ? 2 : 0 }}
                        />
                    </dd>
                    <dd className="m-0 text-right tabular-nums">{compact(tokens)}</dd>
                </div>
            ))}
        </dl>
    );
}

export function TimeAndContext({ insight, total }: { insight: SessionInsight | null; total: number }) {
    return (
        <Card title="Where the time went" note={`${duration(total)} from the first to the last event`}>
            <TimeSplit insight={insight} total={total} />
            <h2 className="mt-5 mb-0">What filled the context</h2>
            <p className="mt-0 mb-3 text-sm text-muted">Tokens added over the session, estimated from the texts</p>
            <ContextFill added={insight?.added_tokens_estimate} />
        </Card>
    );
}

function marks(insight: SessionInsight, numbers: SessionNumbers): Mark[] {
    const found: Mark[] = insight.findings.flatMap((finding) => {
        const { glyph, title, meaning } = described(finding);
        return finding.at ? [{ moment: { at: finding.at }, glyph, label: title, meaning, tone: finding.tone }] : [];
    });
    const after = (seconds: number | null, glyph: string, label: string) => {
        if (numbers.started_at !== null && seconds !== null) {
            const at = new Date(Date.parse(numbers.started_at) + seconds * 1000).toISOString();
            found.push({ moment: { at }, glyph, label, meaning: label.toLowerCase(), tone: null });
        }
    };
    after(numbers.first_commit_seconds, '●', 'First commit');
    after(numbers.pull_seconds, '⇡', 'Pull request opened');
    return found;
}

export function ContextByTurn({
    insight,
    numbers,
    onJump,
}: {
    insight: SessionInsight | null;
    numbers: SessionNumbers;
    onJump: Jump;
}) {
    const has = insight !== null && insight.series.length > 0;
    return (
        <Card
            title="Context, turn by turn"
            note={has && 'Tokens sent with each turn. Select a mark to see it in the transcript.'}
        >
            {has ? (
                <ContextChart series={insight.series} marks={marks(insight, numbers)} onJump={onJump} />
            ) : (
                <p className="mb-0">
                    <NotAvailable why="The session’s record has no turns, or the index has not read them yet." />
                </p>
            )}
        </Card>
    );
}
