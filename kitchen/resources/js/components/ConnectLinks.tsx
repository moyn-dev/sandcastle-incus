import { useEffect, useState } from 'react';

import type { ListedBox } from '@/types/lists';
import BoxIcon, { iconButton } from './BoxIcon';

/** Opens the Box in a terminal of the person's own computer through the sc-connect handler. The command
 * is copied too: a browser does not tell the page when no handler is installed. */
function ScConnectLink({ path }: { path: string }) {
    const [copied, setCopied] = useState(false);

    useEffect(() => {
        if (copied) {
            const timer = window.setTimeout(() => setCopied(false), 2000);
            return () => window.clearTimeout(timer);
        }
    }, [copied]);

    return (
        <a
            href={`sc-connect://${path.replace(/^\//, '')}`}
            title={`Open in your terminal, and copy: sc connect ${path}`}
            aria-label="Open in your terminal with sc connect"
            className={iconButton}
            onClick={() => {
                navigator.clipboard?.writeText(`sc connect ${path}`).then(
                    () => setCopied(true),
                    () => {},
                );
            }}
        >
            <BoxIcon name="connect" />
            <span role="status">
                {copied && (
                    <span className="absolute bottom-full left-1/2 mb-1 -translate-x-1/2 rounded bg-fg px-2 py-0.5 text-xs whitespace-nowrap text-bg">
                        Command copied
                    </span>
                )}
            </span>
        </a>
    );
}

/** The ways into a Box from the person's own computer. */
export default function ConnectLinks({ box }: { box: ListedBox }) {
    return (
        <>
            {box.path && <ScConnectLink path={box.path} />}
            {box.herdr_link && (
                <a href={box.herdr_link} title="Add to herdr" aria-label="Add to herdr" className={iconButton}>
                    <BoxIcon name="herdr" />
                </a>
            )}
        </>
    );
}
