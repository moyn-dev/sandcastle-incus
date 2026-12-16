/** A moment as "5 min ago", with the full date and time on hover. */
export default function When({ at }: { at: string }) {
    const date = new Date(at);

    return (
        <time dateTime={at} title={date.toLocaleString()}>
            {ago(date)}
        </time>
    );
}

function ago(date: Date): string {
    const seconds = Math.round((Date.now() - date.getTime()) / 1000);
    if (seconds < 60) return 'just now';
    const minutes = Math.round(seconds / 60);
    if (minutes < 60) return `${minutes} min ago`;
    const hours = Math.round(minutes / 60);
    if (hours < 24) return `${hours} hour${hours === 1 ? '' : 's'} ago`;

    const days = Math.round(hours / 24);
    return `${days} day${days === 1 ? '' : 's'} ago`;
}
