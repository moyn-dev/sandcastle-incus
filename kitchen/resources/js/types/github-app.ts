export interface Permission {
    name: string;
    level: string;
}

export interface Installation {
    account: string;
    /** GitHub's account type; null for a row recorded before the Kitchen kept it, until the next sync. */
    account_type: 'organization' | 'user' | null;
    repository_selection: 'all' | 'selected';
    /** The selected repositories the person may see named; absent when the App may reach all of the account's. */
    repositories: string[] | null;
    /** Selected repositories that are not named: the person cannot read them on GitHub, or GitHub could not be asked. */
    repositories_not_named: number;
    suspended: boolean;
    /** Permissions the Kitchen needs and the installation has not granted, as `name: level`. */
    missing_permissions: string[];
}

export interface StoredApp {
    name: string;
    slug: string;
    app_id: number;
    owner: string | null;
    html_url: string | null;
    client_id: string;
    created_at: string;
    install_url: string;
}

/** How an admin makes an existing App public, under network admission. */
export interface MakePublic {
    sentence: string;
    url: string;
}
