/** `enter_code` is the form; the others answer a typed code. */
export type CliApprovalState = 'enter_code' | 'approved' | 'expired';

export interface CliSignIn {
    /** What the program asking to sign in called itself. Anyone may choose it. */
    name: string;
    started_at: string;
}
