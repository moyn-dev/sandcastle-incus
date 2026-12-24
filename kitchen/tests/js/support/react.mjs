// React for one render: `render` calls a hook, runs its effects and returns their cleanup. Dispatched actions are
// kept in `dispatched`; the state stays as the render had it.
const effects = [];
export const dispatched = [];

export function useReducer(reducer, arg, init) {
    return [init ? init(arg) : arg, (action) => dispatched.push(action)];
}

export function useRef(current) {
    return { current };
}

export function useState(initial) {
    return [initial, () => {}];
}

export function useEffect(effect) {
    effects.push(effect);
}

export function render(hook) {
    effects.length = 0;
    hook();
    const cleanups = effects.splice(0).map((effect) => effect());
    return () => cleanups.forEach((cleanup) => cleanup?.());
}
