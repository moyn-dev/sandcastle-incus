import { Link } from '@inertiajs/react';

import JobStateTag from '@/components/JobStateTag';
import type { JobSummary, MachineState } from '@/types/boxes';

const STATE_WORDS: Record<MachineState, string> = {
    running: 'running',
    stopped: 'stopped',
    absent: 'not on Sandcastle',
    unknown: 'unknown',
};

const UNDERWAY: Record<JobSummary['kind'], string> = {
    launch: 'launching',
    delete: 'deleting',
    stop: 'stopping',
    bake: 'baking',
    rebuild: 'rebuilding',
    build: 'building',
    keep: 'keeping',
};

/** Whether the job is still to finish: the Box is busy and its list polls. */
export function unfinished(job: JobSummary | null): boolean {
    return job !== null && (job.state === 'queued' || job.state === 'running');
}

/**
 * A Box's state in a list: its unfinished job, or its newest job when that failed, each linked to the job's page and
 * log; otherwise what Sandcastle says of its Machine.
 */
export default function BoxJobState({ box }: { box: { state: MachineState; job: JobSummary | null } }) {
    const { job } = box;
    if (job && unfinished(job)) {
        return (
            <Link href={`/jobs/${job.id}`}>
                {UNDERWAY[job.kind]} <JobStateTag state={job.state} />
            </Link>
        );
    }
    if (job?.state === 'failed') {
        return (
            <Link href={`/jobs/${job.id}`} className="text-bad">
                {job.kind} failed
            </Link>
        );
    }

    return <span>{STATE_WORDS[box.state]}</span>;
}
