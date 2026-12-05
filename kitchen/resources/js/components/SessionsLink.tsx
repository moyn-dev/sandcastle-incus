import { Link } from '@inertiajs/react';

/** The Claude Code sessions of a running Box. */
export default function SessionsLink({ machine }: { machine: string }) {
    return (
        <Link href={`/boxes/${machine}/sessions`} className="ml-2 text-sm">
            Sessions
        </Link>
    );
}
