import { useEffect, useState } from 'react';

import type { BoxStatus, PullStatus } from '@/types/lists';

const EVERY_MS = 45_000;

function record(value: unknown): value is Record<string, unknown> {
    return typeof value === 'object' && value !== null;
}

function oneOf<T extends string>(value: unknown, words: readonly T[]): value is T {
    return typeof value === 'string' && (words as readonly string[]).includes(value);
}

function pull(value: unknown): value is PullStatus {
    return (
        record(value) &&
        typeof value.number === 'number' &&
        typeof value.url === 'string' &&
        /^https?:\/\//.test(value.url) &&
        typeof value.title === 'string' &&
        oneOf(value.state, ['draft', 'open', 'merged', 'closed']) &&
        oneOf(value.checks, ['passing', 'failing', 'pending', 'none']) &&
        oneOf(value.review, ['approved', 'changes_requested', 'required']) &&
        oneOf(value.mergeable, ['clean', 'conflicts', 'unknown'])
    );
}

function parse(value: unknown): BoxStatus | null {
    if (
        !record(value) ||
        !(value.pull === null || pull(value.pull)) ||
        !(value.issue_state === null || oneOf(value.issue_state, ['open', 'closed', 'merged'])) ||
        !(value.title === null || typeof value.title === 'string') ||
        typeof value.stale !== 'boolean'
    )
        return null;
    return value as unknown as BoxStatus;
}

/**
 * Where the Box's issue and pull request stand on GitHub, asked once the row is shown and every
 * 45 seconds while the tab is visible. A failed ask keeps the last answer and sets `failed`.
 */
export default function useBoxStatus(machine: string) {
    const [status, setStatus] = useState<BoxStatus | null>(null);
    const [failed, setFailed] = useState(false);

    useEffect(() => {
        const path = `/boxes/${encodeURIComponent(machine)}/status`;
        const controller = new AbortController();
        let timer: number | undefined;
        let asking = false;

        async function ask() {
            if (asking) return;
            asking = true;
            window.clearTimeout(timer);
            let next = null;
            try {
                const response = await fetch(path, {
                    signal: controller.signal,
                    cache: 'no-store',
                    credentials: 'same-origin',
                    headers: { Accept: 'application/json' },
                });
                if (response.ok) next = parse(await response.json());
            } catch {
                // Kept as the last answer, marked stale.
            }
            asking = false;
            if (controller.signal.aborted) return;
            if (next) setStatus(next);
            setFailed(!next);
            if (document.visibilityState === 'visible') timer = window.setTimeout(ask, EVERY_MS);
        }
        function shown() {
            if (document.visibilityState === 'visible') void ask();
            else window.clearTimeout(timer);
        }

        void ask();
        document.addEventListener('visibilitychange', shown);
        return () => {
            controller.abort();
            window.clearTimeout(timer);
            document.removeEventListener('visibilitychange', shown);
        };
    }, [machine]);

    return { status, stale: failed || !!status?.stale };
}
