import { Link } from '@inertiajs/react';

import AppLayout from '@/layouts/AppLayout';
import type { ArchiveSummary } from '@/types/boxes';
import { SESSION_AGENTS, type SessionAgent } from '@/types/sessions';

interface Entry {
    kind: 'prompt' | 'reply' | 'thinking' | 'tool' | 'result' | 'pull_request' | 'title' | 'cost';
    at: string;
    text: string;
    /** A tool call's tool. */
    name: string;
    /** Pairs a tool call with its result. */
    ref: string;
    error: boolean;
}

interface Props {
    archive: ArchiveSummary;
    agent: SessionAgent;
    session: { id: string; path: string; bytes: number };
    /** The transcript is longer than what is shown: its end is shown. */
    clipped: boolean;
    entries: Entry[];
}

function time(at: string): string {
    return at.slice(11, 19);
}

function Block({ entry, result }: { entry: Entry; result: Entry | undefined }) {
    switch (entry.kind) {
        case 'tool':
            return (
                <details className={result?.error ? 'text-bad' : undefined}>
                    <summary className="cursor-pointer">
                        <small className="text-muted">{time(entry.at)}</small> <b>{entry.name}</b>{' '}
                        <code>{entry.text}</code>
                    </summary>
                    {result?.text && <pre className="log">{result.text}</pre>}
                </details>
            );
        case 'result':
            return (
                <details className={entry.error ? 'text-bad' : undefined}>
                    <summary className="cursor-pointer">
                        <small className="text-muted">{time(entry.at)}</small> <b>result</b>
                    </summary>
                    <pre className="log">{entry.text}</pre>
                </details>
            );
        case 'thinking':
            return (
                <details open>
                    <summary className="cursor-pointer">
                        <small className="text-muted">{time(entry.at)}</small> thinking
                    </summary>
                    <pre className="log text-muted">{entry.text}</pre>
                </details>
            );
        case 'pull_request':
            return (
                <p>
                    <small className="text-muted">{time(entry.at)}</small> pull request{' '}
                    <a href={entry.text}>{entry.text}</a>
                </p>
            );
        case 'title':
        case 'cost':
            return (
                <p className="text-muted">
                    <small>{time(entry.at)}</small> {entry.kind}: {entry.text}
                </p>
            );
        default:
            return (
                <div className={entry.kind === 'prompt' ? 'border-l-4 border-accent pl-3' : undefined}>
                    <small className="text-muted">
                        {time(entry.at)} {entry.kind}
                    </small>
                    <pre className="whitespace-pre-wrap">{entry.text}</pre>
                </div>
            );
    }
}

export default function Session({ archive, agent, session, clipped, entries }: Props) {
    const results = new Map(entries.filter((e) => e.kind === 'result' && e.ref).map((e) => [e.ref, e]));
    const calls = new Set(entries.filter((e) => e.kind === 'tool' && e.ref).map((e) => e.ref));
    const seen = new Set<string>();
    const shown = entries.filter((entry) => {
        if (entry.kind === 'result' && calls.has(entry.ref)) {
            return false;
        }
        if (entry.kind === 'title' || entry.kind === 'pull_request') {
            // Claude Code writes the title again with each turn, and a pull request's link more than once.
            const key = `${entry.kind}:${entry.text}`;
            if (seen.has(key)) {
                return false;
            }
            seen.add(key);
        }
        return true;
    });

    return (
        <AppLayout>
            <h1>{session.id}</h1>
            <p>
                A {SESSION_AGENTS[agent]} session of <code>{archive.machine}</code>, from its archive.{' '}
                {clipped && `It is long: its end is shown.${archive.download ? ' The download has all of it.' : ''}`}
            </p>
            {shown.length === 0 && <p className="text-muted">Nothing in this session reads as a transcript.</p>}
            <div className="flex flex-col gap-2">
                {shown.map((entry, index) => (
                    <Block
                        key={index}
                        entry={entry}
                        result={entry.kind === 'tool' ? results.get(entry.ref) : undefined}
                    />
                ))}
            </div>
            <p>
                <Link href={`/archives/${archive.id}`}>All sessions of this Box</Link>
            </p>
        </AppLayout>
    );
}
