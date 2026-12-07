import { Link } from '@inertiajs/react';
import { useEffect, useRef, useState } from 'react';

import type { Target } from '@/types/boxes';

interface Props {
    machine: string;
    target: Target;
    /** What Sandcastle says of the Box's Machine. Only a running Box gets a shell. */
    state: 'running' | 'stopped' | 'absent' | 'unknown';
    /** The path of the WebSocket that carries the shell. */
    socket: string;
}

type Connection =
    | { is: 'connecting' }
    | { is: 'open' }
    /** The socket closed, with what the page tells the person. */
    | { is: 'ended'; why: string }
    | { is: 'failed'; why: string };

const WHY_NO_SHELL: Record<Exclude<Props['state'], 'running'>, string> = {
    stopped: 'The Box is stopped. A shell needs a running Box.',
    absent: 'The Box is not on Sandcastle.',
    unknown: 'Sandcastle did not answer, so the Kitchen cannot tell whether the Box runs. Reload to try again.',
};

const BACKGROUND = '#15181B';
const FOREGROUND = '#E8E9E4';
/** The most bytes of typing or pasting in one message. */
const PIECE = 64 * 1024;

/** The Kitchen asked again and the person reaches the Box no more. The reason says what they lost. */
const REACH_LOST = 4403;
/** GitHub could not say whether the person still reaches the Box: for five minutes about the repository, for 24 hours about the membership. */
const GITHUB_UNKNOWN = 4503;

/** What a close of the socket means, by the codes the Kitchen sends. */
function whyEnded(event: CloseEvent, wasOpen: boolean): string {
    if (!wasOpen) {
        return 'The terminal could not connect. Reload the page to try again.';
    }
    if (event.code === 1000) {
        return `The shell ended${event.reason ? ` (${event.reason})` : ''}. Reload the page for a new one.`;
    }
    if (event.code === 1001) {
        return 'The Kitchen restarted. Reload the page for a new shell.';
    }
    if (event.code === REACH_LOST) {
        return `The Kitchen closed this terminal. ${event.reason || 'You no longer reach this Box.'}`;
    }
    if (event.code === GITHUB_UNKNOWN) {
        return `The Kitchen closed this terminal. ${event.reason || 'GitHub could not confirm that you still reach this Box.'} Reload the page for a new shell. The reload signs you in with GitHub again if your sign-in has run out. If GitHub is not answering, try again in a few minutes.`;
    }

    return 'The connection to the Box ended. Reload the page for a new shell.';
}

export default function Terminal({ machine, target, state, socket }: Props) {
    const holder = useRef<HTMLDivElement>(null);
    const [connection, setConnection] = useState<Connection>({ is: 'connecting' });

    useEffect(() => {
        const element = holder.current;
        if (state !== 'running' || !element) {
            return;
        }

        let left = false;
        let leave = () => {};

        void (async () => {
            try {
                // Loaded here so that only this page carries the emulator and its WebAssembly.
                const { init, Terminal: Emulator, FitAddon } = await import('ghostty-web');
                await init();
                if (left) {
                    return;
                }

                const emulator = new Emulator({
                    fontSize: 14,
                    fontFamily: 'ui-monospace, "SF Mono", Menlo, Consolas, monospace',
                    theme: { background: BACKGROUND, foreground: FOREGROUND },
                });
                const fit = new FitAddon();
                emulator.loadAddon(fit);
                emulator.open(element);
                fit.fit();

                const scheme = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
                const ws = new WebSocket(`${scheme}//${window.location.host}${socket}`);
                ws.binaryType = 'arraybuffer';
                let wasOpen = false;
                const sendSize = () => {
                    if (ws.readyState === WebSocket.OPEN) {
                        ws.send(JSON.stringify({ cols: emulator.cols, rows: emulator.rows }));
                    }
                };
                const encoder = new TextEncoder();

                ws.onopen = () => {
                    wasOpen = true;
                    setConnection({ is: 'open' });
                    sendSize();
                };
                ws.onmessage = (event: MessageEvent<ArrayBuffer>) => emulator.write(new Uint8Array(event.data));
                ws.onclose = (event) => {
                    if (!left) {
                        setConnection({ is: 'ended', why: whyEnded(event, wasOpen) });
                    }
                };
                emulator.onData((typed) => {
                    // A long paste goes in pieces: the Kitchen ends a terminal on a message over 1 MiB.
                    const bytes = encoder.encode(typed);
                    for (let at = 0; at < bytes.length && ws.readyState === WebSocket.OPEN; at += PIECE) {
                        ws.send(bytes.subarray(at, at + PIECE));
                    }
                });
                emulator.onResize(sendSize);
                const refit = () => fit.fit();
                window.addEventListener('resize', refit);
                emulator.focus();

                leave = () => {
                    window.removeEventListener('resize', refit);
                    ws.close();
                    emulator.dispose();
                };
                if (left) {
                    leave();
                }
            } catch (error) {
                if (!left) {
                    setConnection({ is: 'failed', why: `The terminal did not load: ${String(error)}` });
                }
            }
        })();

        return () => {
            left = true;
            leave();
        };
    }, [state, socket]);

    const notice =
        state !== 'running'
            ? WHY_NO_SHELL[state]
            : connection.is === 'ended' || connection.is === 'failed'
              ? connection.why
              : null;

    return (
        <div className="fixed inset-0 flex flex-col" style={{ background: BACKGROUND, color: FOREGROUND }}>
            <header className="flex items-baseline gap-3 px-3 py-1.5 text-sm">
                <strong className="font-mono">{machine}</strong>
                <a href={target.github_url} target="_blank" rel="noreferrer" className="text-inherit opacity-70">
                    {target.label}
                </a>
                {state === 'running' && (
                    <span className="opacity-70" aria-live="polite">
                        {connection.is === 'connecting' && 'connecting'}
                        {connection.is === 'open' && 'connected'}
                        {connection.is === 'ended' && 'ended'}
                        {connection.is === 'failed' && 'failed'}
                    </span>
                )}
                <Link href="/" className="ml-auto text-inherit opacity-70">
                    Your Boxes
                </Link>
            </header>
            {notice && (
                <p role="alert" className="m-0 border-y border-white/15 px-3 py-2 text-sm">
                    {notice}{' '}
                    {state === 'running' && (
                        <button
                            type="button"
                            className="underline"
                            style={{ color: FOREGROUND }}
                            onClick={() => window.location.reload()}
                        >
                            Reload
                        </button>
                    )}
                </p>
            )}
            <div ref={holder} className="min-h-0 flex-1 px-1.5 pb-1.5" />
        </div>
    );
}
