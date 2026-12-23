import { router } from '@inertiajs/react';

import type { ListPage } from '@/types/boxes';
import type { ListedBox } from '@/types/lists';
import type { Confirm } from './BoxChanges';
import BoxIcon, { iconButton } from './BoxIcon';
import ConnectLinks from './ConnectLinks';
import SessionsLink from './SessionsLink';
import TerminalLink from './TerminalLink';

interface Props {
    box: ListedBox;
    busy: boolean;
    unused: boolean;
    waiting: boolean;
    open: () => void;
    /** The list the buttons are on; a launch, stop or delete returns there (#413). */
    from: ListPage;
    /** Opens the relaunch dialog, which posts only when the person confirms (#548). */
    ask: (confirm: Confirm) => void;
}

export default function BoxButtons({ box, busy, unused, waiting, open, from, ask }: Props) {
    const running = box.state === 'running';
    const path = `/boxes/${box.machine}`;
    const back = { return: from };

    function launch() {
        router.post(box.target.path, { ...back, machine: box.machine }, { preserveScroll: true });
    }

    return (
        <div className="flex flex-wrap items-center gap-1">
            {box.reach &&
                (running ? (
                    <TerminalLink machine={box.machine} />
                ) : (
                    <button disabled title="Terminal" aria-label="Terminal" className={iconButton}>
                        <BoxIcon name="term" />
                    </button>
                ))}
            <ConnectLinks box={box} />
            {running ? (
                <SessionsLink machine={box.machine} />
            ) : (
                <button disabled title="Agent sessions" aria-label="Agent sessions" className={iconButton}>
                    <BoxIcon name="sess" />
                </button>
            )}
            {box.reach && (
                <button
                    title="T3 links"
                    aria-label="T3 links"
                    aria-haspopup="dialog"
                    disabled={!running || busy}
                    onClick={open}
                    className={`${iconButton} ${unused ? 'border-accent! bg-accent/10! text-accent!' : ''}`}
                >
                    <BoxIcon name="link" />
                    {waiting && (
                        <span className="absolute -top-1 -right-1 size-2.5 rounded-full bg-orange-500 ring-2 ring-card" />
                    )}
                </button>
            )}
            {box.reach &&
                (running && !busy ? (
                    // A plain link: the Kitchen answers with a redirect to the Box's T3, already paired (#424).
                    <a
                        href={`${path}/t3/open`}
                        target="_blank"
                        rel="noopener noreferrer"
                        title="Open in T3"
                        aria-label="Open in T3"
                        className={iconButton}
                    >
                        <BoxIcon name="open" />
                    </a>
                ) : (
                    <button disabled title="Open in T3" aria-label="Open in T3" className={iconButton}>
                        <BoxIcon name="open" />
                    </button>
                ))}
            {box.mine && (
                <>
                    <span className="mx-1 h-5 border-l border-border" />
                    {running && (
                        <button
                            title="Stop Box"
                            aria-label="Stop Box"
                            className={iconButton}
                            disabled={busy}
                            onClick={() => router.post(`${path}/stop`, back, { preserveScroll: true })}
                        >
                            <BoxIcon name="stop" />
                        </button>
                    )}
                    <button
                        title={running ? 'Launch again' : 'Start Box (launch again)'}
                        aria-label={running ? 'Launch again' : 'Start Box'}
                        aria-haspopup="dialog"
                        className={iconButton}
                        disabled={busy}
                        onClick={() => ask({ label: running ? 'Launch again' : 'Start Box', post: launch })}
                    >
                        <BoxIcon name="start" />
                    </button>
                    <button
                        title="Delete Box"
                        aria-label="Delete Box"
                        className={`${iconButton} hover:text-bad! hover:border-bad!`}
                        disabled={busy}
                        onClick={() => {
                            if (
                                window.confirm(
                                    `Delete ${box.machine}? Its agent sessions are archived first. Commits that are not pushed are lost.`,
                                )
                            ) {
                                router.delete(path, { data: back, preserveScroll: true });
                            }
                        }}
                    >
                        <BoxIcon name="del" />
                    </button>
                </>
            )}
        </div>
    );
}
