import { Link } from '@inertiajs/react';

import AppLayout from '@/layouts/AppLayout';
import type { Target } from '@/types/boxes';
import { type BoxState, type ListedSession, SESSION_AGENTS, sessionHref, WHY_NOT_RUNNING } from '@/types/sessions';

interface Props {
    machine: string;
    target: Target;
    state: BoxState;
    sessions: ListedSession[];
    /** The most sessions the list shows. */
    limit: number;
    /** Set when the Box did not answer. */
    error: string | null;
}

function size(bytes: number): string {
    if (bytes < 1024) {
        return `${bytes} B`;
    }
    if (bytes < 1024 * 1024) {
        return `${Math.round(bytes / 1024)} KB`;
    }
    return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
}

function when(seconds: number): string {
    return new Date(seconds * 1000).toLocaleString();
}

export default function Sessions({ machine, target, state, sessions, limit, error }: Props) {
    return (
        <AppLayout>
            <h1>Sessions of {machine}</h1>
            <p>
                The Claude Code, Codex and agy sessions on the Box for <Link href={target.path}>{target.label}</Link>,
                newest first. <Link href="/">All Boxes</Link>
            </p>
            {state !== 'running' && <p role="alert">{WHY_NOT_RUNNING[state]}</p>}
            {error && <p role="alert">{error} Reload to try again.</p>}
            {state === 'running' && !error && sessions.length === 0 && (
                <p className="text-muted">No agent session on this Box yet.</p>
            )}
            {sessions.length > 0 && (
                <table>
                    <thead>
                        <tr>
                            <th>Session</th>
                            <th>Agent</th>
                            <th>Last change</th>
                            <th>Size</th>
                        </tr>
                    </thead>
                    <tbody>
                        {sessions.map((session) => (
                            <tr key={`${session.agent}/${session.path}`}>
                                <td className={session.subagent ? 'pl-8' : undefined}>
                                    {session.subagent && <small className="text-muted">subagent </small>}
                                    <Link href={sessionHref(`/boxes/${machine}/sessions`, session.agent, session.id)}>
                                        <code>{session.id}</code>
                                    </Link>
                                </td>
                                <td>{SESSION_AGENTS[session.agent]}</td>
                                <td>{when(session.modified)}</td>
                                <td>{size(session.bytes)}</td>
                            </tr>
                        ))}
                    </tbody>
                </table>
            )}
            {sessions.length >= limit && (
                <p className="text-muted">The newest {limit} are listed. Older sessions stay on the Box.</p>
            )}
        </AppLayout>
    );
}
