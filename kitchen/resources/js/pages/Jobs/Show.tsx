import { Link } from '@inertiajs/react';

import JobStateTag from '@/components/JobStateTag';
import PairingQrCode, { usePairingPoll } from '@/components/PairingQrCode';
import usePollWhile from '@/hooks/usePollWhile';
import AppLayout from '@/layouts/AppLayout';
import type { JobState, Target } from '@/types/boxes';

interface Job {
    id: number;
    kind: 'launch' | 'delete' | 'stop' | 'bake' | 'rebuild';
    state: JobState;
    machine: string;
    /** The Box's visible ID, such as `B-42`; `null` for a bake and for a job from before IDs were kept. */
    box_id: string | null;
    login: string;
    started_at: string | null;
    seconds: number | null;
    exit: number | null;
    failure: string | null;
}

interface Phase {
    id: number;
    number: number;
    name: string;
    /** `null` while the phase runs. */
    outcome: 'done' | 'already' | 'skipped' | 'failed' | null;
    seconds: number | null;
    lines: string[];
}

/** The ways into the Box's T3. Only the launcher gets them, for as long as the pairing link is valid. */
interface Links {
    pairing_url: string;
    thread_url: string | null;
    app_link: string;
    minutes_left: number;
    /** The Box's own HTTPS hostname; null when the Launch Project has no Project Domain. */
    hostname: string | null;
}

interface Props {
    job: Job;
    target: Target;
    phases: Phase[];
    /** Lines the Kitchen wrote before the first phase and after the last. */
    notes: string[];
    links: Links | null;
}

const JOB_TITLES: Record<Job['kind'], string> = {
    launch: 'Launch',
    delete: 'Delete',
    stop: 'Stop',
    bake: 'Bake',
    rebuild: 'Image rebuild',
};

const OUTCOME_COLORS: Record<NonNullable<Phase['outcome']>, string> = {
    done: 'text-ok',
    already: 'text-muted',
    skipped: 'text-muted',
    failed: 'text-bad',
};

export default function Show({ job, target, phases, notes, links }: Props) {
    const unfinished = job.state === 'queued' || job.state === 'running';
    usePollWhile(unfinished, ['job', 'phases', 'notes', 'links']);
    usePairingPoll(links !== null && !unfinished);

    return (
        <AppLayout>
            <h1>
                {JOB_TITLES[job.kind]} of {job.box_id && <span className="text-accent">{job.box_id} </span>}
                {job.machine}
            </h1>
            <p>
                <JobStateTag state={job.state} /> &middot; <Link href={target.path}>{target.label}</Link> &middot; by{' '}
                {job.login}
                {job.seconds !== null && (
                    <> &middot; {unfinished ? `running for ${job.seconds}s` : `took ${job.seconds}s`}</>
                )}
            </p>

            {job.state === 'queued' && (
                <p className="text-muted">Waiting for the Kitchen&rsquo;s worker to pick it up.</p>
            )}
            {job.failure && <p role="alert">{job.failure}</p>}

            {links && (
                <section aria-label="Open the Box">
                    <h2>Open the Box</h2>
                    <ol className="list-decimal pl-6">
                        <li>
                            <a href={links.pairing_url} target={job.machine} rel="noreferrer">
                                Pair this browser with the Box&rsquo;s T3
                            </a>{' '}
                            (the link is valid for {links.minutes_left} more{' '}
                            {links.minutes_left === 1 ? 'minute' : 'minutes'}).
                        </li>
                        {links.thread_url && (
                            <li>
                                <a href={links.thread_url} target={job.machine} rel="noreferrer">
                                    Open the thread for this {target.noun}
                                </a>
                                .
                            </li>
                        )}
                    </ol>
                    <p>
                        Or <a href={links.app_link}>add the Box to the T3 desktop app</a>.
                    </p>
                    <PairingQrCode key={links.pairing_url} url={links.pairing_url} />
                    <p className="text-muted">
                        {links.hostname
                            ? `The links are on the Box's hostname, ${links.hostname}, which only the tenant's network reaches.`
                            : "The links are on the Box's private address, which only the tenant's network reaches."}
                    </p>
                </section>
            )}
            {job.kind === 'launch' && job.state === 'done' && !links && (
                <p className="text-muted">
                    Pairing links work once and expire after 15 minutes. Open the <Link href="/">Dashboard</Link> to
                    create a new link.
                </p>
            )}

            <h2>Phases</h2>
            {phases.length === 0 && <p className="text-muted">Nothing has run yet.</p>}
            {phases.map((phase, index) => (
                <details
                    key={phase.id}
                    open={phase.outcome === null || phase.outcome === 'failed' || index === phases.length - 1}
                >
                    <summary className="cursor-pointer py-1">
                        <span className="font-semibold">
                            {phase.number}. {phase.name}
                        </span>{' '}
                        {phase.outcome === null ? (
                            <span className="text-accent">{unfinished ? 'running' : 'interrupted'}</span>
                        ) : (
                            <span className={OUTCOME_COLORS[phase.outcome]}>{phase.outcome}</span>
                        )}
                        {phase.seconds !== null && <span className="text-muted">, {phase.seconds}s</span>}
                    </summary>
                    {phase.lines.length > 0 && <pre className="log">{phase.lines.join('\n')}</pre>}
                </details>
            ))}
            {notes.length > 0 && <pre className="log">{notes.join('\n')}</pre>}

            <p>
                <Link href="/">Back to your Boxes</Link>
            </p>
        </AppLayout>
    );
}
