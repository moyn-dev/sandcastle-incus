import BoxIcon, { iconButton } from './BoxIcon';
import TerminalLink from './TerminalLink';

/** Where the person acts on a thread: T3 for one that runs there, and the Box's terminal; nothing for whoever may not reach the Box. */
export default function ThreadReach({
    machine,
    direct,
    canReach,
    title = 'Open in T3',
}: {
    machine: string;
    direct: boolean;
    canReach: boolean;
    title?: string;
}) {
    if (!canReach) return null;
    return (
        <div className="flex items-center gap-1.5">
            {!direct && (
                <a
                    href={`/boxes/${machine}/t3/open`}
                    target="_blank"
                    rel="noopener noreferrer"
                    title={title}
                    aria-label={`Open ${machine} in T3`}
                    className={iconButton}
                >
                    <BoxIcon name="open" />
                </a>
            )}
            <TerminalLink machine={machine} />
        </div>
    );
}
