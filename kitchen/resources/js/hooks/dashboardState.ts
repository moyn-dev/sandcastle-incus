import type { CardData, Frame, HeldCard, Panels, Reads, Update } from '@/types/dashboard';

/**
 * The Kitchen asks again about the session and the membership every 30 seconds, the membership with 10 seconds to
 * answer: the T3 parts the page holds count this long after the Kitchen last decided (`authorized_at`).
 */
export const AUTHORIZED_FOR_MS = 45_000;
/** Counts of others older than this are not shown: `others_counts::USABLE_SECONDS` on the Kitchen. */
export const COUNTS_USABLE_MS = 5 * 60_000;
/** A stream that ends for the same reason again within this long is retried, not answered with a new page. */
const SAME_END_MS = 60_000;

/** What the page does when its stream ends for a reason: reload, retry the stream, or offer a reload. */
export type OnEnd = 'reload' | 'retry' | 'prompt';

/**
 * Whether the page may reload itself for this end of its stream: once a minute per reason, so an end the new page
 * meets again cannot reload it in a loop. Session storage keeps the time across the reload. Where the browser refuses
 * it, nothing would remember the reload in the next document, so the page never reloads itself and offers a Reload
 * button instead (`prompt`).
 */
export function onEnd(reason: string, now = Date.now()): OnEnd {
    const key = `dashboard-stream-end:${reason}`;
    try {
        const stored = globalThis.sessionStorage.getItem(key);
        const last = stored === null ? undefined : Number(stored);
        if (last !== undefined && Number.isFinite(last) && now - last < SAME_END_MS) return 'retry';
        globalThis.sessionStorage.setItem(key, String(now));
        return 'reload';
    } catch {
        return 'prompt';
    }
}

export interface DashboardState {
    order: string[];
    cards: Record<string, HeldCard>;
    panels: Panels;
    /** How many frames, updates and pings arrived, so a reload that started before one is dropped. */
    applied: number;
    /** When the Kitchen last decided what the page may show, by the page's clock. */
    authorizedAt: number;
    /** Past the authorization deadline: the page hides the T3 parts until a frame. */
    expired: boolean;
    /** The stream ended: the page hides the T3 parts until a frame. */
    withheld: boolean;
    /** Others' numbers as the page's last load gave them: the stream sends none, so they stay until the next. */
    loaded: Loaded;
    /** The page's clock minus the Kitchen's, so ages of the Kitchen's times are by the Kitchen's clock. */
    offset: number;
    /** The stream ended and the page may not reload itself: it offers a Reload button. */
    reloadPrompt: boolean;
}

interface Loaded {
    others: number | null;
    deleted: number | null;
    countsAsOf: string | null;
    /** Others' unfinished jobs; `null` while they are not known. */
    othersRunning: number | null;
}

function loadedOf(panels: Panels): Loaded {
    return {
        others: panels.counts.others,
        deleted: panels.counts.deleted,
        countsAsOf: panels.counts_as_of,
        othersRunning: panels.running_jobs === null ? null : Math.max(0, panels.running_jobs - panels.own_running_jobs),
    };
}

/** The stream's panels with others' numbers as the page loaded them: the stream counts the person's own alone. */
function withLoaded(panels: Panels, loaded: Loaded): Panels {
    return {
        ...panels,
        counts: { ...panels.counts, others: loaded.others, deleted: loaded.deleted },
        counts_as_of: loaded.countsAsOf,
        running_jobs: loaded.othersRunning === null ? null : panels.own_running_jobs + loaded.othersRunning,
    };
}

export type Action =
    /** `offset` is the page's clock minus the Kitchen's, as the connection's first frame found it. */
    | { type: 'frame'; frame: Frame; offset: number }
    | { type: 'update'; update: Update; offset: number }
    | { type: 'authorized'; at: number }
    /** A response of the page: a navigation, or a partial reload that started at `applied`. */
    | { type: 'props'; frame: Frame; startedAt?: number }
    | { type: 'expire' }
    | { type: 'withhold' }
    | { type: 'prompt' };

/** When the Kitchen last read the card's T3 part and its threads (`actions::cards::Reads`), each on its own. */
function readsOf(card: CardData): Reads {
    return {
        t3: card.t3?.state === 'read' ? card.t3.observed_at : null,
        threads: card.status.threads?.observed_at ?? null,
    };
}

function sameReads(a: Reads, b: Reads): boolean {
    return a.t3 === b.t3 && a.threads === b.threads;
}

/** The card with its T3 part and threads read at `reads`, each its own, aged from the T3 part's by the Kitchen's clock at `now`. */
function readAgain(card: CardData, reads: Reads, now: string): HeldCard {
    const kitchenNow = Date.parse(now);
    const t3 = card.t3?.state === 'read' && reads.t3 !== null ? { ...card.t3, observed_at: reads.t3 } : card.t3;
    const threads = card.status.threads && { ...card.status.threads, observed_at: reads.threads };
    const observed = t3?.state === 'read' ? Date.parse(t3.observed_at) : kitchenNow;
    return {
        ...card,
        t3,
        status: { ...card.status, threads },
        t3_age_seconds: Math.max(0, (kitchenNow - observed) / 1000),
        received_at: Date.now(),
    };
}

/**
 * A card as it arrives. A card's `v` leaves out when T3 was read, which the Kitchen sends alone (`reads`) while the
 * card does not change: an unchanged card keeps its object unless those times are new.
 */
function held(card: CardData, now: string, kept: HeldCard | undefined): HeldCard {
    const reads = readsOf(card);
    if (!kept || kept.v !== card.v) return readAgain(card, reads, now);
    return sameReads(reads, readsOf(kept)) ? kept : readAgain(kept, reads, now);
}

/** The page's offset from the Kitchen's clock, from an event's `now` as it arrives. */
export function offsetOf(now: string): number {
    return Date.now() - Date.parse(now);
}

/** When the Kitchen decided, by the page's clock. A late event keeps the time it was decided at. */
export function authorizedAt(authorized: string, offset: number): number {
    return Date.parse(authorized) + offset;
}

/**
 * Replaces cards, order and panels with a complete frame, keeping each unchanged card's object. A frame of the page
 * (`loaded`) brings others' numbers; one of the stream keeps those the page loaded.
 */
function replace(state: DashboardState | null, frame: Frame, offset: number, loaded?: Loaded): DashboardState {
    const cards: Record<string, HeldCard> = {};
    for (const card of frame.cards) cards[card.machine] = held(card, frame.now, state?.cards[card.machine]);
    const at = authorizedAt(frame.authorized_at, offset);
    const kept = loaded ?? state?.loaded ?? loadedOf(frame.panels);
    return {
        order: frame.order.filter((machine) => machine in cards),
        cards,
        panels: loaded ? frame.panels : withLoaded(frame.panels, kept),
        loaded: kept,
        offset,
        reloadPrompt: false,
        applied: (state?.applied ?? 0) + 1,
        authorizedAt: at,
        expired: Date.now() - at > AUTHORIZED_FOR_MS,
        withheld: false,
    };
}

export function reduce(state: DashboardState, action: Action): DashboardState {
    switch (action.type) {
        case 'frame':
            return replace(state, action.frame, action.offset);
        case 'props':
            // A reload answered after a stream event it would undo.
            if (action.startedAt !== undefined && state.applied > action.startedAt) return state;
            return replace(state, action.frame, offsetOf(action.frame.now), loadedOf(action.frame.panels));
        case 'update': {
            const { update } = action;
            const cards = { ...state.cards };
            for (const card of update.cards) cards[card.machine] = held(card, update.now, state.cards[card.machine]);
            // Cards that did not change, read again: the page ages their T3 parts from the new read.
            for (const [machine, reads] of Object.entries(update.reads)) {
                const card = cards[machine];
                if (card && !sameReads(readsOf(card), reads)) cards[machine] = readAgain(card, reads, update.now);
            }
            const order = (update.order ?? state.order).filter((machine) => machine in cards);
            for (const machine of Object.keys(cards)) if (!order.includes(machine)) delete cards[machine];
            const at = authorizedAt(update.authorized_at, action.offset);
            return {
                ...state,
                order,
                cards,
                panels: withLoaded({ ...state.panels, ...update.panels }, state.loaded),
                applied: state.applied + 1,
                authorizedAt: at,
                expired: state.withheld || Date.now() - at > AUTHORIZED_FOR_MS,
            };
        }
        case 'authorized': {
            // A ping is newer than any reload that started before it.
            const applied = state.applied + 1;
            if (action.at <= state.authorizedAt) return { ...state, applied };
            return {
                ...state,
                applied,
                authorizedAt: action.at,
                expired: state.withheld || Date.now() - action.at > AUTHORIZED_FOR_MS,
            };
        }
        case 'expire':
            return state.expired ? state : { ...state, expired: true };
        case 'withhold':
            return state.withheld ? state : { ...state, expired: true, withheld: true };
        case 'prompt':
            return state.reloadPrompt ? state : { ...state, reloadPrompt: true };
    }
}

export function initial(frame: Frame): DashboardState {
    return replace(null, frame, offsetOf(frame.now), loadedOf(frame.panels));
}

/**
 * Whether the stored counts of others, counted at `countsAsOf` by the Kitchen's clock, are too old to show at `now`,
 * by the page's: the page's clock may be off, so the age is taken on the Kitchen's.
 */
export function othersExpired(state: DashboardState, now: number): boolean {
    const countsAsOf = state.panels.counts_as_of;
    return countsAsOf !== null && now - state.offset - Date.parse(countsAsOf) >= COUNTS_USABLE_MS;
}

/**
 * The navigation's count of running jobs: the person's own as the stream counts them, and others' share from the
 * page's load while their counts may show. Once those are too old the badge counts the person's own alone, as the
 * view hides others' counts.
 */
export function runningJobs(state: DashboardState, now: number): number | null {
    const { panels } = state;
    if (othersExpired(state, now)) return panels.own_running_jobs;
    return panels.running_jobs;
}
