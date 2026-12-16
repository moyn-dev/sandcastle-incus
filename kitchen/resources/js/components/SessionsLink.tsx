import { Link } from '@inertiajs/react';

import BoxIcon, { iconButton } from './BoxIcon';

/** The Claude Code sessions of a running Box. */
export default function SessionsLink({ machine }: { machine: string }) {
    return (
        <Link
            href={`/boxes/${machine}/sessions`}
            title="Agent sessions"
            aria-label="Agent sessions"
            className={iconButton}
        >
            <BoxIcon name="sess" />
        </Link>
    );
}
