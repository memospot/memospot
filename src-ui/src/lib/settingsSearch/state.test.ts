import { describe, expect, it } from "bun:test";
import { createInitialSearchState, reduce } from "./index";

describe("search state reducer", () => {
    it("creates a fresh state on every call", () => {
        // GIVEN two freshly created states
        const first = createInitialSearchState();
        const second = createInitialSearchState();

        // WHEN compared THEN they hold the same values without sharing the object
        expect(second).toEqual(first);
        expect(second).not.toBe(first);

        // AND when one is mutated THEN the other is unaffected
        first.query = "theme";
        expect(second.query).toBe("");
    });

    it("resets the active index when the query changes", () => {
        // GIVEN a state with an active result
        const state = { query: "theme", isOpen: true, activeIndex: 3 };

        // WHEN the query changes
        const next = reduce(state, { type: "query", value: "locale" });

        // THEN the query is replaced and the active index returns to the first result
        expect(next).toEqual({ query: "locale", isOpen: true, activeIndex: 0 });
    });

    it("opens only when the query has content", () => {
        // GIVEN a closed state with an empty query
        const start = createInitialSearchState();

        // WHEN focused THEN it stays closed
        expect(reduce(start, { type: "focus" })).toEqual(start);

        // AND with a non-empty query THEN focus opens it
        const typed = { query: " theme ", isOpen: false, activeIndex: 0 };
        expect(reduce(typed, { type: "focus" })).toEqual({ ...typed, isOpen: true });
    });

    it("closes on close and select", () => {
        // GIVEN an open state
        const open = { query: "theme", isOpen: true, activeIndex: 1 };

        // WHEN closed or selected
        // THEN both transitions close the dropdown
        expect(reduce(open, { type: "close" })).toEqual({ ...open, isOpen: false });
        expect(reduce(open, { type: "select" })).toEqual({ ...open, isOpen: false });
    });

    it("wraps arrow moves in both directions", () => {
        // GIVEN three results with the last one active
        const last = { query: "q", isOpen: true, activeIndex: 2 };

        // WHEN moving down THEN it wraps to the first
        expect(reduce(last, { type: "move", delta: 1, count: 3 })).toEqual({
            ...last,
            activeIndex: 0
        });

        // AND moving up from the first wraps to the last
        const first = { ...last, activeIndex: 0 };
        expect(reduce(first, { type: "move", delta: -1, count: 3 })).toEqual({
            ...first,
            activeIndex: 2
        });
    });

    it("ignores moves when there are no results", () => {
        // GIVEN an open state with no results
        const state = { query: "q", isOpen: true, activeIndex: 2 };

        // WHEN moving THEN the state is returned unchanged
        expect(reduce(state, { type: "move", delta: 1, count: 0 })).toBe(state);
    });

    it("sets an active index and rejects negatives", () => {
        // GIVEN an open state
        const state = { query: "q", isOpen: true, activeIndex: 0 };

        // WHEN hovering a result THEN that index becomes active
        expect(reduce(state, { type: "setActive", index: 4 })).toEqual({
            ...state,
            activeIndex: 4
        });

        // AND a negative index is ignored
        expect(reduce(state, { type: "setActive", index: -1 })).toBe(state);
    });

    it("returns the same state for no-op transitions", () => {
        // GIVEN states where an action changes nothing
        const open = { query: "q", isOpen: true, activeIndex: 1 };
        const closed = { query: "q", isOpen: false, activeIndex: 0 };

        // WHEN the action would produce an equal state
        // THEN the same object is returned so reactive consumers do not re-rank
        expect(reduce(open, { type: "focus" })).toBe(open);
        expect(reduce(open, { type: "setActive", index: 1 })).toBe(open);
        expect(reduce(closed, { type: "close" })).toBe(closed);
        expect(reduce(closed, { type: "select" })).toBe(closed);
        const start = createInitialSearchState();
        expect(reduce(start, { type: "query", value: "" })).toBe(start);
        expect(reduce(open, { type: "move", delta: 0, count: 3 })).toBe(open);
    });
});
