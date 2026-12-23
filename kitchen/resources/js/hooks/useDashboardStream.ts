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
    'attention',
    'archives',
    'sandcastle_error',
    'states_as_of',
    'github_error',
    'warnings_count',
];

/** Waits before each new connection after one failed: 1, 2, 5, 10, then 30 seconds. */
const BACKOFF_MS = [1_000, 2_000, 5_000, 10_000, 30_000];
/** Failed opens in a row after which the page polls slowly instead. */
const FALLBACK_AFTER = 5;
const FALLBACK_MS = 60_000;
/** The Kitchen pings every 15 seconds: a connection quiet for longer than this is gone. */
const WATCHDOG_MS = 40_000;
/** A hidden tab closes its stream after this long. */
const HIDDEN_CLOSES_AFTER_MS = 60_000;
/** The Kitchen asks again who may see what every 30 seconds: what the page holds counts that long after the last event. */
const AUTHORIZED_FOR_MS = 30_000;
/** A page that resumes after this long without a frame reloads it before it shows anything. */
const RELOAD_AFTER_MS = 5 * 60_000;

export interface DashboardState {
    order: string[];
    cards: Record<string, HeldCard>;
    panels: Panels;
    /** How many frames and updates were applied, so a reload that started before one is dropped. */
    applied: number;
    /** When the page last heard the Kitchen decide what it may show, by the page's clock. */
    framedAt: number;
    /** Past the authorization deadline: the page hides what GitHub says and the T3 parts until a frame. */
    expired: boolean;
}

type Action =
    | { type: 'frame'; frame: Frame }
    | { type: 'update'; update: Update }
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

/** Replaces cards, order and panels with a complete frame, keeping each unchanged card's object. */
function replace(state: DashboardState | null, frame: Frame): DashboardState {
    const cards: Record<string, HeldCard> = {};
    for (const card of frame.cards) cards[card.machine] = held(card, frame.now, state?.cards[card.machine]);
    return {
        order: frame.order.filter((machine) => machine in cards),
        cards,
        panels: frame.panels,
        applied: (state?.applied ?? 0) + 1,
        framedAt: Date.now(),
        expired: false,
    };
}

function reduce(state: DashboardState, action: Action): DashboardState {
    switch (action.type) {
        case 'frame':
            return replace(state, action.frame);
        case 'props':
            // A reload answered after a stream event it would undo.
            if (action.startedAt !== undefined && state.applied > action.startedAt) return state;
            return replace(state, action.frame);
        case 'update': {
            const { update } = action;
            const cards = { ...state.cards };
            for (const card of update.cards) cards[card.machine] = held(card, update.now, state.cards[card.machine]);
            const order = (update.order ?? state.order).filter((machine) => machine in cards);
            for (const machine of Object.keys(cards)) if (!order.includes(machine)) delete cards[machine];
            return {
                order,
                cards,
                panels: { ...state.panels, ...update.panels },
                applied: state.applied + 1,
                framedAt: Date.now(),
                expired: false,
            };
        }
        case 'expire':
            return state.expired ? state : { ...state, expired: true };
    }
}

function initial(frame: Frame): DashboardState {
    return replace(null, frame);
}

function record(value: unknown): value is Record<string, unknown> {
    return typeof value === 'object' && value !== null;
}

function frameOf(value: unknown): Frame | null {
    return record(value) &&
        value.protocol === PROTOCOL &&
        typeof value.version === 'string' &&
        typeof value.now === 'string' &&
        Array.isArray(value.order) &&
        Array.isArray(value.cards) &&
        record(value.panels)
        ? (value as unknown as Frame)
        : null;
}

function updateOf(value: unknown): Update | null {
    return record(value) &&
        typeof value.now === 'string' &&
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
 * connection are dropped. Without a stream (five failed opens, or no `EventSource`) the page reloads its frame every
 * minute and tries the stream again. A hidden tab closes its stream after a minute.
 */
export default function useDashboardStream(view: View, frame: Frame): DashboardState {
    const [state, dispatch] = useReducer(reduce, frame, initial);
    const applied = useRef(state.applied);
    applied.current = state.applied;
    const framedAt = useRef(state.framedAt);
    framedAt.current = state.framedAt;
    // A reload the page started, by the number of events applied when it started.
    const reloading = useRef<number | undefined>(undefined);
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

        const reload = () => {
            reloading.current = applied.current;
            router.reload({ only: FRAME_PROPS });
        };
        const close = () => {
            connection += 1;
            source?.close();
            source = null;
        };
        const fail = () => {
            close();
            failures += 1;
            if (failures >= FALLBACK_AFTER) {
                startFallback();
                return;
            }
            window.clearTimeout(reconnect);
            reconnect = window.setTimeout(open, BACKOFF_MS[Math.min(failures - 1, BACKOFF_MS.length - 1)]);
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
            if (closed) return;
            if (typeof EventSource === 'undefined') {
                startFallback();
                return;
            }
            close();
            const mine = connection;
            const stream = new EventSource(`/dashboard/stream${view === 'active' ? '' : `?view=${view}`}`);
            source = stream;
            let framed = false;
            const current = () => mine === connection;
            stream.addEventListener('frame', (event) => {
                if (!current()) return;
                const next = frameOf(parsed(event as MessageEvent));
                if (!next) return fail();
                lastEvent = Date.now();
                if (versionChanged(next.version)) return;
                framed = true;
                failures = 0;
                stopFallback();
                dispatch({ type: 'frame', frame: next });
            });
            stream.addEventListener('update', (event) => {
                if (!current() || !framed) return;
                const next = updateOf(parsed(event as MessageEvent));
                if (!next) return fail();
                lastEvent = Date.now();
                dispatch({ type: 'update', update: next });
            });
            stream.addEventListener('ping', (event) => {
                if (!current()) return;
                lastEvent = Date.now();
                const ping = parsed(event as MessageEvent);
                if (record(ping)) versionChanged(ping.version);
            });
            stream.addEventListener('end', () => {
                if (!current()) return;
                // The session, the person or what GitHub says changed: the page asks again as a whole.
                close();
                closed = true;
                window.location.reload();
            });
            // The browser would reconnect by itself, without the backoff and the numbers.
            stream.onerror = () => {
                if (current()) fail();
            };
        }
        /** On a resume: hide what may no longer be the person's, reload an old frame, and reopen a quiet stream. */
        const resume = () => {
            if (document.visibilityState !== 'visible') return;
            window.clearTimeout(hidden);
            // Each event, a ping too, says the Kitchen still lets the person see what the page holds.
            const quiet = Date.now() - Math.max(lastEvent, framedAt.current);
            if (quiet > AUTHORIZED_FOR_MS) dispatch({ type: 'expire' });
            if (quiet > RELOAD_AFTER_MS) reload();
            if (!source || quiet > AUTHORIZED_FOR_MS || Date.now() - lastEvent > WATCHDOG_MS) {
                failures = 0;
                open();
            }
        };
        const visibility = () => {
            if (document.visibilityState === 'visible') return resume();
            window.clearTimeout(hidden);
            hidden = window.setTimeout(close, HIDDEN_CLOSES_AFTER_MS);
        };

        open();
        document.addEventListener('visibilitychange', visibility);
        window.addEventListener('online', resume);
        window.addEventListener('focus', resume);
        return () => {
            closed = true;
            close();
            window.clearTimeout(reconnect);
            window.clearTimeout(hidden);
            stopFallback();
            document.removeEventListener('visibilitychange', visibility);
            window.removeEventListener('online', resume);
            window.removeEventListener('focus', resume);
        };
        // `frame.version` is the Kitchen's that served the page; a new page is a new generation.
    }, [view, generation]);

    return state;
}
