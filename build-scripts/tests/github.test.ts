import { describe, expect, spyOn, test } from "bun:test";
import { RELEASE_REPOSITORY } from "../bin/download-memos";
import { getDefaultGithubHeaders, getLatestReleaseTag } from "../lib/github";

describe("getDefaultGithubHeaders", () => {
    test("omits Authorization header when GITHUB_TOKEN is not set", () => {
        // GIVEN an empty token, as when GITHUB_TOKEN is unset
        // WHEN default headers are built
        const headers = getDefaultGithubHeaders("");

        // THEN requests carry no Authorization header at all, rather
        // than a bogus credential derived from a missing token
        expect(headers.Authorization).toBeUndefined();
    });

    test("adds Authorization header when GITHUB_TOKEN is set", () => {
        // GIVEN a GitHub token is supplied
        // WHEN default headers are built
        const headers = getDefaultGithubHeaders("ghp_test");

        // THEN the Authorization header carries it as a bearer token
        expect(headers.Authorization).toBe("Bearer ghp_test");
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
