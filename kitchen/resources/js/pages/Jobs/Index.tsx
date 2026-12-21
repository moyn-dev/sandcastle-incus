import { Link, usePoll } from '@inertiajs/react';
import { useEffect } from 'react';

import JobStateTag from '@/components/JobStateTag';
import When from '@/components/When';
import AppLayout from '@/layouts/AppLayout';
import type { ListedJob } from '@/types/lists';

interface Props {
    running: ListedJob[];
    past: ListedJob[];
    github_error: string | null;
}

const KIND_WORDS: Record<string, string> = {
    launch: 'Launch',
    delete: 'Delete',
    stop: 'Stop',
    bake: 'Bake',
    rebuild: 'Image rebuild',
    build: 'Image build',
};

function JobTable({ jobs }: { jobs: ListedJob[] }) {
    return (
        <table>
            <thead>
                <tr>
                    <th>Job</th>
                    <th>Box</th>
                    <th>Who</th>
                    <th>State</th>
                </tr>
            </thead>
            <tbody>
                {jobs.map((job) => (
                    <tr key={job.id}>
                        <td>
                            <Link href={`/jobs/${job.id}`}>
                                {KIND_WORDS[job.kind] ?? job.kind} #{job.id}
                            </Link>
                            <div className="text-sm text-muted">
                                {job.repository}
                                {job.started_at && (
                                    <>
                                        , started <When at={job.started_at} />
                                    </>
                                )}
                            </div>
                        </td>
                        <td className="whitespace-nowrap">
                            <code>{job.machine}</code>
                        </td>
                        <td>{job.login}</td>
                        <td>
                            <JobStateTag state={job.state} />
                            {job.seconds !== null && (
                                <span className="text-sm text-muted">
                                    {' '}
                                    {job.state === 'done' || job.state === 'failed'
                                        ? `took ${job.seconds}s`
                                        : `for ${job.seconds}s`}
                                </span>
                            )}
                        </td>
                    </tr>
                ))}
            </tbody>
        </table>
    );
}

export default function Index({ running, past, github_error }: Props) {
    const { start, stop } = usePoll(10000, { only: ['running', 'past', 'github_error'] }, { autoStart: false });
    const anyRunning = running.length > 0;

    useEffect(() => {
        if (anyRunning) {
            start();
        } else {
            stop();
        }
    }, [anyRunning, start, stop]);

    return (
        <AppLayout>
            <h1>Jobs</h1>
            {github_error && <p role="alert">{github_error}</p>}
            <h2>Running</h2>
            {anyRunning ? <JobTable jobs={running} /> : <p className="text-muted">Nothing is running.</p>}
            <h2>Past</h2>
            {past.length > 0 ? <JobTable jobs={past} /> : <p className="text-muted">No jobs yet.</p>}
        </AppLayout>
    );
}
