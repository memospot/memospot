import Fuse from "fuse.js";
import type { SettingSearchEntry } from "./collect";

export type SettingSearchGroup = {
    sectionId: string;
    sectionLabel: string;
    items: SettingSearchEntry[];
};

/**
 * Fuse options preserved from the settings-search component.
 *
 * Changing these changes search behavior; the ranking tests pin the
 * observable consequences.
 */
const FUSE_OPTIONS = {
    threshold: 0.35,
    ignoreLocation: true,
    keys: [
        { name: "label", weight: 0.75 },
        { name: "keywords", weight: 0.25 }
    ]
};

const RESULT_LIMIT = 25;
const MAX_RESULTS_PER_SECTION = 5;

/** Rank entries for a query. Empty or whitespace-only queries match nothing. */
export function rankSettingsEntries(
    entries: readonly SettingSearchEntry[],
    query: string
): SettingSearchEntry[] {
    const trimmed = query.trim();
    if (trimmed.length === 0 || entries.length === 0) return [];

    const fuse = new Fuse([...entries], FUSE_OPTIONS);
    return fuse.search(trimmed, { limit: RESULT_LIMIT }).map((result) => result.item);
}

/**
 * Group ranked results by section, preserving result order.
 *
 * Each section keeps at most five results; later matches in the same section
 * are dropped so one section cannot fill the dropdown.
 */
export function groupSettingsEntries(
    results: readonly SettingSearchEntry[]
): SettingSearchGroup[] {
    const grouped: SettingSearchGroup[] = [];

    for (const result of results) {
        const group = grouped.find((candidate) => candidate.sectionId === result.sectionId);
        if (!group) {
            grouped.push({
                sectionId: result.sectionId,
                sectionLabel: result.sectionLabel,
                items: [result]
            });
            continue;
        }

        if (group.items.length < MAX_RESULTS_PER_SECTION) {
            group.items.push(result);
        }
    }

    return grouped;
}

/** Whether the query is non-empty but produced no grouped results. */
export function showNoResults(query: string, groups: readonly SettingSearchGroup[]): boolean {
    return query.trim().length > 0 && groups.length === 0;
}
