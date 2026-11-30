import { describe, expect, it } from "bun:test";
import { normalizeRemoteSettings, remoteSettingsIsValid } from "./remoteSettings";

type Input = {
    remoteEnabled: boolean;
    remoteURL: string;
    remoteUserAgent: string;
};

const baseline: Input = {
    remoteEnabled: true,
    remoteURL: "https://example.com/",
    remoteUserAgent: ""
};

describe("remoteSettings", () => {
    it("rejects an invalid URL when remote is enabled and the URL changed", () => {
        // GIVEN an enabled remote URL changing to an invalid value
        const input = { ...baseline, remoteURL: "192.168.1.5:5230" };

        // WHEN validated THEN it is rejected
        expect(remoteSettingsIsValid(input, baseline)).toBe(false);
    });

    it("normalizes a valid changed URL and accepts it", () => {
        // GIVEN an enabled remote URL changing to a valid value without a slash
        const input = { ...baseline, remoteURL: "https://example.com/memos" };

        // WHEN prepared THEN the trailing slash is added and it is valid
        expect(normalizeRemoteSettings(input, baseline).remoteURL).toBe(
            "https://example.com/memos/"
        );
        expect(remoteSettingsIsValid(input, baseline)).toBe(true);
    });

    it("leaves disabled remote settings untouched even with an invalid URL", () => {
        // GIVEN remote disabled with an invalid stored URL
        const input = { ...baseline, remoteEnabled: false, remoteURL: "not-a-url" };

        // WHEN prepared and validated THEN the recovery path stays open
        expect(normalizeRemoteSettings(input, baseline)).toEqual(input);
        expect(remoteSettingsIsValid(input, baseline)).toBe(true);
    });

    it("leaves the URL untouched when only the user agent changes", () => {
        // GIVEN an invalid stored URL and a user-agent-only edit
        const invalidBaseline = { ...baseline, remoteURL: "not-a-url" };
        const input = { ...invalidBaseline, remoteUserAgent: "custom" };

        // WHEN prepared and validated THEN the URL is not revalidated
        expect(normalizeRemoteSettings(input, invalidBaseline)).toEqual(input);
        expect(remoteSettingsIsValid(input, invalidBaseline)).toBe(true);
    });
});
