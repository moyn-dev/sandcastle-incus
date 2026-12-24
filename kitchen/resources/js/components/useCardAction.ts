import { router } from '@inertiajs/react';
import { useEffect, useState } from 'react';

import type { JobState } from '@/types/boxes';

const POLL_MS = 2000;

/** What a card's visit is sent with: its callbacks. */
export type VisitOptions = NonNullable<Parameters<typeof router.post>[2]>;

/** Where a stop, relaunch or delete from a card stands (#567). */
export type Pending =
    | { phase: 'sending' }
    /** The Kitchen accepted it and started this job, which the card follows to its end. */
    | { phase: 'following'; job: number }
    /** The Kitchen refused it, its job failed, or the request did not reach the Kitchen. */
    | { phase: 'failed'; message: string };

interface JobAnswer {
    state: JobState;
    failure: string | null;
}

function answer(value: unknown): JobAnswer | null {
    if (typeof value !== 'object' || value === null) return null;
    const { state, failure } = value as Record<string, unknown>;
    if (typeof state !== 'string') return null;
    return { state: state as JobState, failure: typeof failure === 'string' ? failure : null };
}

/**
 * A card's action: busy from the click until the job the Kitchen started for it ends, which it follows by its id through
 * `/jobs/{id}/state`, so a newer job of the Box cannot hide how this one ended. A refusal, a failed job and a request that
 * did not arrive each leave a line on the card; a cancelled one clears the busy state.
 */
export default function useCardAction() {
    const [pending, setPending] = useState<Pending | null>(null);
    const followed = pending?.phase === 'following' ? pending.job : null;

    useEffect(() => {
        if (followed === null) return;
        let stopped = false;
        const ask = async () => {
            try {
                const response = await fetch(`/jobs/${followed}/state`, {
                    headers: { Accept: 'application/json' },
                    credentials: 'same-origin',
                });
                const job = response.ok ? answer(await response.json()) : null;
                if (stopped || !job) return;
                if (job.state === 'done') setPending(null);
                else if (job.state === 'failed')
                    setPending({ phase: 'failed', message: job.failure ?? 'The job failed. See its log.' });
            } catch {
                // Asked again at the next turn.
            }
        };
        const timer = window.setInterval(() => void ask(), POLL_MS);
        void ask();
        return () => {
            stopped = true;
            window.clearInterval(timer);
        };
    }, [followed]);

    function act(visit: (options: VisitOptions) => void) {
        setPending({ phase: 'sending' });
        visit({
            preserveScroll: true,
            onSuccess: (page) => {
                const job = page.props.started_job;
                if (typeof job === 'number') setPending({ phase: 'following', job });
                else
                    setPending({
                        phase: 'failed',
                        message:
                            typeof page.props.status === 'string' ? page.props.status : 'The Kitchen did not start it.',
                    });
            },
            // A visit that another one cancelled may or may not have reached the Kitchen: the card stops waiting, and the
            // next frame shows the job if one started.
            onCancel: () => setPending((now) => (now?.phase === 'sending' ? null : now)),
            onError: () => setPending({ phase: 'failed', message: 'The Kitchen refused it.' }),
            onHttpException: () => {
                setPending({ phase: 'failed', message: 'The Kitchen could not do it. Try again.' });
                return false;
            },
            onNetworkError: () => {
                setPending({
                    phase: 'failed',
                    message: 'The Kitchen did not answer. Check your connection and try again.',
                });
                return false;
            },
        });
    }

    return {
        pending,
        busy: pending?.phase === 'sending' || pending?.phase === 'following',
        act,
        dismiss: () => setPending(null),
    };
}
