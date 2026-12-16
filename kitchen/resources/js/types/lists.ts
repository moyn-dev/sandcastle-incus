import type { JobState, JobSummary, Target, Work } from '@/types/boxes';

/** Where an issue or a pull request stands on GitHub. */
export type IssueState = 'open' | 'closed' | 'merged';

/** A Box in the Box list. */
export interface ListedBox {
    machine: string;
    /** The Box's Sandcastle Path, for `sc connect`. */
    path: string;
    target: Target;
    title: string | null;
    /** `null` for a Box of a repository, and when GitHub does not show the issue. */
    issue_state: IssueState | null;
    /** The launcher's login. */
    launcher: string | null;
    mine: boolean;
    /** Whether the person reaches the Box: its launcher, or someone who can write to its repository. */
    reach: boolean;
    /** What Sandcastle says: `running`, `stopped`, `absent` when it lists no such Machine, or `unknown`. */
    state: 'running' | 'stopped' | 'absent' | 'unknown';
    launched_at: string;
    launch_job: number | null;
    last_launch: 'done' | 'failed' | null;
    paired_at: string | null;
    /** The newest job of the Box. */
    job: JobSummary | null;
    /** What the last stop through the Kitchen found. */
    work: Work | null;
    /** Set when herdr links are on and the Box runs. */
    herdr_link: string | null;
}

/** A job in the jobs list. */
export interface ListedJob {
    id: number;
    kind: JobSummary['kind'];
    state: JobState;
    machine: string;
    repository: string;
    login: string | null;
    started_at: string | null;
    seconds: number | null;
}

/** The job the toast follows. */
export interface ToastJob {
    id: number;
    kind: JobSummary['kind'];
    state: JobState;
    machine: string;
}
