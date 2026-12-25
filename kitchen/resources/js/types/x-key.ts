/** Where the X key the Kitchen uses comes from (#613, ADR-0010). */
export type XKeySource = 'page' | 'deploy_setting' | 'none';

/** What the page shows of a saved key: who saved it and when. Never the key. */
export interface SavedXKey {
    set_by_login: string;
    set_at: string;
    /** When X accepted the key, at that save. */
    checked_at: string;
}

export interface XKeyProps {
    source: XKeySource;
    saved: SavedXKey | null;
    /** The saved key cannot be decrypted: APP_KEY changed without APP_PREVIOUS_KEYS. */
    unreadable: boolean;
    /** Whether KITCHEN_X_BEARER_TOKEN is set, whatever the page holds. */
    deploy_setting: boolean;
}
