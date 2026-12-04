import AppLayout from '@/layouts/AppLayout';

interface Props {
    version: string;
}

export default function Home({ version }: Props) {
    return (
        <AppLayout>
            <h1>Kitchen</h1>
            <p>The Kitchen launches a Box for a GitHub repository, issue or pull request, and gives you a way in.</p>
            <p className="text-sm text-muted">
                Version <code>{version}</code>
            </p>
        </AppLayout>
    );
}
