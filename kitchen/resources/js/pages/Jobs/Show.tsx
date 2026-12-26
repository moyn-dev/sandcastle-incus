import { Deferred, Form, Link } from '@inertiajs/react';

import JobStateTag from '@/components/JobStateTag';
import PairingQrCode, { usePairingPoll } from '@/components/PairingQrCode';
import usePollWhile from '@/hooks/usePollWhile';
import AppLayout from '@/layouts/AppLayout';
import type { JobState, Target } from '@/types/boxes';

interface Job {
    id: number;
    kind: 'launch' | 'delete' | 'stop' | 'bake' | 'rebuild' | 'build' | 'keep';
    state: JobState;
    machine: string;
    /** The Box's visible ID, such as `B-42`; `null` for a bake and for a job from before IDs were kept. */
    box_id: string | null;
    login: string;
    started_at: string | null;
    seconds: number | null;
    exit: number | null;
    failure: string | null;
    /** The build job a Launch waits for while its Dockerfile image is built; `null` otherwise. */
    waits_for: number | null;
}

/** The newest build of the repository: what its new Boxes boot. */
interface CurrentImage {
    alias: string;
    fingerprint: string;
    commit: string;
}

/** The Dockerfile image the Box was created from, and how it stands beside the repository's newest build. */
interface ImageState {
    alias: string;
    fingerprint: string;
    /** The default branch's commit it was built from; `null` when the Kitchen does not find the image. */
    commit: string | null;
    current: CurrentImage | null;
    drift: 'none' | 'rebuilt' | 'key_changed' | 'unknown';
    error: string | null;
    /** Where a Kitchen admin rebuilds the repository's image; `null` for everyone else. */
    rebuild_path: string | null;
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
    /** Deferred; `null` for a Box that was not created from a Dockerfile image. */
    image?: ImageState | null;
}

const DRIFT_WORDS: Record<ImageState['drift'], string> = {
    none: 'The Box runs the image new Boxes of this repository boot.',
    rebuilt:
        'The image was built again since: new Boxes boot the newer one. The Box keeps its disk; delete it and launch it again to boot the new image.',
    key_changed:
        'The default branch builds another image now. The Box keeps its disk; delete it and launch it again to boot the new image.',
    unknown: 'The Kitchen finds no newer build of this repository to compare with.',
};

function short(fingerprint: string): string {
    return fingerprint.slice(0, 12);
}

function DockerfileImage({ image }: { image: ImageState }) {
    return (
        <section aria-label="Dockerfile image">
            <h2>Dockerfile image</h2>
            <dl className="grid grid-cols-[max-content_1fr] gap-x-4 gap-y-1">
                <dt className="text-muted">Alias</dt>
                <dd>
                    <code>{image.alias}</code>
                </dd>
                <dt className="text-muted">Fingerprint</dt>
                <dd>
                    <code title={image.fingerprint}>{short(image.fingerprint)}</code>
                </dd>
                <dt className="text-muted">Built from</dt>
                <dd>{image.commit ? <code>{image.commit.slice(0, 12)}</code> : 'not known'}</dd>
                {image.current && image.drift !== 'none' && (
                    <>
                        <dt className="text-muted">Newest build</dt>
                        <dd>
                            <code title={image.current.fingerprint}>{short(image.current.fingerprint)}</code> from{' '}
                            <code>{image.current.commit.slice(0, 12)}</code>
                        </dd>
                    </>
                )}
            </dl>
            <p className={image.drift === 'none' ? 'text-muted' : ''}>{DRIFT_WORDS[image.drift]}</p>
            {image.error && <p role="alert">{image.error}</p>}
            {image.rebuild_path && (
                <Form action={image.rebuild_path} method="post">
                    {({ processing }) => (
                        <button type="submit" disabled={processing}>
                            {processing ? 'Starting the rebuild…' : 'Rebuild the image'}
                        </button>
                    )}
                </Form>
            )}
        </section>
    );
}

const JOB_TITLES: Record<Job['kind'], string> = {
    launch: 'Launch',
    delete: 'Delete',
    stop: 'Stop',
    bake: 'Bake',
    rebuild: 'Image rebuild',
    build: 'Image build',
    keep: 'Keep',
};

const OUTCOME_COLORS: Record<NonNullable<Phase['outcome']>, string> = {
    done: 'text-ok',
    already: 'text-muted',
    skipped: 'text-muted',
    failed: 'text-bad',
};

export default function Show({ job, target, phases, notes, links, image }: Props) {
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
            {job.waits_for !== null && unfinished && (
                <p>
                    Waiting for its Dockerfile image:{' '}
                    <Link href={`/jobs/${job.waits_for}`}>build job {job.waits_for}</Link>. The build&rsquo;s log
                    follows below as it goes.
                </p>
            )}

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

            {/* Inertia v3 throws on a null fallback, which blanked every job page (v0.69.0). */}
            <Deferred data="image" fallback={<></>}>
                {image ? <DockerfileImage image={image} /> : null}
            </Deferred>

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
