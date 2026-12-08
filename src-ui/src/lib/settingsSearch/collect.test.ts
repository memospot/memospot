import { describe, expect, it } from "bun:test";
import { mergeCollectedSections } from "./index";

type RowSpec = {
    id?: string;
    label?: string;
    keywords?: string;
};

type FakeRow = {
    dataset: {
        settingId: string | undefined;
        settingLabel: string | undefined;
        settingKeywords: string | undefined;
    };
};

function rowElement(spec: RowSpec): FakeRow {
    return {
        dataset: {
            settingId: spec.id,
            settingLabel: spec.label,
            settingKeywords: spec.keywords
        }
    };
}

function sectionRoot(sectionId: string | undefined, rows: FakeRow[]) {
    return {
        dataset: { sectionRoot: sectionId },
        querySelectorAll: () => rows
    };
}

function rootWithSections(sections: ReturnType<typeof sectionRoot>[]) {
    return {
        querySelectorAll: () => sections
    } as unknown as ParentNode;
}

const findSection = (id: string) => {
    const sections: Record<string, { id: string; label: string }> = {
        view: { id: "view", label: "View" },
        memos: { id: "memos", label: "Memos" }
    };
    return sections[id];
};

describe("mergeCollectedSections", () => {
    it("collects entries with their owning section id", () => {
        // GIVEN a rendered section with two setting rows
        const root = rootWithSections([
            sectionRoot("view", [
                rowElement({ id: "view-theme", label: "Theme", keywords: "dark|light" }),
                rowElement({ id: "view-locale", label: "Language" })
            ])
        ]);

        // WHEN the sections are merged into an empty cache
        const merged = mergeCollectedSections({}, root, findSection);

        // THEN every entry carries the owning section id and label
        expect(merged).toEqual({
            view: [
                {
                    id: "view-theme",
                    label: "Theme",
                    keywords: ["dark", "light"],
                    sectionId: "view",
                    sectionLabel: "View"
                },
                {
                    id: "view-locale",
                    label: "Language",
                    keywords: [],
                    sectionId: "view",
                    sectionLabel: "View"
                }
            ]
        });
    });

    it("returns empty entries when there is nothing to index", () => {
        // GIVEN a DOM with no section containers
        const root = rootWithSections([]);

        // WHEN the sections are merged into an empty cache
        const merged = mergeCollectedSections({}, root, findSection);

        // THEN nothing enters the index
        expect(merged).toEqual({});

        // AND a known section with no rows contributes an empty entry list
        const emptySection = rootWithSections([sectionRoot("view", [])]);
        expect(mergeCollectedSections({}, emptySection, findSection)).toEqual({ view: [] });
    });

    it("keeps duplicate row ids to a single entry", () => {
        // GIVEN a section rendering the same row twice
        const root = rootWithSections([
            sectionRoot("view", [
                rowElement({ id: "memospot-logging", label: "Logging" }),
                rowElement({ id: "memospot-logging", label: "Logging" })
            ])
        ]);

        // WHEN the sections are merged
        const merged = mergeCollectedSections({}, root, findSection);

        // THEN only one entry is indexed
        expect(merged).toEqual({
            view: [
                {
                    id: "memospot-logging",
                    label: "Logging",
                    keywords: [],
                    sectionId: "view",
                    sectionLabel: "View"
                }
            ]
        });
    });

    it("skips rows without setting metadata", () => {
        // GIVEN a section with one unlabeled row next to a valid row
        const root = rootWithSections([
            sectionRoot("view", [
                rowElement({ label: "Missing id" }),
                rowElement({ id: "view-theme", label: "Theme" })
            ])
        ]);

        // WHEN the sections are merged
        const merged = mergeCollectedSections({}, root, findSection);

        // THEN only the fully-described row is indexed
        expect(merged).toEqual({
            view: [
                {
                    id: "view-theme",
                    label: "Theme",
                    keywords: [],
                    sectionId: "view",
                    sectionLabel: "View"
                }
            ]
        });
    });

    it("skips containers without a known section", () => {
        // GIVEN one known section alongside unknown and unlabeled containers
        const root = rootWithSections([
            sectionRoot("view", [rowElement({ id: "view-theme", label: "Theme" })]),
            sectionRoot("unknown", [rowElement({ id: "unknown-row", label: "Unknown" })]),
            sectionRoot(undefined, [rowElement({ id: "stray-row", label: "Stray" })])
        ]);

        // WHEN the sections are merged
        const merged = mergeCollectedSections({}, root, findSection);

        // THEN only the known section enters the index
        expect(Object.keys(merged)).toEqual(["view"]);
    });

    it("collects every section without visiting each one first", () => {
        // GIVEN a settings screen with two mounted section containers
        const root = rootWithSections([
            sectionRoot("view", [rowElement({ id: "view-theme", label: "Theme" })]),
            sectionRoot("memos", [rowElement({ id: "memos-mode", label: "Mode" })])
        ]);

        // WHEN all sections are merged on load
        const merged = mergeCollectedSections({}, root, findSection);

        // THEN both sections contribute entries immediately
        expect(Object.keys(merged).toSorted()).toEqual(["memos", "view"]);
        expect(merged.view).toEqual([
            {
                id: "view-theme",
                label: "Theme",
                keywords: [],
                sectionId: "view",
                sectionLabel: "View"
            }
        ]);
        expect(merged.memos).toEqual([
            {
                id: "memos-mode",
                label: "Mode",
                keywords: [],
                sectionId: "memos",
                sectionLabel: "Memos"
            }
        ]);
    });

    it("returns the same cache when the DOM is unchanged", () => {
        // GIVEN a first merge from a single section
        const root = rootWithSections([
            sectionRoot("view", [rowElement({ id: "view-theme", label: "Theme" })])
        ]);
        const first = mergeCollectedSections({}, root, findSection);

        // WHEN the same DOM is merged again
        // THEN the cache is returned unchanged
        expect(mergeCollectedSections(first, root, findSection)).toBe(first);
    });

    it("rewrites when the row label changes", () => {
        // GIVEN a first merge from a single section
        const before = rootWithSections([
            sectionRoot("view", [rowElement({ id: "view-theme", label: "Theme" })])
        ]);
        const first = mergeCollectedSections({}, before, findSection);

        // WHEN the label changes under the same id with the same keywords
        const after = rootWithSections([
            sectionRoot("view", [rowElement({ id: "view-theme", label: "Appearance" })])
        ]);
        const next = mergeCollectedSections(first, after, findSection);

        // THEN a new cache holds the updated label
        expect(next).not.toBe(first);
        expect(next).toEqual({
            view: [
                {
                    id: "view-theme",
                    label: "Appearance",
                    keywords: [],
                    sectionId: "view",
                    sectionLabel: "View"
                }
            ]
        });

        // AND merging the unchanged DOM again reuses the cache
        expect(mergeCollectedSections(next, after, findSection)).toBe(next);
    });

    it("rewrites when only keywords change", () => {
        // GIVEN a first merge from a single section
        const before = rootWithSections([
            sectionRoot("view", [
                rowElement({ id: "view-theme", label: "Theme", keywords: "dark|light" })
            ])
        ]);
        const first = mergeCollectedSections({}, before, findSection);

        // WHEN only the keywords change under the same id and label
        const after = rootWithSections([
            sectionRoot("view", [
                rowElement({ id: "view-theme", label: "Theme", keywords: "dark|system" })
            ])
        ]);
        const next = mergeCollectedSections(first, after, findSection);

        // THEN a new cache holds the updated keywords
        expect(next).not.toBe(first);
        expect(next).toEqual({
            view: [
                {
                    id: "view-theme",
                    label: "Theme",
                    keywords: ["dark", "system"],
                    sectionId: "view",
                    sectionLabel: "View"
                }
            ]
        });

        // AND merging the unchanged DOM again reuses the cache
        expect(mergeCollectedSections(next, after, findSection)).toBe(next);
    });

    it("picks up rows added to or removed from an existing section", () => {
        // GIVEN a first merge with one row
        const oneRow = rootWithSections([
            sectionRoot("view", [rowElement({ id: "view-theme", label: "Theme" })])
        ]);
        const first = mergeCollectedSections({}, oneRow, findSection);

        // WHEN a row is added to the same section
        const twoRows = rootWithSections([
            sectionRoot("view", [
                rowElement({ id: "view-theme", label: "Theme" }),
                rowElement({ id: "view-locale", label: "Language" })
            ])
        ]);
        const added = mergeCollectedSections(first, twoRows, findSection);

        // THEN a new cache holds both rows
        expect(added).not.toBe(first);
        expect(added).toEqual({
            view: [
                {
                    id: "view-theme",
                    label: "Theme",
                    keywords: [],
                    sectionId: "view",
                    sectionLabel: "View"
                },
                {
                    id: "view-locale",
                    label: "Language",
                    keywords: [],
                    sectionId: "view",
                    sectionLabel: "View"
                }
            ]
        });

        // WHEN the extra row disappears again
        const backToOne = mergeCollectedSections(added, oneRow, findSection);

        // THEN the cache rewrites to the single row
        expect(backToOne).not.toBe(added);
        expect(backToOne).toEqual(first);
    });

    it("rewrites when row identity or section label changes", () => {
        // GIVEN a first merge with one row
        const root = rootWithSections([
            sectionRoot("view", [rowElement({ id: "view-theme", label: "Theme" })])
        ]);
        const first = mergeCollectedSections({}, root, findSection);

        // WHEN the row id changes under the same section
        const renamed = rootWithSections([
            sectionRoot("view", [rowElement({ id: "view-mode", label: "Theme" })])
        ]);
        const next = mergeCollectedSections(first, renamed, findSection);

        // THEN a new cache holds the new identity
        expect(next).not.toBe(first);
        expect(next).toEqual({
            view: [
                {
                    id: "view-mode",
                    label: "Theme",
                    keywords: [],
                    sectionId: "view",
                    sectionLabel: "View"
                }
            ]
        });

        // WHEN the section label changes with the same rows
        const relabeledFind = (id: string) => {
            if (id === "view") return { id: "view", label: "Appearance" };
            return undefined;
        };
        const relabeled = mergeCollectedSections(next, renamed, relabeledFind);

        // THEN the entries carry the new section label
        expect(relabeled).not.toBe(next);
        expect(relabeled).toEqual({
            view: [
                {
                    id: "view-mode",
                    label: "Theme",
                    keywords: [],
                    sectionId: "view",
                    sectionLabel: "Appearance"
                }
            ]
        });
    });

    it("adds and drops sections as the DOM changes", () => {
        // GIVEN a first merge from a single section
        const viewRoot = rootWithSections([
            sectionRoot("view", [rowElement({ id: "view-theme", label: "Theme" })])
        ]);
        const first = mergeCollectedSections({}, viewRoot, findSection);

        // WHEN a section is added THEN the cache gains that section
        const bothRoot = rootWithSections([
            sectionRoot("view", [rowElement({ id: "view-theme", label: "Theme" })]),
            sectionRoot("memos", [rowElement({ id: "memos-mode", label: "Mode" })])
        ]);
        const both = mergeCollectedSections(first, bothRoot, findSection);
        expect(Object.keys(both).toSorted()).toEqual(["memos", "view"]);

        // AND when a section disappears THEN its entries are dropped
        const backToView = mergeCollectedSections(both, viewRoot, findSection);
        expect(Object.keys(backToView)).toEqual(["view"]);
    });

    it("returns the current cache when there is no root", () => {
        // GIVEN a populated cache
        const root = rootWithSections([
            sectionRoot("view", [rowElement({ id: "view-theme", label: "Theme" })])
        ]);
        const first = mergeCollectedSections({}, root, findSection);

        // WHEN merged without a root
        // THEN the same cache is returned
        expect(mergeCollectedSections(first, undefined, findSection)).toBe(first);
    });
});
