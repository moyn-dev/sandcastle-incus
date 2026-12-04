export type JobState = 'queued' | 'running' | 'done' | 'failed';

export interface JobSummary {
    id: number;
    kind: 'launch' | 'delete';
    state: JobState;
}

/** A Launch Target as the Kitchen shows it. `path` is its launch page, and its path on GitHub. */
export interface Target {
    label: string;
    noun: string;
    path: string;
    github_url: string;
}
