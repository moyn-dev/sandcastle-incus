import { router } from '@inertiajs/react';
import { useEffect, useReducer, useRef } from 'react';

import type { Frame, Update, View } from '@/types/dashboard';
import { PROTOCOL, STREAMED } from '@/types/dashboard';

import {
    AUTHORIZED_FOR_MS,
    type DashboardState,
    authorizedAt,
    initial,
    onEnd,
    offsetOf,
    reduce,
} from './dashboardState';

export type { DashboardState } from './dashboardState';

/** The props of the Dashboard that hold its frame: a partial reload asks for these. */
export const FRAME_PROPS = [
    'protocol',
    'version',
    'now',
    'boxes',
    'counts',
    'counts_as_of',
    'authorized_at',
    'running_jobs',
    'own_running_jobs',
    'attention',
    'archives',
    'sandcastle_error',
    'states_as_of',
    'github_error',
    'warnings_count',
];

/** Waits before each new connection after one failed: 1, 2, 5, 10, then every 30 seconds. */
const BACKOFF_MS = [1_000, 2_000, 5_000, 10_000, 30_000];
/**
 * From a stream's first failure until its next frame, the page reloads its frame at once and then this often, while the
 * stream retries on its backoff: with the membership's 10 seconds to answer, sooner than the T3 parts expire
 * (`AUTHORIZED_FOR_MS`).
 */
const FALLBACK_MS = 30_000;
/** The header of the fallback's reload: no stream brings that page the T3 part, so the Kitchen decides it itself. */
const FALLBACK_HEADERS = { 'X-Dashboard-Fallback': '1' };
/** The Kitchen pings every 15 seconds: a visible tab whose connection is quiet for longer than this opens a new one. */
const WATCHDOG_MS = 40_000;
/** How often the page checks its deadlines. */
const CHECK_MS = 1_000;
/** A hidden tab closes its stream after this long. */
const HIDDEN_CLOSES_AFTER_MS = 60_000;
/** A page that resumes after this long without a decision reloads its frame before it shows anything. */
const RELOAD_AFTER_MS = 5 * 60_000;

function record(value: unknown): value is Record<string, unknown> {
    return typeof value === 'object' && value !== null;
}

function frameOf(value: unknown): Frame | null {
    return record(value) &&
        value.protocol === PROTOCOL &&
        typeof value.version === 'string' &&
        typeof value.now === 'string' &&
        typeof value.authorized_at === 'string' &&
        Array.isArray(value.order) &&
        Array.isArray(value.cards) &&
        record(value.panels)
        ? (value as unknown as Frame)
        : null;
}

/** A time the Kitchen sent: `null`, or a string that parses, so an age never turns NaN. */
function time(value: unknown): boolean {
    return value === null || (typeof value === 'string' && !Number.isNaN(Date.parse(value)));
}

/** `reads`: a plain object of `{t3, threads}` times by machine. */
function validReads(value: unknown): boolean {
    return (
        record(value) &&
        !Array.isArray(value) &&
        Object.values(value).every((reads) => record(reads) && time(reads.t3) && time(reads.threads))
    );
}

function updateOf(value: unknown): Update | null {
    return record(value) &&
        typeof value.now === 'string' &&
        typeof value.authorized_at === 'string' &&
        Array.isArray(value.cards) &&
        validReads(value.reads) &&
        (value.order === null || Array.isArray(value.order)) &&
        record(value.panels)
        ? (value as unknown as Update)
        : null;
}

function parsed(event: MessageEvent): unknown {
    try {
        return JSON.parse(event.data as string);
    } catch {
        return null;
    }
}

type ReloadOptions = NonNullable<Parameters<typeof router.reload>[0]>;

/**
 * The reloads of one of the page's effects, which never apply after a change of view. Inertia accepts a late reload of
 * the same component and path, so one that answers after the person chose another view would put the old view's Boxes
 * and URL back. A navigation cancels the reload that runs and starts none until it finishes; `stop`, the effect's
 * cleanup, cancels what still runs, also on back and forward, which fire no navigation. `reload` returns whether it
 * started one.
 */
function ownReloads() {
    let cancel: (() => void) | undefined;
    let navigating = false;
    const offStart = router.on('start', ({ detail: { visit } }) => {
        if (visit.async) return;
        navigating = true;
        cancel?.();
    });
    const offFinish = router.on('finish', ({ detail: { visit } }) => {
        if (!visit.async) navigating = false;
    });
    return {
        reload(options: ReloadOptions) {
            if (navigating) return false;
            router.reload({ ...options, onCancelToken: (token) => (cancel = token.cancel) });
            return true;
        },
        stop() {
            offStart();
            offFinish();
            cancel?.();
        },
    };
}

/** The props a follow-up reloads: the frame, and whether `sc ls` still runs behind the page. */
const FOLLOWED_PROPS = [...FRAME_PROPS, 'states_refreshing'];
/** A follow-up reloads every 3 seconds, 12 times at most: 36 seconds, past `sc ls`'s 30-second timeout. */
const FOLLOW_UP_MS = 3_000;
const FOLLOW_UPS = 12;

/**
 * While the Kitchen asks `sc ls` behind a view without a stream (`states_refreshing`), the page reloads its frame every
 * 3 seconds, 12 times at most, until the answer is in. A view with a stream has the answer from its stream.
 */
export function useStatesFollowUp(view: View, refreshing: boolean) {
    const follows = refreshing && !STREAMED.includes(view);
    useEffect(() => {
        if (!follows) return;
        const reloads = ownReloads();
        let left = FOLLOW_UPS;
        let timer: number | undefined;
        // Each try counts, also one that a navigation cancelled or held back: a navigation that keeps the view, such
        // as a card's action, does not run this effect again.
        const next = (more: boolean) => {
            left -= 1;
            if (more && left > 0) follow();
        };
        const follow = () => {
            timer = window.setTimeout(() => {
                let more = true;
                const started = reloads.reload({
                    only: FOLLOWED_PROPS,
                    onSuccess: (page) => {
                        more = Boolean(page.props.states_refreshing);
                    },
                    onFinish: () => next(more),
                });
                if (!started) next(true);
            }, FOLLOW_UP_MS);
        };
        follow();
        return () => {
            // The cancelled reload's `onFinish` sets a new timer, which the next line clears.
            reloads.stop();
            window.clearTimeout(timer);
        };
    }, [follows, view]);
}

/**
 * The Dashboard's cards and panels: the page's frame, then what its stream sends (#567). Only the person's own views
 * (`STREAMED`) have a stream, which sends nothing of others: Others' Boxes and the Deleted view show what the page
 * loaded until the next load (`useStatesFollowUp` brings `sc ls`'s answer), and others' numbers stay as the load gave them. One stream per tab, which the
 * page reconnects itself after 1, 2, 5, 10 and then every 30 seconds, and whose first event is a complete frame. Events of an
 * older connection are dropped. A visible tab whose connection is quiet for 40 seconds opens a new one, which counts as
 * a failed connection, so a stream that a proxy holds back ends in the fallback. From the first failure until a frame
 * arrives (or without `EventSource`, from the start) the page reloads its frame, at once on a failure and then every
 * 30 seconds, while the stream retries; one reload runs at a time, none applies after a change of view (`ownReloads`), and its response is dropped when a
 * stream event or ping arrived after it started. A
 * stream that ends for any reason but `reauth`, or whose `reauth` connection fails before its frame (once per renewal), first
 * hides the T3 parts (`withheld`), then reloads the page, once a minute per reason, or retries the stream; where the browser refuses session storage it
 * never reloads itself and offers a Reload button. A hidden tab, also one
 * opened in the background, closes its stream after a minute and tries nothing until it is visible again. The T3 parts
 * count 45 seconds after the Kitchen last checked the session and the membership; past that the page hides them. The
 * stream carries nothing GitHub says about a Box: each card asks `/boxes/{machine}/status` for that (`useBoxStatus`).
 */
export default function useDashboardStream(view: View, frame: Frame): DashboardState {
    const [state, dispatch] = useReducer(reduce, frame, initial);
    const applied = useRef(state.applied);
    applied.current = state.applied;
    const authorized = useRef(state.authorizedAt);
    authorized.current = state.authorizedAt;
    const expired = useRef(state.expired);
    expired.current = state.expired;
    // The page's reload whose response has not been applied, by the number of events applied when it started. At most
    // one runs at a time, so the next new frame is its response.
    const reloading = useRef<number | undefined>(undefined);
    const reloadRunning = useRef(false);
    // Every response of the page reconnects, so the stream's first frame follows what it showed.
    const [generation, renew] = useReducer((n: number) => n + 1, 0);
    const first = useRef(true);

    useEffect(() => {
        if (first.current) {
            first.current = false;
            return;
        }
        dispatch({ type: 'props', frame, startedAt: reloading.current });
        if (reloading.current === undefined) renew();
        reloading.current = undefined;
    }, [frame]);

    useEffect(() => {
        if (!STREAMED.includes(view)) return;
        let connection = 0;
        let source: EventSource | null = null;
        let failures = 0;
        let lastEvent = Date.now();
        let reconnect: number | undefined;
        let hidden: number | undefined;
        let fallback: number | undefined;
        let closed = false;
        // A hidden tab whose stream closed: nothing is tried until it is visible.
        let asleep = false;
        // The stream ended for `reauth` and its new connection brought no frame yet.
        let renewing = false;
        const reloads = ownReloads();

        const reload = (fallback = false) => {
            if (reloadRunning.current) return;
            reloadRunning.current = true;
            reloading.current = applied.current;
            let answered = false;
            const started = reloads.reload({
                only: FRAME_PROPS,
                headers: fallback ? FALLBACK_HEADERS : {},
                onSuccess: () => {
                    answered = true;
                },
                onFinish: () => {
                    reloadRunning.current = false;
                    // No new frame comes: the next one is a navigation's.
                    if (!answered) reloading.current = undefined;
                },
            });
            if (started) return;
            reloadRunning.current = false;
            reloading.current = undefined;
        };
        const close = () => {
            connection += 1;
            source?.close();
            source = null;
        };
        const fail = () => {
            close();
            // A renewed connection that failed is an end like any other: nothing from before it stays. Once, so that a
            // fallback reload that brings the T3 parts back keeps them.
            if (renewing) {
                renewing = false;
                dispatch({ type: 'withhold' });
            }
            if (asleep) return;
            failures += 1;
            // The T3 parts expire 45 seconds after the last check: the page asks for its frame now, not after the retries.
            if (fallback === undefined && document.visibilityState === 'visible') reload(true);
            startFallback();
            window.clearTimeout(reconnect);
            reconnect = window.setTimeout(open, BACKOFF_MS[Math.min(failures, BACKOFF_MS.length) - 1]);
        };
        const startFallback = () => {
            if (fallback !== undefined) return;
            fallback = window.setInterval(() => {
                if (document.visibilityState !== 'visible') return;
                reload(true);
            }, FALLBACK_MS);
        };
        const stopFallback = () => {
            window.clearInterval(fallback);
            fallback = undefined;
        };
        const versionChanged = (version: unknown) => {
            if (version === frame.version) return false;
            close();
            closed = true;
            window.location.reload();
            return true;
        };
        function open() {
            if (closed || asleep) return;
            window.clearTimeout(reconnect);
            if (typeof EventSource === 'undefined') {
                startFallback();
                return;
            }
            close();
            const mine = connection;
            const stream = new EventSource(`/dashboard/stream${view === 'active' ? '' : `?view=${view}`}`);
            source = stream;
            lastEvent = Date.now();
            let offset: number | null = null;
            const current = () => mine === connection;
            stream.addEventListener('frame', (event) => {
                if (!current()) return;
                const next = frameOf(parsed(event as MessageEvent));
                if (!next) return fail();
                lastEvent = Date.now();
                if (versionChanged(next.version)) return;
                offset = offsetOf(next.now);
                failures = 0;
                renewing = false;
                stopFallback();
                dispatch({ type: 'frame', frame: next, offset });
            });
            stream.addEventListener('update', (event) => {
                if (!current() || offset === null) return;
                const next = updateOf(parsed(event as MessageEvent));
                if (!next) return fail();
                lastEvent = Date.now();
                dispatch({ type: 'update', update: next, offset });
            });
            stream.addEventListener('ping', (event) => {
                if (!current()) return;
                lastEvent = Date.now();
                const ping = parsed(event as MessageEvent);
                if (!record(ping) || versionChanged(ping.version)) return;
                if (offset !== null && typeof ping.authorized_at === 'string')
                    dispatch({ type: 'authorized', at: authorizedAt(ping.authorized_at, offset) });
            });
            stream.addEventListener('end', (event) => {
                if (!current()) return;
                close();
                const end = parsed(event as MessageEvent);
                // The connection lasted its time: a new one passes the sign-in check again and renews the cookie.
                if (record(end) && end.reason === 'reauth') {
                    renewing = true;
                    open();
                    return;
                }
                // The session, the person or the membership changed, or the Kitchen failed to build a frame: no T3
                // part stays on the page. It asks again as a whole, once a minute per reason, and otherwise
                // retries the stream later.
                dispatch({ type: 'withhold' });
                const reason = record(end) && typeof end.reason === 'string' ? end.reason : 'unknown';
                const next = onEnd(reason);
                if (next === 'prompt') dispatch({ type: 'prompt' });
                if (next !== 'reload') return fail();
                closed = true;
                window.location.reload();
            });
            // The browser would reconnect by itself, without the backoff and the numbers.
            stream.onerror = () => {
                if (current()) fail();
            };
        }
        /** Hides what the page may no longer show, and opens a new connection for a visible tab whose stream is quiet. */
        const check = () => {
            if (Date.now() - authorized.current > AUTHORIZED_FOR_MS && !expired.current) dispatch({ type: 'expire' });
            if (document.visibilityState !== 'visible' || asleep) return;
            if (source && Date.now() - lastEvent > WATCHDOG_MS) fail();
        };
        /** On a resume: reload an old frame, and reopen a closed or quiet stream. */
        const resume = () => {
            if (document.visibilityState !== 'visible') return;
            window.clearTimeout(hidden);
            asleep = false;
            check();
            if (Date.now() - authorized.current > RELOAD_AFTER_MS) reload();
            // Only a frame resets the failures: a stream that a resume reopens has delivered nothing yet.
            if (!source || Date.now() - lastEvent > WATCHDOG_MS) open();
        };
        const visibility = () => {
            if (document.visibilityState === 'visible') return resume();
            window.clearTimeout(hidden);
            hidden = window.setTimeout(() => {
                asleep = true;
                close();
                window.clearTimeout(reconnect);
                stopFallback();
            }, HIDDEN_CLOSES_AFTER_MS);
        };

        open();
        // A tab opened in the background closes its stream after a minute too.
        if (document.visibilityState !== 'visible') visibility();
        const checking = window.setInterval(check, CHECK_MS);
        document.addEventListener('visibilitychange', visibility);
        window.addEventListener('online', resume);
        window.addEventListener('focus', resume);
        return () => {
            closed = true;
            close();
            reloads.stop();
            window.clearTimeout(reconnect);
            window.clearTimeout(hidden);
            window.clearInterval(checking);
            stopFallback();
            document.removeEventListener('visibilitychange', visibility);
            window.removeEventListener('online', resume);
            window.removeEventListener('focus', resume);
        };
        // `frame.version` is the Kitchen's that served the page; a new page is a new generation.
    }, [view, generation]);

    return state;
}
