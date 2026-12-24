// Inertia's router as the page's hooks use it: every reload is kept in `reloads` and answered at once with `answer`,
// or, with `answer.later`, when the test calls `answerAll`. A reload that is answered, not cancelled, is kept in
// `applied`: Inertia would show its page. `navigate` fires a navigation's `start` or `finish` event.
export const reloads = [];
export const applied = [];
export const answer = { props: {}, later: false };

const pending = [];
const listeners = { start: [], finish: [] };

function settle(request, success) {
    if (request.done) return;
    request.done = true;
    if (success) {
        applied.push(request.options);
        request.options.onSuccess?.({ props: { ...answer.props } });
    }
    request.options.onFinish?.();
}

export function answerAll() {
    pending.splice(0).forEach((request) => settle(request, true));
}

export function navigate(phase) {
    listeners[phase].forEach((listener) => listener({ detail: { visit: { async: false } } }));
}

export function resetRouter() {
    reloads.length = 0;
    applied.length = 0;
    pending.length = 0;
    answer.props = {};
    answer.later = false;
    listeners.start = [];
    listeners.finish = [];
}

export const router = {
    reload(options) {
        reloads.push(options);
        const request = { options, done: false };
        options.onCancelToken?.({ cancel: () => settle(request, false) });
        if (answer.later) pending.push(request);
        else settle(request, true);
    },
    on(type, listener) {
        listeners[type].push(listener);
        return () => {
            listeners[type] = listeners[type].filter((other) => other !== listener);
        };
    },
};
