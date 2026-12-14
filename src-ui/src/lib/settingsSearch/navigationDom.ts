import type {
    SearchNavigationFocusTarget,
    SearchNavigationPorts,
    SearchNavigationRow
} from "./navigation";

const HIGHLIGHT_CLASS_NAME = "settings-search-highlight";

/**
 * Production navigation ports over the real settings DOM.
 *
 * `getContentPane` is read on every use, never captured once: the pane
 * element is bound by the settings page after mount. Element handles in
 * the descriptors are the DOM elements themselves, narrowed here.
 */
export function createDomSearchNavigationPorts(options: {
    getContentPane(): HTMLElement | undefined;
    updateSection(sectionId: string): Promise<void>;
    tick(): Promise<void>;
}): SearchNavigationPorts {
    function elementOf(target: SearchNavigationFocusTarget | SearchNavigationRow): HTMLElement {
        return target.handle as HTMLElement;
    }

    function requireContentPane(): HTMLElement {
        const pane = options.getContentPane();
        if (!pane) {
            throw new Error(
                "[settings-search] content pane missing for a row that was just found"
            );
        }
        return pane;
    }

    return {
        updateSection: (sectionId) => options.updateSection(sectionId),
        tick: () => options.tick(),
        sleep: (delayMs) => new Promise((resolve) => setTimeout(resolve, delayMs)),
        scheduleHighlightExpiry: (callback, delayMs) => setTimeout(callback, delayMs),
        cancelHighlightExpiry: (handle) =>
            clearTimeout(handle as ReturnType<typeof setTimeout>),
        findSettingRow: (settingId) => {
            const pane = options.getContentPane();
            if (!pane) return null;
            const rows = pane.querySelectorAll<HTMLElement>("[data-setting-row='true']");
            for (const row of rows) {
                if ((row.dataset.settingId ?? "") !== settingId) continue;
                return {
                    handle: row,
                    tabIndex: row.tabIndex,
                    hasTabIndexAttribute: row.hasAttribute("tabindex")
                };
            }
            return null;
        },
        findFocusTarget: (row, selector) => {
            const candidate = elementOf(row).querySelector<HTMLElement>(selector);
            if (!candidate) return null;
            return {
                handle: candidate,
                tagName: candidate.tagName.toLowerCase(),
                inputType: candidate instanceof HTMLInputElement ? candidate.type : "",
                tabIndex: candidate.tabIndex,
                hasTabIndexAttribute: candidate.hasAttribute("tabindex")
            };
        },
        measureScrollLayout: (row) => {
            const pane = requireContentPane();
            const paneRect = pane.getBoundingClientRect();
            const targetRect = elementOf(row).getBoundingClientRect();
            return {
                paneTop: paneRect.top,
                paneScrollTop: pane.scrollTop,
                paneClientHeight: pane.clientHeight,
                targetTop: targetRect.top,
                targetHeight: targetRect.height
            };
        },
        scrollPaneTo: (top, behavior) => {
            requireContentPane().scrollTo({ top, behavior });
        },
        focusTarget: (target, focusOptions) => {
            const element = elementOf(target);
            if (focusOptions.needsTemporaryTabIndex) {
                element.setAttribute("tabindex", "-1");
            }
            element.focus({ preventScroll: true });
            if (focusOptions.needsTemporaryTabIndex) {
                queueMicrotask(() => {
                    element.removeAttribute("tabindex");
                });
            }
            if (
                focusOptions.shouldSelectText &&
                (element instanceof HTMLInputElement || element instanceof HTMLTextAreaElement)
            ) {
                element.select();
            }
        },
        applyHighlight: (previous, next) => {
            if (previous) elementOf(previous).classList.remove(HIGHLIGHT_CLASS_NAME);
            if (next) elementOf(next).classList.add(HIGHLIGHT_CLASS_NAME);
        }
    };
}
