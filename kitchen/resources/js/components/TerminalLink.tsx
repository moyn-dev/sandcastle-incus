import BoxIcon, { iconButton } from './BoxIcon';

/** Opens the Box's terminal in a window named for the Box. A second click goes back to that
 * window without reloading it, which would start a new shell. */
export default function TerminalLink({ machine }: { machine: string }) {
    const name = `${machine}-terminal`;

    return (
        <a
            href={`/boxes/${machine}/terminal`}
            target={name}
            title="Terminal"
            aria-label="Terminal"
            className={iconButton}
            onClick={(event) => {
                try {
                    const opened = window.open('', name);
                    if (!opened) {
                        return;
                    }
                    if (opened.location.href === 'about:blank') {
                        opened.location.href = event.currentTarget.href;
                    }
                    opened.focus();
                    event.preventDefault();
                } catch {
                    // A window the page may not touch: the link itself opens the terminal.
                }
            }}
        >
            <BoxIcon name="term" />
        </a>
    );
}
