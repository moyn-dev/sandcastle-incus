import type { NamedWorkstation } from '@/types/workstations';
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
    /** How many warnings of the person's own Boxes are not dismissed; `null` for a guest. */
    warnings_count?: number | null;
    /** The person's Workstations, for Link to; `null` for a guest. */
    workstations?: NamedWorkstation[] | null;
    [key: string]: unknown;
}
