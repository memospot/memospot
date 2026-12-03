import { afterEach, describe, expect, spyOn, test } from "bun:test";
import { RELEASE_REPOSITORY } from "../bin/download-memos";
import { getDefaultGithubHeaders, getLatestReleaseTag } from "../lib/github";

describe("getDefaultGithubHeaders", () => {
    const originalToken = process.env.GITHUB_TOKEN;

    afterEach(() => {
        if (originalToken) {
            process.env.GITHUB_TOKEN = originalToken;
        } else {
            delete process.env.GITHUB_TOKEN;
        }
    });

    test("omits Authorization header when GITHUB_TOKEN is not set", () => {
        delete process.env.GITHUB_TOKEN;

        const headers = getDefaultGithubHeaders();

        expect(headers).toMatchObject({
            "User-Agent": "Bun",
            "X-GitHub-Api-Version": "2022-11-28"
        });
        expect(headers.Authorization).toBeUndefined();
    });

    test("adds Authorization header when GITHUB_TOKEN is set", () => {
        process.env.GITHUB_TOKEN = "ghp_test";

        const headers = getDefaultGithubHeaders();

        expect(headers).toMatchObject({
            "User-Agent": "Bun",
            "X-GitHub-Api-Version": "2022-11-28",
            Authorization: "Bearer ghp_test"
        });
    });
});

test("getLatestReleaseTag returns the latest release tag", async () => {
    let tagName = "";
    const fetchSpy = spyOn(globalThis, "fetch").mockImplementation(
        async () =>
            new Response(JSON.stringify({ tag_name: tagName }), {
                status: 200,
                headers: { "Content-Type": "application/json" }
            })
    );

    try {
        // GIVEN Memos moved from SemVer (`v0.26.2`) to CalVer (`26.11.1`)
        // WHEN the latest release is fetched
        // THEN both old `v`-prefixed and new unprefixed tags are accepted
        for (const tag of ["v0.26.2", "26.11.1"]) {
            tagName = tag;
            await expect(getLatestReleaseTag(RELEASE_REPOSITORY)).resolves.toBe(tag);
        }
    } finally {
        fetchSpy.mockRestore();
    }
});
