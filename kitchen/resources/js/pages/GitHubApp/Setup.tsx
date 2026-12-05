import AppLayout from '@/layouts/AppLayout';
import type { Permission } from '@/types/github-app';

interface Offer {
    step: 'offer';
    /** GitHub's page that creates an App from a manifest. */
    action: string;
    manifest: string;
    org: string | null;
    permissions: Permission[];
    events: string[];
    webhook_url: string;
    /** The stored App's name, when this setup puts a new App in its place. */
    replaces: string | null;
}

interface Created {
    step: 'created';
    app: { name: string; slug: string; html_url: string | null };
    install_url: string;
    org: string | null;
}

type Props = Offer | Created;

function OfferStep({ action, manifest, org, permissions, events, webhook_url, replaces }: Offer) {
    return (
        <>
            <h1>Set up the Kitchen’s GitHub App</h1>
            <p>
                The Kitchen signs people in, hears about issues and pull requests, and reads their state through a
                GitHub App of its own. GitHub creates it {org ? `in ${org}` : 'in your account'} when you confirm on the
                next page, and hands it to this Kitchen. Nothing is copied by hand.
            </p>
            {replaces && (
                <p role="alert">
                    This puts a new App in the place of {replaces}. Everyone signs in again, and a Box launched before
                    cannot renew its GitHub token. Delete the old App on GitHub afterwards.
                </p>
            )}
            <h2>What GitHub will create</h2>
            <table>
                <tbody>
                    {permissions.map((permission) => (
                        <tr key={permission.name}>
                            <th scope="row">{permission.name}</th>
                            <td>{permission.level}</td>
                        </tr>
                    ))}
                    <tr>
                        <th scope="row">Webhook events</th>
                        <td>{events.join(', ')}</td>
                    </tr>
                    <tr>
                        <th scope="row">Webhook</th>
                        <td>
                            <code>{webhook_url}</code>
                        </td>
                    </tr>
                </tbody>
            </table>
            <form method="post" action={action}>
                <input type="hidden" name="manifest" value={manifest} />
                <button type="submit">Create the GitHub App</button>
            </form>
        </>
    );
}

function CreatedStep({ app, install_url, org }: Created) {
    return (
        <>
            <h1>The GitHub App is set up</h1>
            <p>
                GitHub created {app.html_url ? <a href={app.html_url}>{app.name}</a> : app.name} and this Kitchen keeps
                its keys. Two steps are left.
            </p>
            <ol>
                <li>
                    <a href={install_url}>Install the App</a> on {org ?? 'your account'}, for all repositories or for
                    the ones that get Boxes.
                </li>
                <li>
                    <a href="/auth/github/redirect">Sign in with GitHub</a>. A Kitchen admin then sees the App’s status
                    at <a href="/admin/github-app">/admin/github-app</a>.
                </li>
            </ol>
        </>
    );
}

export default function Setup(props: Props) {
    return <AppLayout>{props.step === 'offer' ? <OfferStep {...props} /> : <CreatedStep {...props} />}</AppLayout>;
}
