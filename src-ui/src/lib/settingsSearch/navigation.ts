import type { SettingSearchEntry } from "./collect";

/**
 * Facts about one rendered setting row, reported by the navigation ports.
 *
 * `handle` is an opaque adapter-owned token: the navigator passes it back
 * through the same descriptor and never inspects it. Descriptors cross the
 * seam by identity; the navigator never clones them.
 */
export type SearchNavigationRow = {
    handle: unknown;
    tabIndex: number;
    hasTabIndexAttribute: boolean;
};

/**
 * Facts about one focusable element inside a setting row.
 *
 * `tagName` is lowercased. `inputType` is the DOM `type` property of an
 * input element (a typeless input reports `"text"`), or `""` for every
 * other element. `handle` follows the same rule as the row's.
 */
export type SearchNavigationFocusTarget = {
    handle: unknown;
    tagName: string;
    inputType: string;
    tabIndex: number;
    hasTabIndexAttribute: boolean;
};

/** One atomic layout snapshot, read immediately before scroll arithmetic. */
export type SearchScrollLayout = {
    paneTop: number;
    paneScrollTop: number;
    paneClientHeight: number;
    targetTop: number;
    targetHeight: number;
};

/**
 * Effects the search navigator needs from its host.
 *
 * The navigator owns every decision: retry budget, focus-candidate
 * precedence, the temporary-tabindex and select conditions, scroll
 * centering, and the highlight lifecycle. Implementations only carry
 * those decisions out (production DOM) or record them (tests).
 * Fact queries are synchronous, so layout read at scroll time is never
 * separated from its consumption by an await.
 */
export type SearchNavigationPorts = {
    /** Switch the visible settings section to `sectionId`. */
    updateSection(sectionId: string): Promise<void>;
    /** Wait for the host framework to flush rendering. */
    tick(): Promise<void>;
    /** Wait `delayMs` before a find retry. */
    sleep(delayMs: number): Promise<void>;
    /**
     * Run `callback` once after `delayMs`; return an opaque token that
     * `cancelHighlightExpiry` accepts. Used only for highlight expiry.
     */
    scheduleHighlightExpiry(callback: () => void, delayMs: number): unknown;
    /** Cancel a pending highlight expiry. */
    cancelHighlightExpiry(handle: unknown): void;
    /** Find the rendered row for `settingId`, or null when not rendered yet. */
    findSettingRow(settingId: string): SearchNavigationRow | null;
    /** First element matching `selector` inside `row`, or null. */
    findFocusTarget(
        row: SearchNavigationRow,
        selector: string
    ): SearchNavigationFocusTarget | null;
    /**
     * Snapshot pane and row geometry for a found row. Called only for
     * rows returned by `findSettingRow`, in the same synchronous segment,
     * so the pane that produced the row is still present. Implementations
     * may throw when that invariant is broken.
     */
    measureScrollLayout(row: SearchNavigationRow): SearchScrollLayout;
    /**
     * Scroll the content pane so the target row is vertically centered.
     * May throw when the pane invariant above is broken.
     */
    scrollPaneTo(top: number, behavior: ScrollBehavior): void;
    /**
     * Focus `target` without scrolling. When `needsTemporaryTabIndex`,
     * set `tabindex="-1"` before focusing and remove it in a microtask
     * after focusing. When `shouldSelectText`, select the target's text
     * after focusing.
     */
    focusTarget(
        target: SearchNavigationFocusTarget | SearchNavigationRow,
        options: { needsTemporaryTabIndex: boolean; shouldSelectText: boolean }
    ): void;
    /**
     * Replace the highlight: remove it from `previous` (when set) and
     * apply it to `next` (when set). Expiry passes `next: null`.
     */
    applyHighlight(
        previous: SearchNavigationRow | null,
        next: SearchNavigationRow | null
    ): void;
};

/**
 * Opens a search result and highlights its row. See
 * `createSearchNavigator` for the overlap, not-found and error contract.
 */
export type SearchNavigator = {
    navigateTo(entry: Pick<SettingSearchEntry, "id" | "sectionId">): Promise<void>;
};

const PREFERRED_FOCUS_SELECTORS = [
    "input[type='text']:not([disabled]):not([readonly])",
    "input[type='search']:not([disabled]):not([readonly])",
    "input[type='url']:not([disabled]):not([readonly])",
    "input[type='email']:not([disabled]):not([readonly])",
    "input[type='tel']:not([disabled]):not([readonly])",
    "input[type='password']:not([disabled]):not([readonly])",
    "input:not([type]):not([disabled]):not([readonly])",
    "textarea:not([disabled]):not([readonly])",
    "select:not([disabled])",
    "[contenteditable='true']",
    "button:not([disabled])",
    "input:not([type='hidden']):not([disabled])",
    "[tabindex]:not([tabindex='-1'])"
];

const TEXTUAL_INPUT_TYPES = new Set(["text", "search", "url", "email", "tel", "password"]);

const MAX_FIND_ATTEMPTS = 6;
const FIND_RETRY_DELAY_MS = 50;
const HIGHLIGHT_DURATION_MS = 1400;

function shouldSelectText(target: SearchNavigationFocusTarget): boolean {
    if (target.tagName === "textarea") return true;
    return target.tagName === "input" && TEXTUAL_INPUT_TYPES.has(target.inputType);
}

/**
 * Create the navigator that opens a search result and highlights it.
 *
 * Overlapping calls are allowed: only the latest-started call applies
 * scroll, focus and highlight effects, and a superseded call returns
 * silently at its next await instead of overwriting the newer
 * selection. A result whose row never renders resolves silently,
 * leaving any previous highlight and its running expiry untouched.
 * `updateSection`/`tick`/`sleep` rejections propagate before any
 * scroll, focus or highlight effect, with the previous highlight
 * untouched (the section may already have switched). The DOM
 * adapter's layout read also throws if its pane invariant is broken.
 * `reduceAnimation` is the one-shot snapshot the page reads through
 * `readReduceAnimation`, frozen for the navigator's lifetime.
 */
export function createSearchNavigator(
    ports: SearchNavigationPorts,
    options: { reduceAnimation: boolean }
): SearchNavigator {
    let highlightedRow: SearchNavigationRow | null = null;
    let highlightExpiry: { handle: unknown } | null = null;
    let latestGeneration = 0;

    async function navigateTo(
        entry: Pick<SettingSearchEntry, "id" | "sectionId">
    ): Promise<void> {
        const generation = ++latestGeneration;
        const isSuperseded = () => generation !== latestGeneration;

        await ports.updateSection(entry.sectionId);
        if (isSuperseded()) return;
        await ports.tick();
        if (isSuperseded()) return;

        let row = ports.findSettingRow(entry.id);
        for (let attempt = 0; attempt < MAX_FIND_ATTEMPTS && !row; attempt += 1) {
            await ports.sleep(FIND_RETRY_DELAY_MS);
            if (isSuperseded()) return;
            await ports.tick();
            if (isSuperseded()) return;
            row = ports.findSettingRow(entry.id);
        }
        if (!row) {
            return;
        }

        const layout = ports.measureScrollLayout(row);
        const centeredTop =
            layout.paneScrollTop +
            (layout.targetTop - layout.paneTop) -
            (layout.paneClientHeight / 2 - layout.targetHeight / 2);
        ports.scrollPaneTo(
            Math.max(0, centeredTop),
            options.reduceAnimation ? "auto" : "smooth"
        );

        let focusTarget: SearchNavigationFocusTarget | SearchNavigationRow = row;
        let selectText = false;
        for (const selector of PREFERRED_FOCUS_SELECTORS) {
            const candidate = ports.findFocusTarget(row, selector);
            if (!candidate) continue;
            focusTarget = candidate;
            selectText = shouldSelectText(candidate);
            break;
        }
        ports.focusTarget(focusTarget, {
            needsTemporaryTabIndex:
                !focusTarget.hasTabIndexAttribute && focusTarget.tabIndex < 0,
            shouldSelectText: selectText
        });

        if (highlightExpiry) {
            ports.cancelHighlightExpiry(highlightExpiry.handle);
            highlightExpiry = null;
        }
        ports.applyHighlight(highlightedRow, row);
        highlightedRow = row;

        const expiry: { handle: unknown } = { handle: null };
        expiry.handle = ports.scheduleHighlightExpiry(() => {
            if (highlightExpiry !== expiry) return;
            highlightExpiry = null;
            highlightedRow = null;
            ports.applyHighlight(row, null);
        }, HIGHLIGHT_DURATION_MS);
        highlightExpiry = expiry;
    }

    return { navigateTo };
}
