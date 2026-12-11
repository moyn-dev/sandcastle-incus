/** That a repository secret has a value, and who set it when. Never the value. */
export interface SecretValue {
    set_by: string | null;
    set_at: string;
}

export interface AskedSecret {
    name: string;
    description: string;
    required: boolean;
    value: SecretValue | null;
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
