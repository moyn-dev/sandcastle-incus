/** What a relaunch would change on a Box (#548): `GET /boxes/{machine}/changes`, `actions::box_changes`. */

import type { OlderAgent } from './lists';

export type ChangeGroup = 'tools' | 'skill_packs' | 'kitchen_skills' | 'instructions' | 'setup';

export type Change = 'added' | 'updated' | 'removed' | 'kept' | 'off' | 'unknown' | 'runs';

/** How much is known of the Box's state. */
export type Knowledge =
    | { state: 'unknown'; why: string }
    | { state: 'current'; observed_at: string }
    | { state: 'last_known'; observed_at: string; why: string };

/** The card's line, on the row status (`changes`). */
export interface ChangeSummary {
    summary: string;
    count: number;
    up_to_date: boolean;
    known: Knowledge;
}

export interface Release {
    tag: string;
    version: string;
    name: string | null;
    /** Always a github.com link. */
    url: string;
    published_at: string | null;
    /** Untrusted text from the release: shown as text, never as markup. */
    notes: string;
}

export interface Commit {
    sha: string;
    title: string;
    url: string;
    author: string | null;
    date: string | null;
}

export interface FileChange {
    path: string;
    change: Change;
    diff: string | null;
    lines: number | null;
}

export type Changelog =
    | { kind: 'releases'; releases: Release[]; complete: boolean }
    | { kind: 'commits'; commits: Commit[]; total: number; url: string }
    | { kind: 'files'; files: FileChange[] }
    | { kind: 'unavailable'; why: string };

export interface ChangeEntry {
    group: ChangeGroup;
    name: string;
    change: Change;
    from: string | null;
    to: string | null;
    note: string | null;
    link: string | null;
    changelog?: Changelog;
}

export interface EndingThread {
    title: string;
    state: 'waiting' | 'working' | 'settled';
}

export interface ChangePreview {
    machine: string;
    box_id: string;
    known: Knowledge;
    summary: string;
    count: number;
    entries: ChangeEntry[];
    up_to_date: boolean;
    t3: {
        running: string | null;
        installed: string | null;
        latest: string | null;
        pinned: string | null;
        /** The agent CLIs the running T3 keeps older than the installed ones. */
        agents?: OlderAgent[];
    };
    /** The threads that work or wait now; a T3 restart ends their agent sessions. */
    working: EndingThread[];
    working_observed_at: string | null;
    upstream: { checked_at: string | null; never_asked: boolean; error: string | null };
    untrusted: string;
}

export interface PartChange {
    group: ChangeGroup;
    name: string;
    from: string | null;
    to: string | null;
    /** A skill pack turned on or off on this Box (`sc-skills`) meanwhile, or back to the default. */
    turned?: 'on' | 'off' | 'default';
}

export interface Difference {
    group: ChangeGroup;
    name: string;
    expected: string | null;
    got: string | null;
}

export interface LaunchedChanges {
    job: number;
    update_t3: boolean;
    outcome: 'done' | 'failed';
    started_at: string;
    ended_at: string;
    before_at: string | null;
    changes: PartChange[];
    differences: Difference[];
    read_after: boolean;
}

/** `GET /boxes/{machine}/history`. */
export interface ChangeHistory {
    machine: string;
    box_id: string;
    launches: LaunchedChanges[];
}
