/** That a repository secret has a value, and who set it when. Never the value. */
export interface SecretValue {
    set_by: string | null;
    set_at: string;
}

/** Whether the Kitchen's 1Password vault gives a Launch a value for the name. Never the value. */
export type InOnePassword = { state: 'holds' } | { state: 'lacks'; why: string } | { state: 'unanswered'; why: string };

export interface AskedSecret {
    name: string;
    description: string;
    required: boolean;
    value: SecretValue | null;
    /** Absent when the Kitchen reads no 1Password. With a `value` too, the stored value hides the one in 1Password. */
    one_password?: InOnePassword;
}

/** The item in the Kitchen's 1Password vault that holds this repository's values. */
export interface OnePasswordItem {
    vault: string;
    title: string;
    id_label: string;
    repository_id: number;
}

/** A value kept for a name the default branch's kitchen-setup.toml does not ask for. */
export interface OtherSecret {
    name: string;
    value: SecretValue;
}

/** `left_out` names the tables and keys this Kitchen does not know and leaves out, in the file's order. */
export type KitchenSetupFile =
    | { state: 'none' }
    | { state: 'read'; left_out?: string[] }
    | { state: 'invalid'; reason: string };
