import { router } from '@inertiajs/react';
import { useEffect, useReducer, useRef } from 'react';

import type { CardData, Frame, HeldCard, Panels, Update, View } from '@/types/dashboard';
import { PROTOCOL } from '@/types/dashboard';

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
    'attention',
    'archives',
    'sandcastle_error',
    'states_as_of',
    'github_error',
    'warnings_count',
];

/** Waits before each new connection after one failed: 1, 2, 5, 10, then 30 seconds. */
const BACKOFF_MS = [1_000, 2_000, 5_000, 10_000, 30_000];
/** When the 30-second retry fails too, the page reloads its frame this often and tries the stream again. */
const FALLBACK_MS = 60_000;
/** The Kitchen pings every 15 seconds: a visible tab whose connection is quiet for longer than this opens a new one. */
const WATCHDOG_MS = 40_000;
/** How often the page checks its deadlines. */
const CHECK_MS = 1_000;
/** A hidden tab closes its stream after this long. */
const HIDDEN_CLOSES_AFTER_MS = 60_000;
/**
 * The Kitchen asks again who may see what every 30 seconds, each ask with 10 seconds to answer: what the page holds
 * counts this long after the Kitchen last decided (`authorized_at`), whatever arrived since.
 */
const AUTHORIZED_FOR_MS = 45_000;
/** A page that resumes after this long without a decision reloads its frame before it shows anything. */
const RELOAD_AFTER_MS = 5 * 60_000;
/** A stream that ends for the same reason again within this long is retried, not answered with a new page. */
const SAME_END_MS = 60_000;

/**
 * Whether the page may reload itself for this end of its stream: once a minute per reason, so an end the new page
 * meets again cannot reload it in a loop. Without session storage the page reloads.
 */
function mayReloadFor(reason: string): boolean {
    const key = `dashboard-stream-end:${reason}`;
    try {
        const last = Number(window.sessionStorage.getItem(key));
        if (Number.isFinite(last) && Date.now() - last < SAME_END_MS) return false;
        window.sessionStorage.setItem(key, String(Date.now()));
    } catch {
        // Storage refused: nothing remembers the last reload.
    }
    return true;
}

export interface DashboardState {
    order: string[];
    cards: Record<string, HeldCard>;
    panels: Panels;
    /** How many frames and updates were applied, so a reload that started before one is dropped. */
    applied: number;
    /** When the Kitchen last decided what the page may show, by the page's clock. */
    authorizedAt: number;
    /** Past the authorization deadline: the page hides what GitHub says and the T3 parts until a frame. */
    expired: boolean;
}

type Action =
    /** `offset` is the page's clock minus the Kitchen's, as the connection's first frame found it. */
    | { type: 'frame'; frame: Frame; offset: number }
    | { type: 'update'; update: Update; offset: number }
    | { type: 'authorized'; at: number }
    /** A response of the page: a navigation, or a partial reload that started at `applied`. */
    | { type: 'props'; frame: Frame; startedAt?: number }
    | { type: 'expire' };

function held(card: CardData, now: string, kept: HeldCard | undefined): HeldCard {
    if (kept && kept.v === card.v) return kept;
    const kitchenNow = Date.parse(now);
    const observed = card.t3?.state === 'read' ? Date.parse(card.t3.observed_at) : kitchenNow;
    return {
        ...card,
        t3_age_seconds: Math.max(0, (kitchenNow - observed) / 1000),
        received_at: Date.now(),
    };
}

/** The page's offset from the Kitchen's clock, from an event's `now` as it arrives. */
function offsetOf(now: string): number {
    return Date.now() - Date.parse(now);
}

/** When the Kitchen decided, by the page's clock. A late event keeps the time it was decided at. */
function authorizedAt(authorized: string, offset: number): number {
    return Date.parse(authorized) + offset;
}

/** Replaces cards, order and panels with a complete frame, keeping each unchanged card's object. */
function replace(state: DashboardState | null, frame: Frame, offset: number): DashboardState {
    const cards: Record<string, HeldCard> = {};
    for (const card of frame.cards) cards[card.machine] = held(card, frame.now, state?.cards[card.machine]);
    const at = authorizedAt(frame.authorized_at, offset);
    return {
        order: frame.order.filter((machine) => machine in cards),
        cards,
        panels: frame.panels,
        applied: (state?.applied ?? 0) + 1,
        authorizedAt: at,
        expired: Date.now() - at > AUTHORIZED_FOR_MS,
    };
}

function reduce(state: DashboardState, action: Action): DashboardState {
    switch (action.type) {
        case 'frame':
            return replace(state, action.frame, action.offset);
        case 'props':
            // A reload answered after a stream event it would undo.
            if (action.startedAt !== undefined && state.applied > action.startedAt) return state;
            return replace(state, action.frame, offsetOf(action.frame.now));
        case 'update': {
            const { update } = action;
            const cards = { ...state.cards };
            for (const card of update.cards) cards[card.machine] = held(card, update.now, state.cards[card.machine]);
            const order = (update.order ?? state.order).filter((machine) => machine in cards);
            for (const machine of Object.keys(cards)) if (!order.includes(machine)) delete cards[machine];
            const at = authorizedAt(update.authorized_at, action.offset);
            return {
                order,
                cards,
                panels: { ...state.panels, ...update.panels },
                applied: state.applied + 1,
                authorizedAt: at,
                expired: Date.now() - at > AUTHORIZED_FOR_MS,
            };
        }
        case 'authorized':
            if (action.at <= state.authorizedAt) return state;
            return { ...state, authorizedAt: action.at, expired: Date.now() - action.at > AUTHORIZED_FOR_MS };
        case 'expire':
            return state.expired ? state : { ...state, expired: true };
    }
}

function initial(frame: Frame): DashboardState {
    return replace(null, frame, offsetOf(frame.now));
}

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

function updateOf(value: unknown): Update | null {
    return record(value) &&
        typeof value.now === 'string' &&
        typeof value.authorized_at === 'string' &&
        Array.isArray(value.cards) &&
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

/**
 * The Dashboard's cards and panels: the page's frame, then what its stream sends (#567). One stream per tab, which the
 * page reconnects itself after 1, 2, 5, 10 and 30 seconds, and whose first event is a complete frame. Events of an older
 * connection are dropped. A visible tab whose connection is quiet for 40 seconds opens a new one. Without a stream (the
 * 30-second retry failed too, or no `EventSource`) the page reloads its frame every minute and tries the stream again;
 * one reload runs at a time, and its response is dropped when a stream event arrived after it started. A stream that
 * ends for any reason but `reauth` reloads the page, once a minute per reason. A hidden tab, also one opened in the
 * background, closes its stream after a minute and tries nothing until it is visible again. What the page holds counts
 * 45 seconds after the Kitchen last decided what the person may see; past that the page hides GitHub's fields and the
 * T3 parts.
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

        const reload = () => {
            if (reloadRunning.current) return;
            reloadRunning.current = true;
            reloading.current = applied.current;
            let answered = false;
            router.reload({
                only: FRAME_PROPS,
                onSuccess: () => {
                    answered = true;
                },
                onFinish: () => {
                    reloadRunning.current = false;
                    // No new frame comes: the next one is a navigation's.
                    if (!answered) reloading.current = undefined;
                },
            });
        };
        const close = () => {
            connection += 1;
            source?.close();
            source = null;
        };
        const fail = () => {
            close();
            if (asleep) return;
            failures += 1;
            if (failures > BACKOFF_MS.length) {
                startFallback();
                return;
            }
            window.clearTimeout(reconnect);
            reconnect = window.setTimeout(open, BACKOFF_MS[failures - 1]);
        };
        const startFallback = () => {
            if (fallback !== undefined) return;
            fallback = window.setInterval(() => {
                if (document.visibilityState !== 'visible') return;
                reload();
                if (!source) open();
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
                    failures = 0;
                    open();
                    return;
                }
                // The session, the person or what GitHub says changed, or the Kitchen failed to build a frame: the page
                // asks again as a whole, once a minute per reason, and otherwise retries the stream later.
                const reason = record(end) && typeof end.reason === 'string' ? end.reason : 'unknown';
                if (!mayReloadFor(reason)) return fail();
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
            if (document.visibilityState !== 'visible' || asleep || fallback !== undefined) return;
            if (source && Date.now() - lastEvent > WATCHDOG_MS) {
                failures = 0;
                open();
            }
        };
        /** On a resume: reload an old frame, and reopen a closed or quiet stream. */
        const resume = () => {
            if (document.visibilityState !== 'visible') return;
            window.clearTimeout(hidden);
            asleep = false;
            check();
            if (Date.now() - authorized.current > RELOAD_AFTER_MS) reload();
            if (!source || Date.now() - lastEvent > WATCHDOG_MS) {
                failures = 0;
                stopFallback();
                open();
            }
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
