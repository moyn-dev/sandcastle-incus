export type CleanupMode = 'off' | 'report' | 'act';

/** The waits as the deploy set them, in days and hours; fractions are allowed. */
export interface CleanupRules {
    idle_days: string;
    stopped_days: string;
    closed_days: string;
    every_hours: string;
    /** Set when a wait is not a number above zero. Cleanup does nothing until the deploy is fixed. */
    error: string | null;
}

/** What a run did to one Box, or in report mode would have done. */
export interface CleanupNote {
    id: number;
    machine: string;
    what: string;
    why: string;
}

export interface CleanupRun {
    id: number;
    /** The mode the run began in. */
    mode: CleanupMode;
    /** The Kitchen admin who started it; `null` for the scheduler. */
    by: string | null;
    state: 'running' | 'checked' | 'skipped' | 'failed';
    summary: string | null;
    started_at: string;
    /** Only the Boxes of repositories the person can read. */
    notes: CleanupNote[];
}

/** What is in store for a Box, from what the last run read of it. */
export interface CleanupOutlook {
    machine: string;
    state: 'running' | 'stopped';
    last_used: string | null;
    action: 'keep' | 'stop' | 'delete';
    due: string | null;
    /** The action's time has come: the next run does it, or in report mode would. */
    is_due: boolean;
    why: string;
    note: string | null;
    /** Cleanup gave up reading the Box and stopped asking. A Kitchen admin has it ask again. */
    needs_person: boolean;
}
