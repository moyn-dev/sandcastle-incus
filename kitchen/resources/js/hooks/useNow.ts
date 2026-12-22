import { useSyncExternalStore } from 'react';

let now = Date.now();
let timer: number | undefined;
const listeners = new Set<() => void>();

function subscribe(listener: () => void) {
    listeners.add(listener);
    if (timer === undefined) {
        now = Date.now();
        timer = window.setInterval(() => {
            now = Date.now();
            listeners.forEach((tell) => tell());
        }, 1000);
    }
    return () => {
        listeners.delete(listener);
        if (!listeners.size) {
            window.clearInterval(timer);
            timer = undefined;
        }
    };
}

/** The time, a second at a time: one timer for the page, so its ages move together between polls. */
export default function useNow(): number {
    return useSyncExternalStore(subscribe, () => now);
}
