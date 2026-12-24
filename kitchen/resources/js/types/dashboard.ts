import type { ArchiveSummary } from '@/types/boxes';
import type { BoxStatus, DashboardAttention, ListedBox } from '@/types/lists';

/** The frame's shape that this page reads (`actions::cards::PROTOCOL`). */
export const PROTOCOL = 1;

/** A device linked to a Box's T3. */
export interface T3Device {
    id: string;
    label: string;
    device_type: string | null;
    linked_at: string | null;
    connected: boolean;
    last_active_at: string | null;
}

/** What a card shows of the Box's T3, from the Kitchen's last read (`actions::cards::T3Part`). */
export type T3Part =
    /** The first response could not settle the membership: the stream's first frame brings it. */
    | { state: 'checking' }
    /** The Kitchen runs no `t3-attention` tick: the card asks `/boxes/{machine}/t3` itself. */
    | { state: 'ask' }
    | { state: 'off' }
    | { state: 'unavailable' }
    | {
          state: 'read';
          devices: T3Device[];
          threads: { id: string; title: string; state: 'waiting' | 'working' | 'settled' }[];
          unused_link: boolean;
          expires_at: string | null;
          observed_at: string;
          stale: boolean;
      };

/** One Box's card, as the Kitchen built it for this person: its row, status and T3 part. */
export interface CardData extends ListedBox {
    /** A hash of the card but for when T3 was read: the same `v` is the same card, read at another time maybe. */
    v: string;
    /** The samples and the threads (`actions::cards::CardStatus`): what GitHub says comes from `/status` alone. */
    status: Pick<BoxStatus, 'usage' | 'activity' | 'threads'>;
    /** `null` for a Box the person does not reach. */
    t3: T3Part | null;
}

/** A card as the page holds it: with how old its T3 read was when it arrived, by the Kitchen's clock, and when it arrived, by the page's. */
export interface HeldCard extends CardData {
    t3_age_seconds: number;
    received_at: number;
}

export type View = 'active' | 'mine' | 'others' | 'deleted';

/** The views a stream serves: the person's own. Others' Boxes and the Deleted view load with the page. */
export const STREAMED: readonly View[] = ['active', 'mine'];

export interface Panels {
    /** How many Boxes each view holds; `others` and `deleted` are `null` without a GitHub token. */
    counts: Record<View, number | null>;
    /** When others' Boxes and archives were counted; `null` while their counts are the rows shown or not known. */
    counts_as_of: string | null;
    /** How many unfinished jobs the person sees, for the navigation's badge; `null` while others' are not known. */
    running_jobs: number | null;
    /** How many of those are the person's own: the stream counts these alone. */
    own_running_jobs: number;
    /** `null` on the Deleted view. */
    attention: DashboardAttention | null;
    /** The person's warnings not dismissed, for the navigation's badge. */
    warnings: number | null;
    archives: ArchiveSummary[];
    banners: {
        sandcastle_error: string | null;
        states_as_of: string | null;
        github_error: string | null;
    };
}

/** Everything the Dashboard shows: the first event of every connection, and what the page load carries. */
export interface Frame {
    protocol: number;
    version: string;
    now: string;
    /** When the Kitchen last decided what the person may see: the page holds the frame for 45 seconds after it. */
    authorized_at: string;
    order: string[];
    cards: CardData[];
    panels: Panels;
}

/**
 * When the Kitchen last read a card's T3 part (`t3.observed_at`, `null` but for a part that was read) and its threads
 * (`status.threads.observed_at`). The two are read apart, so each keeps its own (`actions::cards::Reads`).
 */
export interface Reads {
    t3: string | null;
    threads: string | null;
}

/**
 * What changed since the last event: changed cards, the order when it changed, changed panels, and when T3 was read
 * again for cards that did not change otherwise.
 */
export interface Update {
    now: string;
    authorized_at: string;
    cards: CardData[];
    /** The new times of the two T3 reads, by machine, of each card not in `cards` (#567). */
    reads: Record<string, Reads>;
    order: string[] | null;
    panels: Partial<Panels>;
}
