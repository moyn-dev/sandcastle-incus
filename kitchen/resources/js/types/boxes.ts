export type JobState = 'queued' | 'running' | 'done' | 'failed';

export interface JobSummary {
    id: number;
    kind: 'launch' | 'delete' | 'stop' | 'bake' | 'rebuild' | 'build';
    state: JobState;
}

/** What Sandcastle says of a Box's Machine: `absent` when it lists no such Machine, `unknown` when it did not answer. */
export type MachineState = 'running' | 'stopped' | 'absent' | 'unknown';

/**
 * A page a launch, stop or delete returns to (`return`): the Dashboard in each view, and the pages
 * the header's launch field stays on. `/boxes` is the list from before #428, kept for open tabs.
 */
export type ListPage =
    | '/'
    | '/?view=mine'
    | '/?view=others'
    | '/?view=deleted'
    | '/jobs'
    | '/settings'
    | '/boxes'
    | '/tools'
    | '/tools?boxes=others';

/** A Launch Target as the Kitchen shows it. `path` is its launch page, and its path on GitHub. */
export interface Target {
    label: string;
    noun: 'repository' | 'issue' | 'pull request';
    path: string;
    github_url: string;
}

/** What a stop through the Kitchen found on a Box. */
export type Work = 'clean' | 'not_pushed';

/** The archive of a deleted Box, with a copy of what the Kitchen knew of the Box. */
export interface ArchiveSummary {
    id: number;
    file: string;
    machine: string;
    /** The ID the Box had, such as `B-42`; `null` for an archive from before IDs were kept. */
    box_id: string | null;
    target: Target;
    title: string | null;
    /** The launcher's login. */
    login: string | null;
    bytes: number;
    launched_at: string;
    deleted_at: string | null;
    /** How many days after the delete the archive is removed, `null` when it is kept for good. */
    keep_days: number | null;
    /** Whether the file itself is this person's to download: the launcher, or someone who can write to the repository. */
    download: boolean;
}
