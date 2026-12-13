import { describe, expect, it } from "bun:test";
import {
    createSearchNavigator,
    type SearchNavigationFocusTarget,
    type SearchNavigationPorts,
    type SearchNavigationRow,
    type SearchScrollLayout,
    type SettingSearchEntry
} from "./index";

const FIRST_FOCUS_SELECTOR = "input[type='text']:not([disabled]):not([readonly])";

type ScheduledExpiry = {
    handle: number;
    callback: () => void;
    delayMs: number;
    isCancelled: boolean;
    hasFired: boolean;
};

function row(
    handle: string,
    overrides: Partial<SearchNavigationRow> = {}
): SearchNavigationRow {
    return {
        handle,
        tabIndex: -1,
        hasTabIndexAttribute: false,
        ...overrides
    };
}

function candidate(
    handle: string,
    overrides: Partial<SearchNavigationFocusTarget> = {}
): SearchNavigationFocusTarget {
    return {
        handle,
        tagName: "div",
        inputType: "",
        tabIndex: 0,
        hasTabIndexAttribute: false,
        ...overrides
    };
}

function entry(id = "view-theme", sectionId = "view"): SettingSearchEntry {
    return { id, label: "Theme", keywords: [], sectionId, sectionLabel: "View" };
}

// Centered top for the default layout: 40 + (300 - 100) - (400 / 2 - 40 / 2) = 60.
const DEFAULT_LAYOUT: SearchScrollLayout = {
    paneTop: 100,
    paneScrollTop: 40,
    paneClientHeight: 400,
    targetTop: 300,
    targetHeight: 40
};

type HarnessOptions = {
    rowResults?: Array<SearchNavigationRow | null>;
    candidatesBySelector?: Record<string, SearchNavigationFocusTarget>;
    layout?: SearchScrollLayout;
    reduceAnimation?: boolean;
    updateSectionError?: Error;
    tickError?: Error;
    sleepError?: Error;
    holdSleeps?: boolean;
};

function createHarness(options: HarnessOptions = {}) {
    const journal: string[] = [];
    const record = {
        sleeps: [] as number[],
        findSettingRowIds: [] as string[],
        focusQueries: [] as string[],
        focusCalls: [] as Array<{
            handle: unknown;
            needsTemporaryTabIndex: boolean;
            shouldSelectText: boolean;
        }>,
        scrolls: [] as Array<{ top: number; behavior: ScrollBehavior }>,
        highlightCalls: [] as Array<{ previous: unknown; next: unknown }>,
        scheduledExpiries: [] as ScheduledExpiry[],
        cancelledHandles: [] as unknown[]
    };
    const rowResults = [...(options.rowResults ?? [])];
    const candidatesBySelector = options.candidatesBySelector ?? {};
    const layout = options.layout ?? DEFAULT_LAYOUT;
    let nextExpiryHandle = 0;
    const pendingSleeps: Array<() => void> = [];

    const ports: SearchNavigationPorts = {
        updateSection: async (sectionId) => {
            journal.push(`updateSection:${sectionId}`);
            if (options.updateSectionError) throw options.updateSectionError;
        },
        tick: async () => {
            journal.push("tick");
            if (options.tickError) throw options.tickError;
        },
        sleep: async (delayMs) => {
            journal.push(`sleep:${delayMs}`);
            record.sleeps.push(delayMs);
            if (options.sleepError) throw options.sleepError;
            if (options.holdSleeps) {
                await new Promise<void>((resolve) => {
                    pendingSleeps.push(resolve);
                });
            }
        },
        scheduleHighlightExpiry: (callback, delayMs) => {
            const expiry: ScheduledExpiry = {
                handle: ++nextExpiryHandle,
                callback,
                delayMs,
                isCancelled: false,
                hasFired: false
            };
            record.scheduledExpiries.push(expiry);
            journal.push(`scheduleHighlightExpiry:${delayMs}`);
            return expiry.handle;
        },
        cancelHighlightExpiry: (handle) => {
            record.cancelledHandles.push(handle);
            journal.push(`cancelHighlightExpiry:${String(handle)}`);
            const expiry = record.scheduledExpiries.find((candidateExpiry) => {
                return candidateExpiry.handle === handle;
            });
            if (expiry) expiry.isCancelled = true;
        },
        findSettingRow: (settingId) => {
            journal.push(`findSettingRow:${settingId}`);
            record.findSettingRowIds.push(settingId);
            return rowResults.shift() ?? null;
        },
        findFocusTarget: (foundRow, selector) => {
            journal.push(`findFocusTarget:${String(foundRow.handle)}:${selector}`);
            record.focusQueries.push(selector);
            return candidatesBySelector[selector] ?? null;
        },
        measureScrollLayout: (foundRow) => {
            journal.push(`measureScrollLayout:${String(foundRow.handle)}`);
            return layout;
        },
        scrollPaneTo: (top, behavior) => {
            journal.push(`scrollPaneTo:${top}:${behavior}`);
            record.scrolls.push({ top, behavior });
        },
        focusTarget: (target, focusOptions) => {
            journal.push(
                `focusTarget:${String(target.handle)}:${focusOptions.needsTemporaryTabIndex}:${focusOptions.shouldSelectText}`
            );
            record.focusCalls.push({ handle: target.handle, ...focusOptions });
        },
        applyHighlight: (previous, next) => {
            journal.push(
                `applyHighlight:${String(previous?.handle ?? null)}->${String(next?.handle ?? null)}`
            );
            record.highlightCalls.push({
                previous: previous?.handle ?? null,
                next: next?.handle ?? null
            });
        }
    };

    function fireNextExpiry() {
        const expiry = record.scheduledExpiries.find((scheduled) => {
            return !scheduled.isCancelled && !scheduled.hasFired;
        });
        if (!expiry) throw new Error("no pending highlight expiry");
        expiry.hasFired = true;
        expiry.callback();
    }

    function fireExpiry(handle: number) {
        const expiry = record.scheduledExpiries.find((scheduled) => {
            return scheduled.handle === handle;
        });
        if (!expiry) throw new Error(`no scheduled expiry with handle ${handle}`);
        expiry.hasFired = true;
        expiry.callback();
    }

    function pendingSleepCount(): number {
        return pendingSleeps.length;
    }

    function releaseNextSleep() {
        const release = pendingSleeps.shift();
        if (!release) throw new Error("no held sleep to release");
        release();
    }

    return {
        journal,
        record,
        fireNextExpiry,
        fireExpiry,
        pendingSleepCount,
        releaseNextSleep,
        navigator: createSearchNavigator(ports, {
            reduceAnimation: options.reduceAnimation ?? false
        })
    };
}

describe("createSearchNavigator", () => {
    it("switches section, centers, focuses and highlights a found result", async () => {
        // GIVEN a row already rendered with a textual input inside it
        const harness = createHarness({
            rowResults: [row("view-theme")],
            candidatesBySelector: {
                [FIRST_FOCUS_SELECTOR]: candidate("theme-input", {
                    tagName: "input",
                    inputType: "text"
                })
            }
        });

        // WHEN the result is selected
        await harness.navigator.navigateTo(entry());

        // THEN the section switches first, then the pane centers on the row,
        // the input is focused and selected, and the row is highlighted
        expect(harness.journal).toEqual([
            "updateSection:view",
            "tick",
            "findSettingRow:view-theme",
            "measureScrollLayout:view-theme",
            "scrollPaneTo:60:smooth",
            `findFocusTarget:view-theme:${FIRST_FOCUS_SELECTOR}`,
            "focusTarget:theme-input:false:true",
            "applyHighlight:null->view-theme",
            "scheduleHighlightExpiry:1400"
        ]);
        expect(harness.record.focusCalls).toEqual([
            { handle: "theme-input", needsTemporaryTabIndex: false, shouldSelectText: true }
        ]);
    });

    it("retries the find with pauses until the row renders", async () => {
        // GIVEN a row that appears only on the third find
        const harness = createHarness({
            rowResults: [null, null, row("view-theme")],
            candidatesBySelector: {
                [FIRST_FOCUS_SELECTOR]: candidate("theme-input", {
                    tagName: "input",
                    inputType: "text"
                })
            }
        });

        // WHEN the result is selected
        await harness.navigator.navigateTo(entry());

        // THEN each miss waits 50ms and ticks before re-finding,
        // and navigation completes against the row once it appears
        expect(harness.record.findSettingRowIds).toEqual([
            "view-theme",
            "view-theme",
            "view-theme"
        ]);
        expect(harness.record.sleeps).toEqual([50, 50]);
        expect(harness.journal.filter((call) => call === "tick")).toHaveLength(3);
        expect(harness.record.scrolls).toEqual([{ top: 60, behavior: "smooth" }]);
        expect(harness.record.highlightCalls).toEqual([{ previous: null, next: "view-theme" }]);
    });

    it("gives up after the retry budget without touching the DOM", async () => {
        // GIVEN a row that never renders
        const harness = createHarness({ rowResults: [] });

        // WHEN the result is selected
        await harness.navigator.navigateTo(entry());

        // THEN it retried six times and performed no scroll, focus or highlight
        expect(harness.record.findSettingRowIds).toHaveLength(7);
        expect(harness.record.sleeps).toEqual([50, 50, 50, 50, 50, 50]);
        expect(harness.journal).toEqual([
            "updateSection:view",
            "tick",
            "findSettingRow:view-theme",
            "sleep:50",
            "tick",
            "findSettingRow:view-theme",
            "sleep:50",
            "tick",
            "findSettingRow:view-theme",
            "sleep:50",
            "tick",
            "findSettingRow:view-theme",
            "sleep:50",
            "tick",
            "findSettingRow:view-theme",
            "sleep:50",
            "tick",
            "findSettingRow:view-theme",
            "sleep:50",
            "tick",
            "findSettingRow:view-theme"
        ]);
        expect(harness.record.scrolls).toEqual([]);
        expect(harness.record.focusCalls).toEqual([]);
        expect(harness.record.highlightCalls).toEqual([]);
        expect(harness.record.scheduledExpiries).toEqual([]);
    });

    it("leaves the previous highlight running when the new row never renders", async () => {
        // GIVEN a highlighted row whose expiry is still pending
        const harness = createHarness({
            rowResults: [row("view-theme")],
            candidatesBySelector: {
                [FIRST_FOCUS_SELECTOR]: candidate("theme-input", {
                    tagName: "input",
                    inputType: "text"
                })
            }
        });
        await harness.navigator.navigateTo(entry());

        // WHEN a different result is selected but its row never renders
        await harness.navigator.navigateTo(entry("view-locale"));

        // THEN the first highlight is neither replaced nor cancelled,
        // and its expiry still clears it afterwards
        expect(harness.record.highlightCalls).toEqual([{ previous: null, next: "view-theme" }]);
        expect(harness.record.cancelledHandles).toEqual([]);
        harness.fireNextExpiry();
        expect(harness.record.highlightCalls).toEqual([
            { previous: null, next: "view-theme" },
            { previous: "view-theme", next: null }
        ]);
    });

    it("clamps the centered scroll position at the top of the pane", async () => {
        // GIVEN a target whose centered position would scroll above the pane top
        const harness = createHarness({
            rowResults: [row("view-theme")],
            layout: { ...DEFAULT_LAYOUT, targetTop: 120 }
        });

        // WHEN the result is selected
        await harness.navigator.navigateTo(entry());

        // THEN the pane scrolls to the clamped position instead of a negative one
        expect(harness.record.scrolls).toEqual([{ top: 0, behavior: "smooth" }]);
    });

    it("scrolls without animation when reduced animation is set", async () => {
        // GIVEN the reduced-animation setting captured at setup
        const harness = createHarness({
            rowResults: [row("view-theme")],
            reduceAnimation: true
        });

        // WHEN the result is selected
        await harness.navigator.navigateTo(entry());

        // THEN the pane jumps to the centered position without smoothing
        expect(harness.record.scrolls).toEqual([{ top: 60, behavior: "auto" }]);
    });

    it("queries focus candidates in preference order and stops at the first hit", async () => {
        // GIVEN no textual input in the row, but a URL input reachable by the third selector
        const urlSelector = "input[type='url']:not([disabled]):not([readonly])";
        const harness = createHarness({
            rowResults: [row("view-theme")],
            candidatesBySelector: {
                [urlSelector]: candidate("url-input", { tagName: "input", inputType: "url" })
            }
        });

        // WHEN the result is selected
        await harness.navigator.navigateTo(entry());

        // THEN selectors run in order until the URL input answers, and no later queries run
        expect(harness.record.focusQueries).toEqual([
            FIRST_FOCUS_SELECTOR,
            "input[type='search']:not([disabled]):not([readonly])",
            urlSelector
        ]);
        expect(harness.record.focusCalls).toEqual([
            { handle: "url-input", needsTemporaryTabIndex: false, shouldSelectText: true }
        ]);
    });

    it("focuses the row itself when no candidate matches", async () => {
        // GIVEN a row with nothing focusable inside it
        const harness = createHarness({ rowResults: [row("view-theme")] });

        // WHEN the result is selected
        await harness.navigator.navigateTo(entry());

        // THEN every selector is tried and the row takes focus,
        // with a temporary tabindex because it has none and is not tabbable,
        // and without text selection
        expect(harness.record.focusQueries).toHaveLength(13);
        expect(harness.record.focusCalls).toEqual([
            { handle: "view-theme", needsTemporaryTabIndex: true, shouldSelectText: false }
        ]);
    });

    it("requests a temporary tabindex only when the target has none and is not tabbable", async () => {
        // GIVEN focus targets covering each branch of the tabindex condition
        const cases = [
            {
                target: candidate("plain-input", {
                    tagName: "input",
                    inputType: "text",
                    tabIndex: -1,
                    hasTabIndexAttribute: false
                }),
                expected: true
            },
            {
                target: candidate("attributed-input", {
                    tagName: "input",
                    inputType: "text",
                    tabIndex: -1,
                    hasTabIndexAttribute: true
                }),
                expected: false
            },
            {
                target: candidate("tabbable-input", {
                    tagName: "input",
                    inputType: "text",
                    tabIndex: 0,
                    hasTabIndexAttribute: false
                }),
                expected: false
            }
        ];

        for (const { target, expected } of cases) {
            const harness = createHarness({
                rowResults: [row("view-theme")],
                candidatesBySelector: { [FIRST_FOCUS_SELECTOR]: target }
            });

            // WHEN the result is selected
            await harness.navigator.navigateTo(entry());

            // THEN the temporary-tabindex request matches the branch
            expect(harness.record.focusCalls).toEqual([
                {
                    handle: target.handle,
                    needsTemporaryTabIndex: expected,
                    shouldSelectText: true
                }
            ]);
        }
    });

    it("selects text only for textual inputs and textareas", async () => {
        // GIVEN focus targets covering each select branch
        const cases = [
            {
                target: candidate("password-input", {
                    tagName: "input",
                    inputType: "password"
                }),
                expected: true
            },
            {
                // A typeless input reports type "text" through the DOM property
                target: candidate("typeless-input", { tagName: "input", inputType: "text" }),
                expected: true
            },
            {
                target: candidate("checkbox-input", {
                    tagName: "input",
                    inputType: "checkbox"
                }),
                expected: false
            },
            { target: candidate("notes-area", { tagName: "textarea" }), expected: true },
            { target: candidate("mode-select", { tagName: "select" }), expected: false },
            { target: candidate("save-button", { tagName: "button" }), expected: false },
            { target: candidate("rich-text", { tagName: "div" }), expected: false }
        ];

        for (const { target, expected } of cases) {
            const harness = createHarness({
                rowResults: [row("view-theme")],
                candidatesBySelector: { [FIRST_FOCUS_SELECTOR]: target }
            });

            // WHEN the result is selected
            await harness.navigator.navigateTo(entry());

            // THEN text is selected only for textual inputs and textareas
            expect(harness.record.focusCalls).toEqual([
                {
                    handle: target.handle,
                    needsTemporaryTabIndex: false,
                    shouldSelectText: expected
                }
            ]);
        }
    });

    it("replaces the previous highlight and cancels its expiry when re-selecting", async () => {
        // GIVEN two rendered rows selected in sequence
        const harness = createHarness({
            rowResults: [row("view-theme"), row("view-locale")],
            candidatesBySelector: {
                [FIRST_FOCUS_SELECTOR]: candidate("theme-input", {
                    tagName: "input",
                    inputType: "text"
                })
            }
        });
        await harness.navigator.navigateTo(entry("view-theme"));

        // WHEN the second result is selected
        await harness.navigator.navigateTo(entry("view-locale"));

        // THEN the first highlight is replaced and its expiry cancelled,
        // so firing timers afterwards only expires the second highlight
        expect(harness.record.highlightCalls).toEqual([
            { previous: null, next: "view-theme" },
            { previous: "view-theme", next: "view-locale" }
        ]);
        expect(harness.record.cancelledHandles).toEqual([1]);
        expect(harness.record.scheduledExpiries.map((expiry) => expiry.delayMs)).toEqual([
            1400, 1400
        ]);
        harness.fireNextExpiry();
        expect(harness.record.highlightCalls).toEqual([
            { previous: null, next: "view-theme" },
            { previous: "view-theme", next: "view-locale" },
            { previous: "view-locale", next: null }
        ]);
        expect(() => harness.fireNextExpiry()).toThrow();
    });

    it("restarts the highlight timer when the same row is re-selected", async () => {
        // GIVEN the same row selected twice in a row
        const themeRow = row("view-theme");
        const harness = createHarness({
            rowResults: [themeRow, themeRow],
            candidatesBySelector: {
                [FIRST_FOCUS_SELECTOR]: candidate("theme-input", {
                    tagName: "input",
                    inputType: "text"
                })
            }
        });
        await harness.navigator.navigateTo(entry());

        // WHEN the same result is selected again
        await harness.navigator.navigateTo(entry());

        // THEN the highlight is re-applied to the row and only the newest expiry is live
        expect(harness.record.highlightCalls).toEqual([
            { previous: null, next: "view-theme" },
            { previous: "view-theme", next: "view-theme" }
        ]);
        expect(harness.record.cancelledHandles).toEqual([1]);
        harness.fireNextExpiry();
        expect(harness.record.highlightCalls).toEqual([
            { previous: null, next: "view-theme" },
            { previous: "view-theme", next: "view-theme" },
            { previous: "view-theme", next: null }
        ]);
    });

    it("propagates a section-switch failure before any DOM effect", async () => {
        // GIVEN a section switch that rejects
        const failure = new Error("section switch failed");
        const harness = createHarness({
            rowResults: [row("view-theme")],
            updateSectionError: failure
        });

        // WHEN the result is selected
        let caught: unknown;
        try {
            await harness.navigator.navigateTo(entry());
        } catch (error) {
            caught = error;
        }

        // THEN the failure propagates and nothing else was attempted
        expect(caught).toBe(failure);
        expect(harness.journal).toEqual(["updateSection:view"]);
        expect(harness.record.findSettingRowIds).toEqual([]);
        expect(harness.record.scrolls).toEqual([]);
        expect(harness.record.focusCalls).toEqual([]);
        expect(harness.record.highlightCalls).toEqual([]);
    });

    it("lets only the latest overlapping navigation apply its effects", async () => {
        // GIVEN a first selection whose row has not rendered yet, held in its retry pause
        const harness = createHarness({
            rowResults: [null, row("view-locale")],
            holdSleeps: true,
            candidatesBySelector: {
                [FIRST_FOCUS_SELECTOR]: candidate("locale-input", {
                    tagName: "input",
                    inputType: "text"
                })
            }
        });
        const firstNavigation = harness.navigator.navigateTo(entry("view-theme"));
        for (let attempt = 0; attempt < 50 && harness.pendingSleepCount() === 0; attempt += 1) {
            await Promise.resolve();
        }
        expect(harness.pendingSleepCount()).toBe(1);

        // WHEN a second selection starts and completes while the first is held,
        // and the first is then released
        await harness.navigator.navigateTo(entry("view-locale"));
        harness.releaseNextSleep();
        await firstNavigation;

        // THEN the first navigation applied nothing further: the second
        // selection's highlight stands and its expiry was never cancelled
        expect(harness.journal).toEqual([
            "updateSection:view",
            "tick",
            "findSettingRow:view-theme",
            "sleep:50",
            "updateSection:view",
            "tick",
            "findSettingRow:view-locale",
            "measureScrollLayout:view-locale",
            "scrollPaneTo:60:smooth",
            `findFocusTarget:view-locale:${FIRST_FOCUS_SELECTOR}`,
            "focusTarget:locale-input:false:true",
            "applyHighlight:null->view-locale",
            "scheduleHighlightExpiry:1400"
        ]);
        expect(harness.record.highlightCalls).toEqual([
            { previous: null, next: "view-locale" }
        ]);
        expect(harness.record.cancelledHandles).toEqual([]);
        harness.fireNextExpiry();
        expect(harness.record.highlightCalls).toEqual([
            { previous: null, next: "view-locale" },
            { previous: "view-locale", next: null }
        ]);
    });

    it("ignores a cancelled expiry callback that fires anyway", async () => {
        // GIVEN two selections in sequence, so the first expiry was cancelled
        const harness = createHarness({
            rowResults: [row("view-theme"), row("view-locale")],
            candidatesBySelector: {
                [FIRST_FOCUS_SELECTOR]: candidate("theme-input", {
                    tagName: "input",
                    inputType: "text"
                })
            }
        });
        await harness.navigator.navigateTo(entry("view-theme"));
        await harness.navigator.navigateTo(entry("view-locale"));

        // WHEN the cancelled callback fires anyway
        harness.fireExpiry(1);

        // THEN the current highlight is untouched,
        // and the live expiry still clears it afterwards
        expect(harness.record.highlightCalls).toEqual([
            { previous: null, next: "view-theme" },
            { previous: "view-theme", next: "view-locale" }
        ]);
        harness.fireNextExpiry();
        expect(harness.record.highlightCalls).toEqual([
            { previous: null, next: "view-theme" },
            { previous: "view-theme", next: "view-locale" },
            { previous: "view-locale", next: null }
        ]);
    });

    it("propagates tick and sleep failures before any scroll, focus or highlight", async () => {
        // GIVEN a tick that rejects after the section switch
        const tickFailure = new Error("tick failed");
        const tickHarness = createHarness({
            rowResults: [row("view-theme")],
            tickError: tickFailure
        });

        // WHEN the result is selected
        let caught: unknown;
        try {
            await tickHarness.navigator.navigateTo(entry());
        } catch (error) {
            caught = error;
        }

        // THEN the failure propagates with no find, scroll, focus or highlight
        expect(caught).toBe(tickFailure);
        expect(tickHarness.journal).toEqual(["updateSection:view", "tick"]);
        expect(tickHarness.record.scrolls).toEqual([]);
        expect(tickHarness.record.focusCalls).toEqual([]);
        expect(tickHarness.record.highlightCalls).toEqual([]);

        // AND GIVEN a sleep that rejects during a find retry
        const sleepFailure = new Error("sleep failed");
        const sleepHarness = createHarness({ rowResults: [], sleepError: sleepFailure });

        // WHEN the result is selected
        caught = undefined;
        try {
            await sleepHarness.navigator.navigateTo(entry());
        } catch (error) {
            caught = error;
        }

        // THEN the failure propagates with no scroll, focus or highlight
        expect(caught).toBe(sleepFailure);
        expect(sleepHarness.journal).toEqual([
            "updateSection:view",
            "tick",
            "findSettingRow:view-theme",
            "sleep:50"
        ]);
        expect(sleepHarness.record.scrolls).toEqual([]);
        expect(sleepHarness.record.focusCalls).toEqual([]);
        expect(sleepHarness.record.highlightCalls).toEqual([]);
        expect(sleepHarness.record.scheduledExpiries).toEqual([]);
    });
});
