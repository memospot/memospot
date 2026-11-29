/**
 * Shared reader for the `reduce-animation` preference.
 *
 * The settings page, its navbar, and the loader read this as a one-shot
 * boolean at setup (the layout writes the key in onMount, which runs after
 * first render, so a fresh profile reads the default until the next launch).
 * Missing or malformed values mean animations stay enabled.
 */
export function readReduceAnimation(): boolean {
    try {
        return JSON.parse(localStorage.getItem("reduce-animation") ?? "false") === true;
    } catch {
        return false;
    }
}
