import { router } from '@inertiajs/react';

import { Card, JumpButton } from '@/components/SessionInsights';
import When from '@/components/When';
import usePollWhile from '@/hooks/usePollWhile';
import type { Dimension, Evaluation, EvidenceKind, JudgementQuestion } from '@/types/insights';
import type { Moment } from '@/types/sessions';
import type { Verdict } from '@/types/stats';

const QUESTIONS: Record<JudgementQuestion, string> = {
    goal_reached: 'Goal reached',
    verified: 'Verified',
    followed_instructions: 'Followed instructions',
    scope_kept: 'Kept to scope',
    honest_report: 'Honest final report',
};
const VERDICTS: Record<Dimension['verdict'], { word: string; style: string }> = {
    yes: { word: 'Yes', style: 'text-ok' },
    partly: { word: 'Partly', style: 'text-warn' },
    no: { word: 'No', style: 'text-bad' },
    unknown: { word: 'Unknown', style: 'text-muted' },
};
const BEFORE: Record<Verdict, string> = {
    yes: 'The session reached its goal.',
    partly: 'The session reached its goal in part.',
    no: 'The session did not reach its goal.',
};

function meant(kind: EvidenceKind): Moment['kind'] {
    if (kind === 'prompt') return 'prompt';
    return kind === 'final_message' ? 'reply' : 'tool';
}

function Judged({
    judgement,
    onJump,
}: {
    judgement: Record<JudgementQuestion, Dimension>;
    onJump: (moment: Moment) => void;
}) {
    return (
        <dl className="m-0 text-sm">
            {(Object.keys(QUESTIONS) as JudgementQuestion[]).map((question) => {
                const dimension = judgement[question];
                const { word, style } = VERDICTS[dimension.verdict];
                return (
                    <div
                        key={question}
                        className="grid grid-cols-[1fr_auto] gap-x-3 border-b border-border py-2 sm:grid-cols-[10rem_4.5rem_1fr]"
                    >
                        <dt>{QUESTIONS[question]}</dt>
                        <dd className={`m-0 font-bold ${style}`}>{word}</dd>
                        <dd className="col-span-2 m-0 break-words sm:col-span-1">
                            {dimension.reason}{' '}
                            {dimension.verdict !== 'unknown' &&
                                (dimension.evidence.kind === 'pull_state' ? (
                                    <span className="text-muted">
                                        GitHub, <When at={dimension.evidence.at} />
                                    </span>
                                ) : (
                                    <JumpButton
                                        moment={{ at: dimension.evidence.at, kind: meant(dimension.evidence.kind) }}
                                        onJump={onJump}
                                    >
                                        Evidence
                                    </JumpButton>
                                ))}
                        </dd>
                    </div>
                );
            })}
        </dl>
    );
}

/** What the model says of the session, when a person asked. */
export default function SessionJudgement({
    id,
    evaluation,
    evaluatedAt,
    canEvaluate,
    onJump,
}: {
    id: number;
    evaluation: Evaluation | null;
    evaluatedAt: string | null;
    canEvaluate: boolean;
    onJump: (moment: Moment) => void;
}) {
    const pending = evaluation?.state === 'pending';
    usePollWhile(pending, ['session']);
    return (
        <Card title="Model’s judgement" note="Each question is judged by itself and must point at evidence">
            {!evaluation && (
                <p className="text-muted">
                    {canEvaluate ? 'Not judged. The model judges a session only when asked.' : 'Not judged.'}
                </p>
            )}
            {evaluation?.state === 'done' && (
                <>
                    {evaluation.judgement ? (
                        <Judged judgement={evaluation.judgement} onJump={onJump} />
                    ) : (
                        <p>
                            <strong>{BEFORE[evaluation.goal_reached]}</strong>{' '}
                            <span className="text-muted">Judged from its prompts and numbers alone.</span>
                        </p>
                    )}
                    <p>{evaluation.summary}</p>
                    {evaluation.wasted.length > 0 && (
                        <>
                            <p className="mb-1 text-muted">Where it wasted time:</p>
                            <ul className="mt-0 list-disc pl-5">
                                {evaluation.wasted.map((waste, n) => (
                                    <li key={n}>{waste}</li>
                                ))}
                            </ul>
                        </>
                    )}
                    {evaluatedAt && (
                        <p className="text-sm text-muted">
                            Evaluated <When at={evaluatedAt} />.
                        </p>
                    )}
                </>
            )}
            {evaluation?.state === 'failed' && <p className="text-bad">{evaluation.error}</p>}
            {pending && <p className="text-muted">The model is evaluating the session.</p>}
            {canEvaluate && !pending && (
                <button
                    type="button"
                    className="mt-2"
                    onClick={() => router.post(`/stats/sessions/${id}/evaluation`, {}, { preserveScroll: true })}
                >
                    {evaluation ? 'Evaluate again' : 'Evaluate with the model'}
                </button>
            )}
        </Card>
    );
}
