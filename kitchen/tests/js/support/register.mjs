// Lets a test load the page's hooks in Node (#567): `@/` is `resources/js/`, a module's own imports name no
// extension, and React and Inertia are the fakes beside this file. Import this before the hooks, with `await import`.
import { registerHooks } from 'node:module';

const js = new URL('../../../resources/js/', import.meta.url);
const fakes = {
    react: new URL('./react.mjs', import.meta.url).href,
    '@inertiajs/react': new URL('./inertia.mjs', import.meta.url).href,
};

registerHooks({
    resolve(specifier, context, next) {
        if (specifier in fakes) return { url: fakes[specifier], shortCircuit: true };
        if (specifier.startsWith('@/')) return next(new URL(`${specifier.slice(2)}.ts`, js).href, context);
        if (specifier.startsWith('.') && context.parentURL?.startsWith(js.href) && !/\.[cm]?[jt]sx?$/.test(specifier))
            return next(`${specifier}.ts`, context);
        return next(specifier, context);
    },
});
