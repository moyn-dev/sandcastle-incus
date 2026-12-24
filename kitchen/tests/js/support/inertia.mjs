// Inertia's router as the page's hooks use it: every reload is kept in `reloads` and answered at once with `answer`.
export const reloads = [];
export const answer = { props: {} };

export const router = {
    reload(options) {
        reloads.push(options);
        options.onSuccess?.({ props: { ...answer.props } });
        options.onFinish?.();
    },
};
