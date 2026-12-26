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

/** A Box's Link to as a form sends it: `auto`, `none` or a Workstation's `W-<n>`. */
export type LinkChoiceWord = 'auto' | 'none' | `W-${number}`;

/** One of the person's Workstations, as a Link to choice lists it. */
export interface NamedWorkstation {
    id: `W-${number}`;
    name: string;
}

/** The last report of a Workstation's link to one Box (display only: the machine says it). */
export interface WorkstationReport {
    box: string | null;
    machine: string | null;
    result: 'linked' | 'unlinked' | 'failed' | null;
    message: string | null;
    link_until: string | null;
    reported_at: string | null;
}

/** A Workstation in Settings. */
export interface ListedWorkstation {
    id: `W-${number}`;
    name: string;
    access: WorkstationAccess;
    /** The machine's own word at sign-up. */
    hostname: string;
    source_ip: string;
    created_at: string;
    last_used_at: string | null;
    /** Unused for 90 days: the machine must sign up again. */
    key_expired: boolean;
    links: WorkstationReport[];
    mcp: WorkstationMcp;
}

/** A Workstation's own MCP access: never the token itself, which is shown once, when it is made. */
export interface WorkstationMcp {
    token_created_at: string | null;
    token_last_used_at: string | null;
    /** Unused for 90 days: make a new one or remove it. */
    token_expired: boolean;
    /** Whether its agents may launch Boxes. */
    launch: boolean;
    /** How many of its Boxes may run or launch at once before it launches no more. */
    box_limit: number;
}

export type RuleScope = 'repository' | 'owner' | 'everything_else';

/** A rule: `workstation_id` `null` is Don't link. */
export interface WorkstationRule {
    id: number;
    scope: RuleScope;
    subject: string;
    workstation_id: number | null;
}
