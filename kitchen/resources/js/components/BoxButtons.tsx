import { router } from '@inertiajs/react';

import { unfinished } from '@/components/BoxJobState';
import type { JobSummary, ListPage, MachineState, Target, Work } from '@/types/boxes';

/** What the buttons need to know of a Box. */
export interface ButtonBox {
    machine: string;
    target: Target;
    state: MachineState;
    /** The newest job of the Box. */
    job: JobSummary | null;
    /** What the last stop through the Kitchen found. */
    work: Work | null;
}

const WORK_WORDS: Record<Work, string> = {
    clean: 'work all pushed',
    not_pushed: 'work not pushed',
};

/** Launch again, Stop and Delete, for the Box's launcher. Each starts a job and stays on `from`, whose row shows it. */
export default function BoxButtons({ box, from }: { box: ButtonBox; from: ListPage }) {
    const busy = unfinished(box.job);
    const data = { return: from };

    return (
        <div className="flex flex-wrap items-center gap-2">
            <button
                type="button"
                disabled={busy}
                onClick={() => router.post(box.target.path, data, { preserveScroll: true })}
            >
                Launch again
            </button>
            {box.state === 'running' && (
                <button
                    type="button"
                    disabled={busy}
                    onClick={() => router.post(`/boxes/${box.machine}/stop`, data, { preserveScroll: true })}
                >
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
                        router.delete(`/boxes/${box.machine}`, { data, preserveScroll: true });
                    }
                }}
            >
                Delete
            </button>
            {box.work && <span className="text-sm text-muted">{WORK_WORDS[box.work]}</span>}
        </div>
    );
}
