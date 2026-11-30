import { describe, expect, it } from "bun:test";
import { classifyServerTarget } from "./loaderState";

describe("classifyServerTarget", () => {
    it("classifies managed targets as localhost", () => {
        // GIVEN a managed target
        const target = { kind: "managed" as const, url: "http://localhost:5230/" };

        // WHEN classified THEN it is localhost
        expect(classifyServerTarget(target)).toEqual({
            kind: "managed",
            url: "http://localhost:5230/",
            isLocalhost: true
        });
    });

    it("classifies remote targets as non-localhost", () => {
        // GIVEN a remote target
        const target = { kind: "remote" as const, url: "https://example.com/" };

        // WHEN classified THEN it is not localhost
        expect(classifyServerTarget(target)).toEqual({
            kind: "remote",
            url: "https://example.com/",
            isLocalhost: false
        });
    });

    it("keeps invalid targets redacted with their reason", () => {
        // GIVEN an invalid target
        const target = {
            kind: "invalid" as const,
            display: "<invalid URL>",
            reason: "missingScheme" as const
        };

        // WHEN classified THEN the display and reason are preserved
        expect(classifyServerTarget(target)).toEqual({
            kind: "invalid",
            display: "<invalid URL>",
            reason: "missingScheme"
        });
    });
});
