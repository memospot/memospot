import { describe, expect, it } from "bun:test";
import {
    groupSettingsEntries,
    rankSettingsEntries,
    type SettingSearchEntry,
    showNoResults
} from "./index";

function entry(
    id: string,
    label: string,
    keywords: string[] = [],
    sectionId = "view",
    sectionLabel = "View"
): SettingSearchEntry {
    return { id, label, keywords, sectionId, sectionLabel };
}

describe("rankSettingsEntries", () => {
    it("matches nothing for empty queries or empty entries", () => {
        // GIVEN one entry and one empty entry list
        const theme = entry("view-theme", "Theme");

        // WHEN the query is empty or whitespace
        // THEN nothing matches
        expect(rankSettingsEntries([theme], "")).toEqual([]);
        expect(rankSettingsEntries([theme], "   ")).toEqual([]);

        // AND an empty entry list matches nothing even with a query
        expect(rankSettingsEntries([], "theme")).toEqual([]);
    });

    it("prefers a label match over a keyword-only match", () => {
        // GIVEN the same exact term in a label and in keywords only
        const labelMatch = entry("label-match", "remote");
        const keywordMatch = entry("keyword-match", "other", ["remote"]);

        // WHEN ranked for that term
        const ranked = rankSettingsEntries([keywordMatch, labelMatch], "remote");

        // THEN both are found and the label match comes first (0.75 vs 0.25)
        expect(ranked.map((result) => result.id)).toEqual(["label-match", "keyword-match"]);
    });

    it("caps the ranked results at 25", () => {
        // GIVEN more matching entries than the result limit
        const entries = Array.from({ length: 30 }, (_, index) =>
            entry(`view-${index}`, `alpha setting ${index}`)
        );

        // WHEN ranked for the shared term
        // THEN the dropdown receives at most 25 results
        expect(rankSettingsEntries(entries, "alpha")).toHaveLength(25);
    });

    it("matches terms away from the start of the label", () => {
        // GIVEN a label where the term sits at the end
        const theme = entry("view-theme", "Appearance theme");

        // WHEN ranked for that term
        // THEN location does not prevent the match
        expect(rankSettingsEntries([theme], "theme").map((result) => result.id)).toEqual([
            "view-theme"
        ]);
    });
});

describe("groupSettingsEntries", () => {
    it("groups in first-seen order and caps each section at five", () => {
        // GIVEN eight ranked results from one section
        const results = Array.from({ length: 8 }, (_, index) =>
            entry(`view-${index}`, `S${index}`)
        );

        // WHEN grouped
        const groups = groupSettingsEntries(results);

        // THEN one group holds the first five results in order
        expect(groups).toHaveLength(1);
        expect(groups[0].sectionId).toBe("view");
        expect(groups[0].items.map((item) => item.id)).toEqual([
            "view-0",
            "view-1",
            "view-2",
            "view-3",
            "view-4"
        ]);
    });

    it("keeps separate sections separate", () => {
        // GIVEN interleaved results from two sections
        const results = [
            entry("view-theme", "Theme", [], "view", "View"),
            entry("memos-mode", "Mode", [], "memos", "Memos"),
            entry("view-locale", "Language", [], "view", "View")
        ];

        // WHEN grouped
        const groups = groupSettingsEntries(results);

        // THEN each section keeps its own items in result order
        expect(groups.map((group) => group.sectionId)).toEqual(["view", "memos"]);
        expect(groups[0].items.map((item) => item.id)).toEqual(["view-theme", "view-locale"]);
        expect(groups[1].items.map((item) => item.id)).toEqual(["memos-mode"]);
    });

    it("flattens grouped results back to the rendered order", () => {
        // GIVEN interleaved sections where one section has more than five matches
        const results = [
            entry("view-a", "A", [], "view", "View"),
            entry("memos-x", "X", [], "memos", "Memos"),
            entry("view-b", "B", [], "view", "View"),
            entry("view-c", "C", [], "view", "View"),
            entry("view-d", "D", [], "view", "View"),
            entry("view-e", "E", [], "view", "View"),
            entry("view-f", "F", [], "view", "View")
        ];

        // WHEN grouped
        const groups = groupSettingsEntries(results);

        // THEN flattening gives exactly what the dropdown renders:
        // section order, capped at five, with later duplicates dropped
        const rendered = groups.flatMap((group) => group.items).map((item) => item.id);
        expect(rendered).toEqual(["view-a", "view-b", "view-c", "view-d", "view-e", "memos-x"]);
        expect(rendered).not.toContain("view-f");
    });
});

describe("showNoResults", () => {
    it("reports no results only for a non-empty query", () => {
        // GIVEN no grouped results
        // WHEN the query is empty THEN the dropdown is not in a no-results state
        expect(showNoResults("", [])).toBe(false);

        // AND when the query has content THEN it reports no results
        expect(showNoResults("theme", [])).toBe(true);

        // AND when groups exist THEN it reports results
        expect(
            showNoResults("theme", [
                {
                    sectionId: "view",
                    sectionLabel: "View",
                    items: [entry("view-theme", "Theme")]
                }
            ])
        ).toBe(false);
    });
});
