import { usePoll } from '@inertiajs/react';
import { useEffect, useState } from 'react';

/** The pairing URL as a QR code, drawn in the browser so the token never leaves the page. */
export default function PairingQrCode({ url }: { url: string }) {
    const [modules, setModules] = useState<boolean[][] | null>(null);

    useEffect(() => {
        let left = false;

        void (async () => {
            const { encode } = await import('uqr');
            if (!left) {
                setModules(encode(url, { ecc: 'M', border: 4 }).data);
            }
        })();

        return () => {
            left = true;
        };
    }, [url]);

    if (!modules) {
        return null;
    }

    const size = modules.length;
    const path = modules.flatMap((row, y) => row.map((dark, x) => (dark ? `M${x} ${y}h1v1h-1z` : ''))).join('');

    return (
        <figure className="m-0">
            <svg
                viewBox={`0 0 ${size} ${size}`}
                width={192}
                height={192}
                role="img"
                aria-label="QR code of the pairing link"
                shapeRendering="crispEdges"
            >
                <rect width={size} height={size} fill="#fff" />
                <path d={path} fill="#000" />
            </svg>
            <figcaption className="text-muted text-sm">Scan with your iPhone (it must be on the tailnet)</figcaption>
        </figure>
    );
}

export function usePairingPoll(active: boolean) {
    const { start, stop } = usePoll(5000, { only: ['links'] }, { autoStart: false });
    useEffect(() => {
        if (active) start();
        else stop();
    }, [active, start, stop]);
}
