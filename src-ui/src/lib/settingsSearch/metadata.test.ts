import { describe, expect, it } from "bun:test";
import { normalizeSettingSearchLabel } from "./metadata";

describe("normalizeSettingSearchLabel", () => {
    it("returns an empty string for a missing label", () => {
        // GIVEN no label
        // WHEN the label is normalized
        const normalized = normalizeSettingSearchLabel(undefined);

        // THEN the result is empty
        expect(normalized).toEqual("");
    });

    it("collapses whitespace and trims the label", () => {
        // GIVEN a label with runs of whitespace
        const label = "  Remote   server\n  URL ";

        // WHEN the label is normalized
        const normalized = normalizeSettingSearchLabel(label);

        // THEN single spaces separate the words and no padding remains
        expect(normalized).toEqual("Remote server URL");
    });

    it("strips tags while keeping the inner text", () => {
        // GIVEN a label carrying markup, as descriptions do
        const label = "Use <em>12h</em> or <em>1d</em>";

        // WHEN the label is normalized
        const normalized = normalizeSettingSearchLabel(label);

        // THEN the result is the plain text the user reads
        expect(normalized).toEqual("Use 12h or 1d");
    });

    it("leaves no complete tag behind for nested markup", () => {
        // GIVEN a label where nested angle brackets surround script-like text
        const label = "<<script>script>alert(1)";

        // WHEN the label is normalized
        const normalized = normalizeSettingSearchLabel(label);

        // THEN no complete tag remains in the result
        expect(normalized).toEqual("script>alert(1)");
        expect(normalized).not.toMatch(/<[^>]*>/);
    });
});
