export interface Permission {
    name: string;
    level: string;
}

export interface Installation {
    account: string;
    repository_selection: 'all' | 'selected';
    /** The selected repositories; absent when the App may reach all of the account's. */
    repositories: string[] | null;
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
