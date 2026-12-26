import { Link } from '@inertiajs/react';
import { useEffect, useState } from 'react';

import type { JobState } from '@/types/boxes';
import type { ToastJob } from '@/types/lists';

const POLL_MS = 3000;
const DONE_HIDES_AFTER_MS = 10000;

/** The job whose toast the person closed, so the next page does not show it again. */
let closedJob: number | null = null;

function unfinished(state: JobState): boolean {
    return state === 'queued' || state === 'running';
}

function said(job: ToastJob): [string, string] {
    const box = job.machine;
    if (job.kind === 'launch') {
        if (unfinished(job.state)) return [`Launching ${box}…`, 'see the job'];
        if (job.state === 'done') return [`${box} is ready.`, 'pair and open it'];
        return [`Launching ${box} failed.`, 'see the log'];
    }
    if (job.kind === 'keep') {
        if (unfinished(job.state)) return [`Keeping ${box}…`, 'see the job'];
        if (job.state === 'done') return [`${box} is kept.`, 'see the job'];
        return [`Keeping ${box} failed.`, 'see the log'];
    }
    const kind = job.kind === 'delete' ? 'Deleting' : 'Stopping';
    if (unfinished(job.state)) return [`${kind} ${box}…`, 'see the job'];
    if (job.state === 'done') return [`${kind} ${box} is done.`, 'see the job'];
    return [`${kind} ${box} failed.`, 'see the log'];
}

/** Follows the person's running job from page to page, and says once how it ended. */
export default function JobToast({ initial }: { initial: ToastJob }) {
    const [job, setJob] = useState(initial);
    const [closed, setClosed] = useState(closedJob === initial.id);

    useEffect(() => {
        setJob(initial);
        setClosed(closedJob === initial.id);
    }, [initial]);

    useEffect(() => {
        if (!unfinished(job.state)) {
            if (job.state !== 'done') return;
            const timer = window.setTimeout(() => setClosed(true), DONE_HIDES_AFTER_MS);
            return () => window.clearTimeout(timer);
        }
        const timer = window.setInterval(() => {
            if (document.visibilityState !== 'visible') return;
            void fetch(`/jobs/${job.id}/state`, { headers: { Accept: 'application/json' }, credentials: 'same-origin' })
                .then((response) => (response.ok ? (response.json() as Promise<ToastJob>) : null))
                .then((next) => {
                    if (next) setJob(next);
                })
                .catch(() => undefined);
        }, POLL_MS);
        return () => window.clearInterval(timer);
    }, [job.id, job.state]);

    if (closed || window.location.pathname === `/jobs/${job.id}`) return null;
    const [text, link] = said(job);
    const colors = job.state === 'failed' ? 'border-bad' : job.state === 'done' ? 'border-ok' : 'border-accent';

    return (
        <div
            role="status"
            data-job={job.id}
            data-state={job.state}
            className={`fixed right-4 bottom-4 z-10 flex items-center gap-3 rounded-lg border-2 bg-card px-4 py-2 text-sm shadow ${colors}`}
        >
            <span>{text}</span>
            <Link href={`/jobs/${job.id}`}>{link}</Link>
            <button
                type="button"
                aria-label="Close"
                className="px-2 py-0"
                onClick={() => {
                    closedJob = job.id;
                    setClosed(true);
                }}
            >
                ×
            </button>
        </div>
    );
}
