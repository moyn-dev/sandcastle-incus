import { Link, router, useForm } from '@inertiajs/react';
import { type FormEvent, type ReactNode, useEffect, useRef, useState } from 'react';

import { cost, duration } from '@/components/SessionExplorer';
import { compact } from '@/components/statsFormat';
import Transcript from '@/components/Transcript';
import When from '@/components/When';
import usePollWhile from '@/hooks/usePollWhile';
import AppLayout from '@/layouts/AppLayout';
import type { TranscriptEntry } from '@/types/sessions';
import type { Agent, Verdict } from '@/types/stats';

const AGENT_LABELS: Record<Agent, string> = { claude: 'Claude Code', codex: 'Codex', t3: 'T3', agy: 'agy' };

type Evaluation =
    | { state: 'pending' }
    | { state: 'failed'; error: string }
    | { state: 'done'; goal_reached: Verdict; wasted: string[]; summary: string };

interface ShownSession {
    id: number;
    agent: Agent;
    session_key: string;
    title: string | null;
    box_id: string | null;
    machine: string;
    repository: string;
    target: string | null;
    launcher: string | null;
    models: string[];
    started_at: string | null;
    ended_at: string | null;
    duration_seconds: number;
    prompts: number;
    tool_calls: number;
    tool_errors: number;
    retries: number;
    input_tokens: number;
    output_tokens: number;
    tokens_per_prompt: number | null;
    tool_error_rate: number | null;
    cost_usd: number | null;
    errors: number;
    commits: number;
    pushed_branch: boolean;
    pull_opened: boolean;
    pull_merged: boolean;
    first_commit_seconds: number | null;
    pull_seconds: number | null;
    rating: number | null;
    notes: string | null;
    rated_by: string | null;
    rated_at: string | null;
    evaluation: Evaluation | null;
    evaluated_at: string | null;
    live: boolean;
    /** A Claude Code session of a Box that runs: its live page. */
    live_href: string | null;
    archive_href: string | null;
    list_href: string | null;
}

interface Related {
    id: number;
    href: string;
    title: string | null;
    prompts: number;
    tool_calls: number;
}

/** One part of the transcript: bytes of the file for Claude Code and Codex, turn items for T3. */
interface Part {
    from: number;
    to: number;
    size: number;
    entries: TranscriptEntry[];
    passed_over: number;
    done: boolean;
}

interface Props {
    session: ShownSession;
    prompts: { at: string | null; text: string }[];
    chunk: Part;
    parent: Related[];
    children: Related[];
    can_evaluate: boolean;
}

function CopyButton({ text, label = 'Copy' }: { text: string; label?: string }) {
    const [copied, setCopied] = useState(false);
    return (
        <button
            type="button"
            className="px-2 py-0.5 text-xs"
            onClick={() => void navigator.clipboard.writeText(text).then(() => setCopied(true))}
        >
            {copied ? 'Copied' : label}
        </button>
    );
}

function Metric({ label, children }: { label: string; children: ReactNode }) {
    return (
        <div>
            <dt className="text-xs text-muted">{label}</dt>
            <dd className="m-0 font-semibold tabular-nums">{children}</dd>
        </div>
    );
}

function Rating({ session }: { session: ShownSession }) {
    const form = useForm({ rating: session.rating ? String(session.rating) : '', notes: session.notes ?? '' });
    const submit = (event: FormEvent) => {
        event.preventDefault();
        form.transform((data) => ({
            rating: data.rating === '' ? null : Number(data.rating),
            notes: data.notes || null,
        }));
        form.put(`/stats/sessions/${session.id}/rating`, { preserveScroll: true });
    };
    return (
        <form onSubmit={submit} className="flex flex-col gap-2">
            <label>
                Rating
                <select
                    value={form.data.rating}
                    onChange={(event) => form.setData('rating', event.target.value)}
                    className="w-40"
                >
                    <option value="">not rated</option>
                    {[5, 4, 3, 2, 1].map((stars) => (
                        <option key={stars} value={stars}>
                            {'★'.repeat(stars)} {stars}
                        </option>
                    ))}
                </select>
            </label>
            {form.errors.rating && <p className="text-bad">{form.errors.rating}</p>}
            <label>
                Notes
                <textarea
                    rows={3}
                    value={form.data.notes}
                    onChange={(event) => form.setData('notes', event.target.value)}
                />
            </label>
            {form.errors.notes && <p className="text-bad">{form.errors.notes}</p>}
            <p className="flex items-center gap-3">
                <button type="submit" disabled={form.processing}>
                    Save the rating
                </button>
                {session.rated_by && session.rated_at && (
                    <span className="text-sm text-muted">
                        Last by {session.rated_by}, <When at={session.rated_at} />
                    </span>
                )}
            </p>
        </form>
    );
}

function EvaluationBlock({ session, canEvaluate }: { session: ShownSession; canEvaluate: boolean }) {
    const evaluation = session.evaluation;
    const pending = evaluation?.state === 'pending';
    usePollWhile(pending, ['session']);
    if (!canEvaluate && !evaluation) {
        return null;
    }
    return (
        <section>
            <h2>Evaluation</h2>
            {evaluation?.state === 'done' && (
                <div>
                    <p>
                        <strong>
                            {evaluation.goal_reached === 'yes'
                                ? 'The session reached its goal.'
                                : evaluation.goal_reached === 'partly'
                                  ? 'The session reached its goal in part.'
                                  : 'The session did not reach its goal.'}
                        </strong>{' '}
                        {evaluation.summary}
                    </p>
                    {evaluation.wasted.length > 0 && (
                        <>
                            <p className="text-muted">Where it wasted time:</p>
                            <ul>
                                {evaluation.wasted.map((waste, n) => (
                                    <li key={n}>{waste}</li>
                                ))}
                            </ul>
                        </>
                    )}
                    {session.evaluated_at && (
                        <p className="text-sm text-muted">
                            Evaluated <When at={session.evaluated_at} />.
                        </p>
                    )}
                </div>
            )}
            {evaluation?.state === 'failed' && <p className="text-bad">{evaluation.error}</p>}
            {pending && <p className="text-muted">The model is evaluating the session.</p>}
            {canEvaluate && !pending && (
                <button
                    type="button"
                    onClick={() =>
                        router.post(`/stats/sessions/${session.id}/evaluation`, {}, { preserveScroll: true })
                    }
                >
                    {evaluation ? 'Evaluate again' : 'Evaluate with the model'}
                </button>
            )}
        </section>
    );
}

/** The transcript, a part at a time: the first part comes with the page, each further one when asked for. */
function WholeTranscript({ chunk }: { chunk: Part }) {
    const [entries, setEntries] = useState<TranscriptEntry[]>(chunk.entries);
    const [part, setPart] = useState<Part>(chunk);
    const [passedOver, setPassedOver] = useState(chunk.passed_over);
    const [loading, setLoading] = useState(false);
    const handled = useRef(chunk);

    useEffect(() => {
        if (chunk === handled.current) {
            return;
        }
        handled.current = chunk;
        if (chunk.from === part.to && chunk.from !== 0) {
            setEntries((current) => [...current, ...chunk.entries]);
            setPassedOver((current) => current + chunk.passed_over);
            setPart(chunk);
        } else if (chunk.from === 0) {
            setEntries(chunk.entries);
            setPassedOver(chunk.passed_over);
            setPart(chunk);
        }
    }, [chunk, part.to]);

    const more = () => {
        setLoading(true);
        router.reload({
            only: ['chunk'],
            data: { from: part.to },
            preserveUrl: true,
            onFinish: () => setLoading(false),
        });
    };

    return (
        <section>
            <Transcript entries={entries} />
            {passedOver > 0 && (
                <p className="text-muted">
                    {passedOver} {passedOver === 1 ? 'record was' : 'records were'} too long to show.
                </p>
            )}
            {part.done ? (
                <p className="text-muted">The end of the session.</p>
            ) : (
                <p className="flex items-center gap-3">
                    <button type="button" onClick={more} disabled={loading}>
                        {loading ? 'Loading' : 'Show more'}
                    </button>
                    <span className="text-sm text-muted">
                        {Math.round((100 * part.to) / Math.max(1, part.size))}% shown
                    </span>
                </p>
            )}
        </section>
    );
}

export default function Session({ session, prompts, chunk, parent, children, can_evaluate }: Props) {
    const [view, setView] = useState<'prompts' | 'transcript'>('prompts');
    const tokens = session.input_tokens + session.output_tokens;
    const allPrompts = prompts.map((prompt, n) => `--- ${n + 1} ---\n${prompt.text}`).join('\n\n');

    return (
        <AppLayout wide>
            <h1>{session.title ?? '(no title)'}</h1>
            <p>
                {AGENT_LABELS[session.agent]} session <code>{session.session_key}</code> on{' '}
                <span className="font-mono">
                    {session.box_id && <span className="text-accent">{session.box_id} </span>}
                    {session.machine}
                </span>
                {session.target && <> &middot; {session.target}</>}
                {session.launcher && <> &middot; launched by {session.launcher}</>}
                {session.models.length > 0 && <> &middot; {session.models.join(', ')}</>}
            </p>
            <p className="flex flex-wrap gap-3 text-sm">
                {session.live_href && <Link href={session.live_href}>Follow it live</Link>}
                {session.archive_href && <Link href={session.archive_href}>Its archive</Link>}
                {session.list_href && <Link href={session.list_href}>All sessions of this Box</Link>}
                <Link href="/stats">All sessions</Link>
                {!session.live && <span className="text-muted">The Box is deleted.</span>}
            </p>
            {parent.length > 0 && (
                <p>
                    A subagent of <Link href={parent[0].href}>{parent[0].title ?? `session ${parent[0].id}`}</Link>.
                </p>
            )}
            {children.length > 0 && (
                <div>
                    <p className="mb-1">Subagents:</p>
                    <ul>
                        {children.map((child) => (
                            <li key={child.id}>
                                <Link href={child.href}>{child.title ?? `session ${child.id}`}</Link>{' '}
                                <span className="text-sm text-muted">
                                    {child.prompts} prompts, {child.tool_calls} tool calls
                                </span>
                            </li>
                        ))}
                    </ul>
                </div>
            )}

            <dl className="my-4 grid grid-cols-2 gap-3 sm:grid-cols-4 lg:grid-cols-6">
                <Metric label="Started">{session.started_at ? <When at={session.started_at} /> : '–'}</Metric>
                <Metric label="Duration">{duration(session.duration_seconds)}</Metric>
                <Metric label="Prompts">{session.prompts}</Metric>
                <Metric label="Tool calls">{compact(session.tool_calls)}</Metric>
                <Metric label="Tool errors">
                    {session.tool_errors}
                    {session.tool_error_rate !== null && ` (${Math.round(session.tool_error_rate * 100)}%)`}
                </Metric>
                <Metric label="Retries">{session.retries}</Metric>
                <Metric label="Agent errors">{session.errors}</Metric>
                <Metric label="Tokens in / out">
                    {compact(session.input_tokens)} / {compact(session.output_tokens)}
                </Metric>
                <Metric label="Tokens per prompt">
                    {session.tokens_per_prompt === null ? '–' : compact(session.tokens_per_prompt)}
                </Metric>
                <Metric label="Cost">{cost(session.cost_usd)}</Metric>
                <Metric label="First commit after">
                    {session.first_commit_seconds === null ? '–' : duration(session.first_commit_seconds)}
                </Metric>
                <Metric label="Pull request after">
                    {session.pull_seconds === null ? '–' : duration(session.pull_seconds)}
                </Metric>
                <Metric label="Outcome">
                    {[
                        session.commits > 0 && `${session.commits} commit${session.commits === 1 ? '' : 's'}`,
                        session.pushed_branch && 'pushed',
                        session.pull_merged ? 'PR merged' : session.pull_opened && 'PR opened',
                    ]
                        .filter(Boolean)
                        .join(', ') || '–'}
                </Metric>
                <Metric label="Tokens">{compact(tokens)}</Metric>
            </dl>

            <div className="grid gap-6 lg:grid-cols-2">
                <section>
                    <h2>Rating</h2>
                    <Rating session={session} />
                </section>
                <EvaluationBlock session={session} canEvaluate={can_evaluate} />
            </div>

            <nav aria-label="View" className="mt-6 flex gap-3">
                {(['prompts', 'transcript'] as const).map((which) =>
                    which === view ? (
                        <strong key={which} aria-current="page">
                            {which === 'prompts' ? `Prompts (${prompts.length})` : 'Transcript'}
                        </strong>
                    ) : (
                        <button key={which} type="button" className="px-2 py-0.5" onClick={() => setView(which)}>
                            {which === 'prompts' ? `Prompts (${prompts.length})` : 'Transcript'}
                        </button>
                    ),
                )}
            </nav>

            {view === 'prompts' ? (
                <section>
                    {prompts.length === 0 ? (
                        <p className="text-muted">The session has no prompt of a person.</p>
                    ) : (
                        <>
                            <p>
                                <CopyButton text={allPrompts} label="Copy all prompts" />
                            </p>
                            <ol className="flex flex-col gap-3">
                                {prompts.map((prompt, n) => (
                                    <li key={n} className="border-l-4 border-accent pl-3">
                                        <div className="flex items-center gap-2 text-xs text-muted">
                                            {prompt.at ? <When at={prompt.at} /> : `prompt ${n + 1}`}
                                            <CopyButton text={prompt.text} />
                                        </div>
                                        <pre className="whitespace-pre-wrap">{prompt.text}</pre>
                                    </li>
                                ))}
                            </ol>
                        </>
                    )}
                </section>
            ) : (
                <WholeTranscript chunk={chunk} />
            )}
        </AppLayout>
    );
}
