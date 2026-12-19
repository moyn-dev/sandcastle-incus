import { Link, router } from '@inertiajs/react';
import { useEffect, useLayoutEffect, useRef, useState } from 'react';

import Transcript from '@/components/Transcript';
import AppLayout from '@/layouts/AppLayout';
import type { Target } from '@/types/boxes';
import {
    type BoxState,
    type Chunk,
    SESSION_AGENTS,
    type SessionAgent,
    sessionHref,
    type TranscriptEntry,
    WHY_NOT_RUNNING,
} from '@/types/sessions';

interface Props {
    machine: string;
    target: Target;
    state: BoxState;
    agent: SessionAgent;
    session: string;
    /** The newest read; `null` when the Box was not read. */
    chunk: Chunk | null;
    /** Set when the Box did not answer the last read. */
    error: string | null;
}

/** How long the page waits after one read before it asks for the next. */
const POLL_MS = 3000;
/** The most entries the page keeps. Older ones are dropped from the top. */
const KEPT = 3000;

interface Followed {
    entries: TranscriptEntry[];
    /** Where the next read goes on from; `null` until a read has come, so the first one reads the end. */
    offset: number | null;
    /** Where the shown transcript starts in the file. */
    start: number;
    passedOver: number;
    dropped: number;
    /** The file got shorter than what was read, so the page started over. */
    shrank: boolean;
}

function followed(chunk: Chunk | null): Followed {
    return {
        entries: chunk?.entries ?? [],
        offset: chunk?.to ?? null,
        start: chunk?.from ?? 0,
        passedOver: chunk?.passed_over ?? 0,
        dropped: 0,
        shrank: false,
    };
}

/** Adds a read to what is shown when it goes on from where the last one ended. The Kitchen moves
 * an offset past the end of the file back to the end, so a read from before the offset means the
 * file got shorter: the page starts over from that read. */
function append(shown: Followed, chunk: Chunk): Followed {
    if (shown.offset === null) {
        return followed(chunk);
    }
    if (chunk.from < shown.offset) {
        return { ...followed(chunk), shrank: true };
    }
    if (chunk.from !== shown.offset) {
        return shown;
    }
    const entries = [...shown.entries, ...chunk.entries];
    const dropped = Math.max(0, entries.length - KEPT);

    return {
        entries: entries.slice(dropped),
        offset: chunk.to,
        start: shown.start,
        passedOver: shown.passedOver + chunk.passed_over,
        dropped: shown.dropped + dropped,
        shrank: shown.shrank,
    };
}

function atBottom(): boolean {
    return window.innerHeight + window.scrollY >= document.documentElement.scrollHeight - 48;
}

export default function Session({ machine, target, state, agent, session, chunk, error }: Props) {
    const [shown, setShown] = useState(() => followed(chunk));
    const handled = useRef(chunk);
    const offset = useRef(shown.offset);
    const stick = useRef(true);
    offset.current = shown.offset;

    useEffect(() => {
        if (!chunk || chunk === handled.current) {
            return;
        }
        handled.current = chunk;
        stick.current = atBottom();
        setShown((current) => append(current, chunk));
    }, [chunk]);

    useLayoutEffect(() => {
        if (stick.current) {
            window.scrollTo(0, document.documentElement.scrollHeight);
        }
    }, [shown.entries.length]);

    // Sandcastle may not have answered this once; the next poll asks again.
    const live = state === 'running' || state === 'unknown';
    useEffect(() => {
        if (!live) {
            return;
        }
        let left = false;
        let timer = 0;
        const next = () => {
            timer = window.setTimeout(() => {
                router.reload({
                    only: ['state', 'chunk', 'error'],
                    data: offset.current === null ? { agent } : { agent, from: offset.current },
                    preserveUrl: true,
                    onFinish: () => {
                        if (!left) {
                            next();
                        }
                    },
                });
            }, POLL_MS);
        };
        next();

        return () => {
            left = true;
            window.clearTimeout(timer);
        };
    }, [live, agent]);

    return (
        <AppLayout>
            <h1>{session}</h1>
            <p>
                {live && <strong className="text-accent">live</strong>} A {SESSION_AGENTS[agent]} session on{' '}
                <code>{machine}</code>, the Box for <Link href={target.path}>{target.label}</Link>.{' '}
                <Link href={`/boxes/${machine}/sessions`}>All sessions of this Box</Link>
            </p>
            {state !== 'running' && <p role="alert">{WHY_NOT_RUNNING[state]}</p>}
            {error && <p role="alert">{error} The page keeps trying.</p>}
            {shown.shrank && (
                <p className="text-muted">The session&rsquo;s file got shorter. The page follows it from there.</p>
            )}
            {(shown.start > 0 || shown.dropped > 0) && (
                <p className="text-muted">
                    The start of this session is not shown.{' '}
                    <a
                        href={`${sessionHref(`/boxes/${machine}/sessions`, agent, session)}${agent === 'claude' ? '?' : '&'}from=0`}
                    >
                        Read it from the start
                    </a>
                    .
                </p>
            )}
            {shown.passedOver > 0 && (
                <p className="text-muted">
                    {shown.passedOver} {shown.passedOver === 1 ? 'record was' : 'records were'} too long to show.
                </p>
            )}
            {(live || chunk) && <Transcript entries={shown.entries} />}
        </AppLayout>
    );
}
