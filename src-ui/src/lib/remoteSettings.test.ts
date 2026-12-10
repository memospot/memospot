import { describe, expect, it } from "bun:test";
import { normalizeRemoteSettings, remoteSettingsIsValid } from "./remoteSettings";
import type { RemoteUrlResult } from "./types/gen/RemoteUrlResult";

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

/**
 * Fake backend adapter at the system seam. It records every consultation and
 * answers from a fixed table instead of parsing URLs.
 */
function fakeNormalizer() {
    const calls: string[] = [];
    const valid = new Map([["https://example.com/memos", "https://example.com/memos/"]]);
    const normalizeRemoteUrl = async (rawUrl: string): Promise<RemoteUrlResult> => {
        calls.push(rawUrl);
        const url = valid.get(rawUrl);
        return url !== undefined
            ? { kind: "valid", url }
            : { kind: "invalid", reason: "missingScheme" };
    };
    return { calls, normalizeRemoteUrl };
}

describe("remoteSettings", () => {
    it("rejects an invalid URL when remote is enabled and the URL changed", async () => {
        // GIVEN an enabled remote URL changing to an invalid value
        const { normalizeRemoteUrl } = fakeNormalizer();
        const input = { ...baseline, remoteURL: "192.168.1.5:5230" };

        // WHEN validated THEN it is rejected
        expect(await remoteSettingsIsValid(input, baseline, normalizeRemoteUrl)).toBe(false);
    });

    it("normalizes a valid changed URL and accepts it", async () => {
        // GIVEN an enabled remote URL changing to a valid value without a slash
        const { normalizeRemoteUrl } = fakeNormalizer();
        const input = { ...baseline, remoteURL: "https://example.com/memos" };

        // WHEN prepared THEN the trailing slash is added and it is valid
        expect(
            (await normalizeRemoteSettings(input, baseline, normalizeRemoteUrl)).remoteURL
        ).toBe("https://example.com/memos/");
        expect(await remoteSettingsIsValid(input, baseline, normalizeRemoteUrl)).toBe(true);
    });

    it("leaves disabled remote settings untouched even with an invalid URL", async () => {
        // GIVEN remote disabled with an invalid stored URL
        const { calls, normalizeRemoteUrl } = fakeNormalizer();
        const input = { ...baseline, remoteEnabled: false, remoteURL: "not-a-url" };

        // WHEN prepared and validated THEN the recovery path stays open
        // AND the backend is never consulted
        expect(await normalizeRemoteSettings(input, baseline, normalizeRemoteUrl)).toEqual(
            input
        );
        expect(await remoteSettingsIsValid(input, baseline, normalizeRemoteUrl)).toBe(true);
        expect(calls).toEqual([]);
    });

    it("leaves the URL untouched when only the user agent changes", async () => {
        // GIVEN an invalid stored URL and a user-agent-only edit
        const { calls, normalizeRemoteUrl } = fakeNormalizer();
        const invalidBaseline = { ...baseline, remoteURL: "not-a-url" };
        const input = { ...invalidBaseline, remoteUserAgent: "custom" };

        // WHEN prepared and validated THEN the URL is not revalidated
        // AND the backend is never consulted
        expect(
            await normalizeRemoteSettings(input, invalidBaseline, normalizeRemoteUrl)
        ).toEqual(input);
        expect(await remoteSettingsIsValid(input, invalidBaseline, normalizeRemoteUrl)).toBe(
            true
        );
        expect(calls).toEqual([]);
    });
});
