/** `enter_code` is the form; `confirm` shows the sign-up the typed code found. */
export type WorkstationApprovalState = 'enter_code' | 'confirm' | 'approved' | 'expired';

/** T3's access levels, the words of `t3 environment link --access`. */
export type WorkstationAccess = 'read-only' | 'approval-required' | 'auto-accept-edits' | 'auto' | 'full-access';

export interface WorkstationSignUp {
    code: string;
    /** The machine's own words: labels, never trusted. */
    hostname: string;
    t3_version: string;
    /** The address the sign-up came from. */
    source_ip: string;
    started_at: string;
}

export interface ApprovedWorkstation {
    name: string;
    access: WorkstationAccess;
}
