import { usePoll } from '@inertiajs/react';
import { useEffect } from 'react';

/** Reloads the props in `only` every three seconds while `active` holds, and stops when it no longer does. */
export default function usePollWhile(active: boolean, only: string[]) {
    const { start, stop } = usePoll(3000, { only }, { autoStart: false });

    useEffect(() => {
        if (active) {
            start();
        } else {
            stop();
        }
    }, [active, start, stop]);
}
