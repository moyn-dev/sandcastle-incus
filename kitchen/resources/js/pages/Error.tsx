import AppLayout from '@/layouts/AppLayout';

interface Props {
    error: {
        status: number;
        message: string;
    };
}

export default function Error({ error }: Props) {
    return (
        <AppLayout>
            <h1>{error.status}</h1>
            <p className="text-muted">{error.message}</p>
        </AppLayout>
    );
}
