import { pieces } from '@/components/linkedText';
import AppLayout from '@/layouts/AppLayout';
import type { Installation, MakePublic, StoredApp } from '@/types/github-app';

interface Props {
    /** Where sign-in gets its client: the stored App, a client given at deploy, simulated GitHub, or nowhere. */
    sign_in: 'stored' | 'configured' | 'simulated' | 'missing';
    org: string | null;
    app: StoredApp | null;
    installations: Installation[];
    /** What is left to do, one sentence each. */
    missing: string[];
    /** Set when GitHub did not answer and the installations are as its webhooks last said. */
    github_error: string | null;
    webhook_url: string;
    reviews: string;
    /** Set only when a Box gets its launcher's own GitHub token (`KITCHEN_BOX_TOKEN=launcher`). */
    box_token?: 'launcher';
    /** Set only when the network is the admission (`KITCHEN_ADMISSION=network`). */
    admission?: 'network';
    /** Set only under network admission: how to make the App public, so any account installs it. */
    make_public?: MakePublic;
}

const ACCOUNT_WORDS: Record<NonNullable<Installation['account_type']>, string> = {
    organization: 'organization',
    user: 'personal account',
};

const SIGN_IN_WORDS: Record<Props['sign_in'], string> = {
    stored: 'People sign in through this App.',
    configured: 'People sign in through the client ID and secret given at deploy, not through a stored App.',
    simulated: 'GitHub is simulated here. Nobody signs in through GitHub.',
    missing: 'Nobody can sign in through GitHub yet.',
};

const BOX_TOKEN_WORDS = {
    app: 'Box token: app. A Box acts on GitHub as this App, for its own repository.',
    launcher: "Box token: launcher. A Box acts on GitHub as the person who launched it, with that person's token.",
};

function admissionWords(admission: Props['admission'], org: string | null): string {
    if (admission === 'network') {
        return 'Admission: network. Everyone who reaches this Kitchen signs in with any GitHub account, and GitHub decides each repository.';
    }

    return `Admission: organization. Only active members of ${org ?? 'the organization'} sign in, and only its repositories launch.`;
}

function repositories(installation: Installation): string {
    if (installation.repository_selection === 'all') {
        return 'all repositories';
    }
    if (!installation.repositories) {
        return 'selected repositories';
    }

    const hidden = installation.repositories_not_named;
    if (hidden === 0) {
        return installation.repositories.length === 0 ? 'no repository' : installation.repositories.join(', ');
    }
    const more = installation.repositories.length === 0 ? '' : ' more';
    const rest = `${hidden}${more} that you cannot read on GitHub or that GitHub was not asked about`;

    return [...installation.repositories, rest].join(', ');
}

export default function Show({
    sign_in,
    org,
    app,
    installations,
    missing,
    github_error,
    webhook_url,
    reviews,
    box_token,
    admission,
    make_public,
}: Props) {
    return (
        <AppLayout>
            <h1>GitHub App</h1>
            <p>{SIGN_IN_WORDS[sign_in]}</p>
            <p>{admissionWords(admission, org)}</p>
            <p>{box_token === 'launcher' ? BOX_TOKEN_WORDS.launcher : BOX_TOKEN_WORDS.app}</p>
            {github_error && <p role="alert">{github_error}</p>}

            {app ? (
                <>
                    <table>
                        <tbody>
                            <tr>
                                <th scope="row">App</th>
                                <td>{app.html_url ? <a href={app.html_url}>{app.name}</a> : app.name}</td>
                            </tr>
                            <tr>
                                <th scope="row">Owner</th>
                                <td>{app.owner ?? 'unknown'}</td>
                            </tr>
                            <tr>
                                <th scope="row">App ID</th>
                                <td>{app.app_id}</td>
                            </tr>
                            <tr>
                                <th scope="row">Client ID</th>
                                <td>
                                    <code>{app.client_id}</code>
                                </td>
                            </tr>
                            <tr>
                                <th scope="row">Webhook</th>
                                <td>
                                    <code>{webhook_url}</code>
                                </td>
                            </tr>
                            <tr>
                                <th scope="row">Set up</th>
                                <td>{app.created_at}</td>
                            </tr>
                        </tbody>
                    </table>

                    <h2>Installed on</h2>
                    {installations.length === 0 ? (
                        <p className="text-muted">Nowhere yet.</p>
                    ) : (
                        <table>
                            <thead>
                                <tr>
                                    <th>Account</th>
                                    <th>Type</th>
                                    <th>Repositories</th>
                                    <th>State</th>
                                </tr>
                            </thead>
                            <tbody>
                                {installations.map((installation) => (
                                    <tr key={installation.account}>
                                        <td>{installation.account}</td>
                                        <td>
                                            {installation.account_type
                                                ? ACCOUNT_WORDS[installation.account_type]
                                                : 'not known yet'}
                                        </td>
                                        <td>{repositories(installation)}</td>
                                        <td>{installation.suspended ? 'suspended' : 'active'}</td>
                                    </tr>
                                ))}
                            </tbody>
                        </table>
                    )}
                    {admission === 'network' ? (
                        <p>
                            <a href={app.install_url}>Install the App</a> on an organization or a personal account, or
                            change its repositories: <code>{app.install_url}</code>
                        </p>
                    ) : (
                        <p>
                            <a href={app.install_url}>Install the App{org ? ` on ${org}` : ''}</a> or change its
                            repositories.
                        </p>
                    )}
                    {make_public && (
                        <p>
                            <a href={make_public.url}>Make it public</a>: {make_public.sentence}
                        </p>
                    )}
                </>
            ) : (
                <p className="text-muted">This Kitchen has no GitHub App of its own.</p>
            )}

            <h2>Missing</h2>
            {missing.length === 0 ? (
                <p className="text-muted">Nothing.</p>
            ) : (
                <ul>
                    {missing.map((sentence) => (
                        <li key={sentence}>
                            {pieces(sentence).map((piece, index) =>
                                'url' in piece ? (
                                    <a key={index} href={piece.url}>
                                        {piece.url}
                                    </a>
                                ) : (
                                    piece.text
                                ),
                            )}
                        </li>
                    ))}
                </ul>
            )}

            <h2>Reviews</h2>
            <p>{reviews}</p>

            <p>
                <a href="/setup/github-app?replace=true">
                    {app ? 'Put a new App in its place' : 'Set up the GitHub App'}
                </a>
            </p>
        </AppLayout>
    );
}
