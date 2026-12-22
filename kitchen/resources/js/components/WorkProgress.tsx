import type { Target } from '@/types/boxes';
import type { IssueState, PullStatus } from '@/types/lists';
import BoxIcon from './BoxIcon';

type Tone = 'ok' | 'bad' | 'accent' | 'done' | 'muted';
type Step = { name: string; detail: string; tone: Tone | null; failed?: boolean };

const text: Record<Tone, string> = {
    ok: 'text-ok',
    bad: 'text-bad',
    accent: 'text-accent',
    done: 'text-done',
    muted: 'text-muted',
};
const tint: Record<Tone, string> = {
    ok: 'bg-ok/10 text-ok',
    bad: 'bg-bad/10 text-bad',
    accent: 'bg-accent/10 text-accent',
    done: 'bg-done/10 text-done',
    muted: 'bg-code text-muted',
};
const solid: Record<Tone, string> = {
    ok: 'border-ok bg-ok',
    bad: 'border-bad bg-bad',
    accent: 'border-accent bg-accent',
    done: 'border-done bg-done',
    muted: 'border-muted bg-muted',
};
const states: Record<PullStatus['state'], Tone> = { draft: 'muted', open: 'ok', merged: 'done', closed: 'muted' };
const checks = {
    passing: ['checks passing', 'ok'],
    failing: ['checks failing', 'bad'],
    pending: ['checks running', 'accent'],
    none: null,
} as const;
const reviews = {
    approved: ['approved', 'ok'],
    changes_requested: ['changes requested', 'bad'],
    required: ['review required', 'muted'],
} as const;

function ongoing(pull: PullStatus): boolean {
    return pull.state === 'open' || pull.state === 'draft';
}

function troubled(pull: PullStatus): boolean {
    return (
        ongoing(pull) &&
        (pull.checks === 'failing' || pull.mergeable === 'conflicts' || pull.review === 'changes_requested')
    );
}

/** The pull request the card speaks of: one in trouble, else the newest ongoing, merged or closed one. */
function leading(pulls: PullStatus[]): PullStatus | undefined {
    return (
        pulls.find(troubled) ??
        pulls.find(ongoing) ??
        pulls.find((pull) => pull.state === 'merged') ??
        (pulls.length ? pulls[0] : undefined)
    );
}

function reviewStep(lead: PullStatus | undefined): Step {
    const step = { name: 'Review', tone: null };
    if (!lead || lead.state === 'closed') return { ...step, detail: '–' };
    if (lead.state === 'merged') return { ...step, detail: 'done', tone: 'done' };
    if (lead.review === 'changes_requested') return { ...step, detail: 'changes asked', tone: 'bad', failed: true };
    if (lead.review === 'approved') return { ...step, detail: 'approved', tone: 'ok' };
    return { ...step, detail: lead.state === 'draft' ? 'draft' : 'waiting' };
}

function steps(noun: Target['noun'], issue: IssueState | null, pulls: PullStatus[]): Step[] {
    const lead = leading(pulls);
    const broken = !!lead && ongoing(lead) && (lead.checks === 'failing' || lead.mergeable === 'conflicts');
    const counted = pulls.filter((pull) => pull.state !== 'closed');
    const merged = counted.filter((pull) => pull.state === 'merged').length;
    const track: Step[] = [
        {
            name: 'PR',
            detail: lead ? `#${lead.number}` : 'none yet',
            tone: lead ? (broken ? 'bad' : states[lead.state]) : null,
            failed: broken || lead?.state === 'closed',
        },
        reviewStep(lead),
        {
            name: 'Merged',
            detail: counted.length ? `${merged} of ${counted.length}` : '–',
            tone: lead?.state === 'merged' ? 'done' : null,
        },
    ];
    if (noun === 'issue')
        track.unshift({ name: 'Issue', detail: issue ?? '–', tone: issue === 'closed' ? 'done' : 'ok' });
    return track;
}

function next(
    noun: Target['noun'],
    issue: IssueState | null,
    pulls: PullStatus[],
    agents: { waiting: number; working: number },
    deletable: boolean,
): [Tone, string] {
    const lead = leading(pulls);
    if (!lead || lead.state === 'closed') {
        if (issue === 'closed' && noun === 'issue') return ['done', 'The issue is closed'];
        if (lead) return ['muted', `#${lead.number} was closed without a merge`];
        if (agents.waiting) return ['accent', 'An agent waits for you, no pull request yet'];
        return agents.working ? ['accent', 'Agent is working, no pull request yet'] : ['muted', 'No pull request yet'];
    }
    const name = `#${lead.number}`;
    if (lead.state === 'merged') {
        if (noun === 'issue' && issue === 'open') return ['ok', `${name} is merged, the issue is still open`];
        return ['done', deletable ? 'Done. The Box can be deleted' : `Done, ${name} is merged`];
    }
    const failing = lead.checks === 'failing';
    const conflicts = lead.mergeable === 'conflicts';
    if (failing || conflicts)
        return [
            'bad',
            `${name} has ${[failing && 'failing checks', conflicts && 'conflicts'].filter(Boolean).join(' and ')}`,
        ];
    if (lead.review === 'changes_requested') return ['bad', `A reviewer asked for changes on ${name}`];
    if (lead.state === 'draft') return ['accent', `${name} is still a draft`];
    if (lead.checks === 'pending') return ['accent', `Checks are running on ${name}`];
    if (lead.review === 'approved') return ['ok', `${name} is ready to merge`];
    return ['ok', `${name} waits for a review`];
}

/** The state of the Box's issue or pull request on GitHub, first thing on the card. */
export function TargetBadge({ noun, state }: { noun: Target['noun']; state: IssueState | 'draft' }) {
    const tone =
        state === 'open'
            ? 'ok'
            : state === 'draft'
              ? 'muted'
              : state === 'closed' && noun === 'pull request'
                ? 'muted'
                : 'done';
    return (
        <span
            className={`inline-flex shrink-0 items-center gap-1 rounded-full px-2.5 py-1 text-xs font-semibold [&_svg]:size-3.5 ${tint[tone]}`}
        >
            <BoxIcon name={noun === 'pull request' ? 'pull' : state === 'open' ? 'issue' : 'check'} />
            {noun === 'pull request' ? 'PR' : 'Issue'} {state}
        </span>
    );
}

function PullRow({ pull }: { pull: PullStatus }) {
    const check = checks[pull.checks];
    const review = reviews[pull.review];
    const chip = 'rounded-md px-1.5 py-0.5';
    return (
        <li className="min-w-0 py-1.5 text-xs" aria-label={`pull request #${pull.number}`}>
            <div className="flex min-w-0 items-baseline gap-1.5">
                <a href={pull.url} className="shrink-0 font-semibold">
                    #{pull.number}
                </a>
                <span className="min-w-0 flex-1 truncate" title={pull.title}>
                    {pull.title}
                </span>
                <span className={`${chip} shrink-0 font-semibold ${tint[states[pull.state]]}`}>{pull.state}</span>
            </div>
            {ongoing(pull) && (
                <div className="mt-1 flex flex-wrap gap-1.5">
                    {check && <span className={`${chip} ${tint[check[1]]}`}>{check[0]}</span>}
                    <span className={`${chip} ${tint[review[1]]}`}>{review[0]}</span>
                    {pull.mergeable === 'conflicts' && <span className={`${chip} ${tint.bad}`}>conflicts</span>}
                </div>
            )}
        </li>
    );
}

/** How far the Box's work has come from its issue to the merge, what happens next, and every pull request made for it. */
export default function WorkProgress({
    noun,
    issue,
    pulls,
    agents,
    deletable,
}: {
    noun: Target['noun'];
    issue: IssueState | null;
    pulls: PullStatus[];
    agents: { waiting: number; working: number };
    deletable: boolean;
}) {
    const track = steps(noun, issue, pulls);
    const [tone, sentence] = next(noun, issue, pulls, agents, deletable);
    return (
        <section aria-label="Progress" className="space-y-2.5">
            <ol className="flex text-center text-xs">
                {track.map((step, index) => (
                    <li key={step.name} className="relative min-w-0 flex-1 text-muted">
                        {index > 0 && (
                            <span
                                className={`absolute top-2.5 right-1/2 h-0.5 w-full ${step.tone ? solid[step.tone] : 'bg-border'}`}
                            />
                        )}
                        <span
                            className={`relative z-1 mx-auto grid size-5.5 place-items-center rounded-full border-2 text-card [&_svg]:size-3 [&_svg]:stroke-3 ${step.tone ? solid[step.tone] : 'border-border bg-card'}`}
                        >
                            {step.tone && <BoxIcon name={step.failed ? 'x' : 'check'} />}
                        </span>
                        <span className={`mt-1 block font-semibold ${step.tone ? text[step.tone] : ''}`}>
                            {step.name}
                        </span>
                        <span className="block truncate">{step.detail}</span>
                    </li>
                ))}
            </ol>
            <div className={`rounded-lg px-3 py-2 font-semibold ${tint[tone]}`}>{sentence}</div>
            {pulls.length > 0 && (
                <ul className="divide-y divide-border" aria-label="Pull requests">
                    {pulls.map((pull) => (
                        <PullRow key={pull.url} pull={pull} />
                    ))}
                </ul>
            )}
        </section>
    );
}
