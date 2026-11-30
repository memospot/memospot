import { describe, expect, it } from "bun:test";
import { normalizeRemoteUrl } from "./remoteUrl";

describe("normalizeRemoteUrl", () => {
    it("accepts http and https and normalizes the trailing slash", () => {
        // GIVEN valid remote URLs with different authority shapes
        const cases = [
            ["http://example.com", "http://example.com/"],
            ["https://example.com:8443", "https://example.com:8443/"],
            ["https://example.com/memos", "https://example.com/memos/"],
            ["https://example.com/memos/", "https://example.com/memos/"]
        ] as const;

        // WHEN normalized THEN each value ends with a slash
        for (const [raw, expected] of cases) {
            expect(normalizeRemoteUrl(raw)).toEqual({ ok: true, url: expected });
        }
    });

    it("treats an empty value as the managed server", () => {
        // GIVEN an empty value WHEN normalized THEN it stays empty
        expect(normalizeRemoteUrl("  ")).toEqual({ ok: true, url: "" });
    });

    it("rejects missing and malformed schemes", () => {
        // GIVEN URLs without a valid authority delimiter
        const cases = [
            ["192.168.1.5:5230", "missingScheme"],
            ["memos.example.com", "missingScheme"],
            ["http:example.com", "missingScheme"],
            ["http:/example.com", "missingScheme"],
            ["http:///path", "missingHost"],
            ["ftp://example.com", "unsupportedScheme"]
        ] as const;

        // WHEN normalized THEN each is rejected with the expected reason
        for (const [raw, reason] of cases) {
            expect(normalizeRemoteUrl(raw)).toEqual({ ok: false, reason });
        }
    });

    it("rejects credentials and query or fragment components", () => {
        // GIVEN URLs carrying credentials or component delimiters
        const cases = [
            ["https://user:pass@example.com/", "credentialsNotAllowed"],
            ["https://:@example.com/", "credentialsNotAllowed"],
            ["https://@example.com/", "credentialsNotAllowed"],
            ["https://example.com/?token=secret", "queryOrFragmentNotAllowed"],
            ["https://example.com/#fragment", "queryOrFragmentNotAllowed"],
            ["https://example.com/?", "queryOrFragmentNotAllowed"],
            ["https://example.com/#", "queryOrFragmentNotAllowed"]
        ] as const;

        // WHEN normalized THEN each is rejected with the expected reason
        for (const [raw, reason] of cases) {
            expect(normalizeRemoteUrl(raw)).toEqual({ ok: false, reason });
        }
    });
});
