import { usePoll } from '@inertiajs/react';
import { useEffect } from 'react';

import type { BrainPage } from '@/types/brain';

export default function BrainPageNote({ brain }: { brain: BrainPage }) {
    const { start, stop } = usePoll(10000, { only: ['brain'] }, { autoStart: false });

    useEffect(() => {
        if (brain.state === 'pending') {
            start();
        } else {
            stop();
        }
    }, [brain.state, start, stop]);

    if (brain.state === 'written' && brain.slug) {
        return (
            <p>
                Summary in the brain:{' '}
                {brain.url ? (
                    <a href={brain.url}>
                        <code>{brain.slug}</code>
                    </a>
                ) : (
                    <code>{brain.slug}</code>
                )}
            </p>
        );
    }
    if (brain.state === 'failed') {
        return (
            <p>
                No summary in the brain: given up after {brain.tries} {brain.tries === 1 ? 'try' : 'tries'}
                {brain.error && <>. {brain.error}</>}
            </p>
        );
    }

    return (
        <p className="text-muted">
            The summary for the brain is being written
            {brain.error && <>. The last try failed: {brain.error}. It is tried again shortly</>}.
        </p>
    );
}
