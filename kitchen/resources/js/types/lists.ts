import type { JobState, JobSummary, MachineState, Target, Work } from '@/types/boxes';

/** Where an issue or a pull request stands on GitHub. */
export type IssueState = 'open' | 'closed' | 'merged';

/** A Box in the Box list. */
export interface ListedBox {
    /** The Box's short visible ID, such as `B-42`. A launch after a delete gets a new one. */
    id: string;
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
    state: MachineState;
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

/** A pull request on GitHub, as `/boxes/{machine}/status` answers it. */
export interface PullStatus {
    number: number;
    url: string;
    title: string;
    state: 'draft' | 'open' | 'merged' | 'closed';
    checks: 'passing' | 'failing' | 'pending' | 'none';
    review: 'approved' | 'changes_requested' | 'required';
    mergeable: 'clean' | 'conflicts' | 'unknown';
    head_sha: string;
    updated_at: string;
}

/** Where a Box's issue and pull request stand on GitHub: `GET /boxes/{machine}/status`. */
export interface BoxStatus {
    /** The pull request Box's own, else the newest one opened from the Box's branch. */
    pull: PullStatus | null;
    /** The label beside the target; `null` for a repository, or a pull request Box whose `pull` is shown. */
    issue_state: IssueState | null;
    title: string | null;
    /** GitHub did not answer now: this is the last status known. */
    stale: boolean;
    checked_at: string | null;
}
