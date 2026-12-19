import { Link } from '@inertiajs/react';

import BrainPageNote from '@/components/BrainPageNote';
import AppLayout from '@/layouts/AppLayout';
import type { ArchiveSummary } from '@/types/boxes';
import type { BrainPage } from '@/types/brain';
import { SESSION_AGENTS, type SessionAgent, sessionHref } from '@/types/sessions';

interface SessionRow {
    id: string;
    path: string;
    bytes: number;
    /** Seconds since the epoch. */
    modified: number;
    agent: SessionAgent;
    /** A subagent's transcript, listed under its session. */
    subagent: boolean;
}

interface Props {
    archive: ArchiveSummary;
    sessions: SessionRow[];
    /** Absent while the brain is not configured, or when the archive has no page there. */
    brain?: BrainPage;
}

export default function Show({ archive, sessions, brain }: Props) {
    return (
        <AppLayout>
            <h1>
                {archive.box_id && <span className="text-accent">{archive.box_id} </span>}
                {archive.machine}
            </h1>
            <p>
                <a href={archive.target.github_url}>{archive.target.label}</a>
                {archive.title && <> &middot; {archive.title}</>} &middot; launched by {archive.login} &middot; deleted{' '}
                {archive.deleted_at}
            </p>
            {archive.download && (
                <p>
                    <a href={`/archives/${archive.id}/download`} download>
                        Download {archive.file}
                    </a>
                </p>
            )}
            <p>
                <Link href={`/boxes/${archive.machine}/stats?range=30d&archive=${archive.id}`}>
                    Statistics of the last 30 days
                </Link>{' '}
                &middot;{' '}
                <Link href={`/stats?box=${archive.box_id ?? archive.machine}`}>
                    All its agent sessions: Claude Code, Codex, agy and T3
                </Link>
            </p>
            {brain && <BrainPageNote brain={brain} />}

            <h2>Agent sessions</h2>
            {sessions.length === 0 ? (
                <p className="text-muted">The archive holds no Claude Code, Codex or agy session.</p>
            ) : (
                <table>
                    <thead>
                        <tr>
                            <th>Session</th>
                            <th>Size</th>
                            <th>Last change</th>
                        </tr>
                    </thead>
                    <tbody>
                        {sessions.map((session) => (
                            <tr key={`${session.agent}/${session.path}`}>
                                <td className={session.subagent ? 'pl-6' : 'font-semibold'}>
                                    <Link
                                        href={sessionHref(
                                            `/archives/${archive.id}/sessions`,
                                            session.agent,
                                            session.id,
                                        )}
                                    >
                                        {session.id}
                                    </Link>{' '}
                                    <small className="text-muted">{SESSION_AGENTS[session.agent]}</small>
                                </td>
                                <td>{Math.max(1, Math.round(session.bytes / 1024))} KB</td>
                                <td>
                                    {new Date(session.modified * 1000).toISOString().slice(0, 16).replace('T', ' ')}
                                </td>
                            </tr>
                        ))}
                    </tbody>
                </table>
            )}

            <p>
                <Link href="/">Back to the Kitchen</Link>
            </p>
        </AppLayout>
    );
}
