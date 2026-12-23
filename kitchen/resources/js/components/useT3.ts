import { useEffect, useState } from 'react';

interface Device {
    id: string;
    label: string;
    device_type: string | null;
    linked_at: string | null;
    connected: boolean;
    last_active_at: string | null;
}

interface Thread {
    id: string;
    title: string;
    state: 'waiting' | 'working' | 'settled';
}

interface Links {
    pairing_url: string;
    app_link: string;
    minutes_left: number;
}

export interface T3 {
    devices: Device[];
    threads: Thread[];
    unused_link: boolean;
    expires_at: string | null;
    links: Links | null;
    /** When T3 was read: the tick's read for the list (#552), else when this page got the answer. */
    observed_at: string;
    /** How old the read was when the answer left the Kitchen, by the Kitchen's clock (0 for a read of the Box itself). */
    age_seconds: number;
    /** When this page got the answer, by the browser's clock: the age grows from here, so the two clocks are never compared. */
    received_at: number;
    /** The Kitchen's read is older than the tick's limit, or the tick's last read failed. */
    stale: boolean;
}

/** Failed reads in a row after which the card says T3 is unavailable (#552). */
export const UNAVAILABLE_AFTER_FAILURES = 3;
/** Age of the last known state after which the card says T3 is unavailable (#552). */
export const UNAVAILABLE_AFTER_MS = 2 * 60_000;

/** How old the known state is now: its age at the Kitchen plus the time since the page got it. */
export function ageMs(state: Pick<T3, 'age_seconds' | 'received_at'>, now: number) {
    return state.age_seconds * 1000 + Math.max(0, now - state.received_at);
}

/** Whether the card says "T3 unavailable": a read failed and nothing was ever known, several reads failed in a row, or what it knows is too old. */
export function unavailable(
    failures: number,
    state: Pick<T3, 'age_seconds' | 'received_at'> | null | undefined,
    now: number,
) {
    if (!state) return failures > 0;
    return failures >= UNAVAILABLE_AFTER_FAILURES || ageMs(state, now) > UNAVAILABLE_AFTER_MS;
}

function record(value: unknown): value is Record<string, unknown> {
    return typeof value === 'object' && value !== null;
}

function nullableString(value: unknown) {
    return value === null || typeof value === 'string';
}

function device(value: unknown): value is Device {
    return (
        record(value) &&
        typeof value.id === 'string' &&
        typeof value.label === 'string' &&
        nullableString(value.device_type) &&
        nullableString(value.linked_at) &&
        typeof value.connected === 'boolean' &&
        nullableString(value.last_active_at)
    );
}

function thread(value: unknown): value is Thread {
    return (
        record(value) &&
        typeof value.id === 'string' &&
        typeof value.title === 'string' &&
        (value.state === 'waiting' || value.state === 'working' || value.state === 'settled')
    );
}

function parse(value: unknown, fresh: boolean): T3 | null {
    if (
        !record(value) ||
        !Array.isArray(value.devices) ||
        !value.devices.every(device) ||
        !Array.isArray(value.threads) ||
        !value.threads.every(thread) ||
        typeof value.unused_link !== 'boolean' ||
        !nullableString(value.expires_at) ||
        (value.observed_at !== undefined && typeof value.observed_at !== 'string') ||
        (value.stale !== undefined && typeof value.stale !== 'boolean') ||
        (value.age_seconds !== undefined && typeof value.age_seconds !== 'number')
    )
        return null;

    const links = value.links;
    let pairing = null;
    if (
        fresh &&
        value.unused_link &&
        record(links) &&
        typeof links.pairing_url === 'string' &&
        /^https?:\/\//.test(links.pairing_url) &&
        typeof links.app_link === 'string' &&
        links.app_link.startsWith('t3code://') &&
        typeof links.minutes_left === 'number'
    ) {
        pairing = { pairing_url: links.pairing_url, app_link: links.app_link, minutes_left: links.minutes_left };
    }
    return {
        devices: value.devices,
        threads: value.threads,
        unused_link: value.unused_link,
        expires_at: value.expires_at,
        links: pairing,
        observed_at: typeof value.observed_at === 'string' ? value.observed_at : new Date().toISOString(),
        age_seconds: typeof value.age_seconds === 'number' && value.age_seconds > 0 ? value.age_seconds : 0,
        received_at: Date.now(),
        stale: value.stale === true,
    };
}

/** What is known after a failed read: the last state, without its pairing link and countdown, which may be gone. */
function failed(last: T3 | null | undefined): T3 | null {
    return last ? { ...last, unused_link: false, expires_at: null, links: null, stale: true } : null;
}

export function remaining(state: T3 | null | undefined, now: number) {
    if (!state?.unused_link) return null;
    if (!state.expires_at) return 'Unused link';
    const seconds = Math.ceil((Date.parse(state.expires_at) - now) / 1000);
    if (!(seconds > 0)) return null;
    return `Unused link · ${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, '0')} left`;
}

export function useT3(machine: string, enabled: boolean, open: boolean) {
    const path = `/boxes/${encodeURIComponent(machine)}/t3`;
    const [state, setState] = useState<T3 | null>();
    const [failures, setFailures] = useState(0);
    const [pending, setPending] = useState(false);
    const [error, setError] = useState<string | null>(null);

    useEffect(() => {
        if (!enabled || pending) return;
        const controller = new AbortController();
        const { signal } = controller;
        let timer: number;
        async function poll() {
            let next: T3 | null = null;
            try {
                const response = await fetch(open ? `${path}?fresh=1` : path, {
                    signal,
                    cache: 'no-store',
                    headers: { Accept: 'application/json' },
                });
                if (response.ok) next = parse(await response.json(), open);
            } catch {
                // A failed read must also clear any previously visible link.
            }
            if (signal.aborted) return;
            const read = next;
            setState((last) => read ?? failed(last));
            setFailures((n) => (read ? 0 : n + 1));
            timer = window.setTimeout(poll, open ? 5000 : 30000);
        }
        void poll();
        return () => {
            controller.abort();
            window.clearTimeout(timer);
        };
    }, [enabled, open, path, pending]);

    async function mutate(action: 'create' | 'revoke' | { disconnect: string }) {
        setPending(true);
        setError(null);
        const suffix = typeof action === 'string' ? 'pairing' : `sessions/${encodeURIComponent(action.disconnect)}`;
        try {
            const token = document.cookie.match(/(?:^|;\s*)XSRF-TOKEN=([^;]+)/)?.[1];
            const response = await fetch(`${path}/${suffix}`, {
                method: action === 'create' ? 'POST' : 'DELETE',
                headers: { Accept: 'application/json', 'X-XSRF-TOKEN': decodeURIComponent(token ?? '') },
                redirect: 'error',
            });
            if (response.status !== 204) {
                const body: unknown = await response.json();
                setError(record(body) && typeof body.message === 'string' ? body.message : 'Could not update T3.');
            } else {
                setState(undefined);
                setFailures(0);
            }
        } catch {
            setError('Could not update T3. Check your connection and try again.');
        } finally {
            setPending(false);
        }
    }

    function reset() {
        setError(null);
        setState(undefined);
        setFailures(0);
    }

    return { state, failures, pending, error, mutate, reset };
}
