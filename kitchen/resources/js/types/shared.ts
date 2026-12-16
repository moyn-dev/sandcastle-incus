import type { ToastJob } from '@/types/lists';

export interface SignedInUser {
    login: string;
    name: string | null;
    avatar_url: string | null;
}

export interface SharedProps {
    status: string | null;
    user: SignedInUser | null;
    /** The job the toast follows: the person's running job, or one that has just ended. */
    job_toast?: ToastJob | null;
    /** How many unfinished jobs the person can see, as `/jobs` lists them; `null` for a guest. */
    running_jobs?: number | null;
    [key: string]: unknown;
}
