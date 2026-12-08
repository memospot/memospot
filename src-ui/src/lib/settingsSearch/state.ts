/**
 * Search UI state machine.
 *
 * Plain TypeScript on purpose: the Svelte component holds the state in
 * `$state` and derives results, so this module stays runes-free and testable
 * with `bun test`.
 */

export type SearchState = {
    query: string;
    isOpen: boolean;
    activeIndex: number;
};

export type SearchAction =
    | { type: "query"; value: string }
    | { type: "focus" }
    | { type: "close" }
    | { type: "move"; delta: number; count: number }
    | { type: "setActive"; index: number }
    | { type: "select" };

export function createInitialSearchState(): SearchState {
    return {
        query: "",
        isOpen: false,
        activeIndex: 0
    };
}

function wrap(index: number, count: number): number {
    return ((index % count) + count) % count;
}

/**
 * Apply one search action.
 *
 * Returns the same state object when the action changes nothing, so reactive
 * callers can skip their write and avoid re-ranking.
 */
export function reduce(state: SearchState, action: SearchAction): SearchState {
    switch (action.type) {
        case "query": {
            if (state.query === action.value && state.activeIndex === 0) return state;
            return { ...state, query: action.value, activeIndex: 0 };
        }
        case "focus": {
            const isOpen = state.query.trim().length > 0;
            return state.isOpen === isOpen ? state : { ...state, isOpen };
        }
        case "close":
            return state.isOpen ? { ...state, isOpen: false } : state;
        case "move": {
            if (action.count === 0) return state;
            const activeIndex = wrap(state.activeIndex + action.delta, action.count);
            return activeIndex === state.activeIndex ? state : { ...state, activeIndex };
        }
        case "setActive":
            if (action.index < 0 || action.index === state.activeIndex) return state;
            return { ...state, activeIndex: action.index };
        case "select":
            return state.isOpen ? { ...state, isOpen: false } : state;
    }
}
