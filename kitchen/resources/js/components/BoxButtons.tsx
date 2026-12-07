import { router } from '@inertiajs/react';

import type { JobSummary, Work } from '@/types/boxes';

/** What the buttons need to know of a Box. */
export interface ButtonBox {
    machine: string;
    state: 'running' | 'stopped' | 'absent' | 'unknown';
    /** The newest job of the Box. */
    job: JobSummary | null;
    /** What the last stop through the Kitchen found. */
    work: Work | null;
}

const WORK_WORDS: Record<Work, string> = {
    clean: 'work all pushed',
    not_pushed: 'work not pushed',
};

/** Stop and Delete, for the Box's launcher. */
export default function BoxButtons({ box }: { box: ButtonBox }) {
    const busy = box.job !== null && (box.job.state === 'queued' || box.job.state === 'running');

    return (
        <div className="flex flex-wrap items-center gap-2">
            {box.state === 'running' && (
                <button type="button" disabled={busy} onClick={() => router.post(`/boxes/${box.machine}/stop`)}>
                    Stop
                </button>
            )}
            <button
                type="button"
                disabled={busy}
                onClick={() => {
                    if (
                        window.confirm(
                            `Delete ${box.machine}? Its agent sessions are archived first. Commits that are not pushed are lost.`,
                        )
                    ) {
                        router.delete(`/boxes/${box.machine}`);
                    }
                }}
            >
                Delete
            </button>
            {box.work && <span className="text-sm text-muted">{WORK_WORDS[box.work]}</span>}
        </div>
    );
}
