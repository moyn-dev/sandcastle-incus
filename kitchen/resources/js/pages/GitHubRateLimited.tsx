import AppLayout from '@/layouts/AppLayout';

interface Props {
    message: string;
}

export default function GitHubRateLimited({ message }: Props) {
    return (
        <AppLayout>
            <h1>GitHub asks you to wait</h1>
            <p>{message}</p>
            <p className="text-muted">
                The Kitchen asks GitHub with your account whether you may come in, and GitHub counts those questions
                together with everything else that uses your account, such as <code>gh</code> on your own computer.
            </p>
            <p>
                <a href="/">Back to the Kitchen</a>
            </p>
        </AppLayout>
    );
}
