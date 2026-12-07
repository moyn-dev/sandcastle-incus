import AppLayout from '@/layouts/AppLayout';

interface Props {
    login: string;
    org: string | null;
    reason: string;
}

export default function SignInRefused({ login, org, reason }: Props) {
    return (
        <AppLayout>
            <h1>You may not sign in</h1>
            <p>{reason}</p>
            <p className="text-muted">
                The Kitchen is for active members of {org ?? 'the Launch Project’s GitHub organization'}. If {login} was
                just invited, accept the invitation on GitHub and sign in again.
            </p>
            <p>
                <a href="/">Back to the Kitchen</a>
            </p>
        </AppLayout>
    );
}
