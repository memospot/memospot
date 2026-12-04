import { describe, expect, test } from "bun:test";
import {
    replaceCargoVersion,
    replacePackageVersion,
    validateVersion
} from "../bin/apply-nightly-version";
import {
    bumpPatchVersion,
    compareVersions,
    formatCommitDate,
    isReusableArtifact,
    makeArtifactName,
    parseCargoVersion,
    parseNextPageUrl,
    parseNumericVersion,
    resolveNightlyBase,
    resolveNightlyVersion,
    sanitizeMemosVersion,
    selectMissingTargets
} from "../bin/resolve-nightly";

describe("numeric versions", () => {
    test("parses only numeric triples", () => {
        // GIVEN numeric and non-numeric version strings
        // WHEN they are parsed
        // THEN only the numeric triple is accepted
        expect(parseNumericVersion("1.2.3")).toEqual([1, 2, 3]);
        expect(parseNumericVersion("v1.2.3")).toBeNull();
        expect(parseNumericVersion("1.2.3-nightly.1")).toBeNull();
    });

    test("compares versions numerically", () => {
        // GIVEN versions that differ in a numeric component
        // WHEN they are compared
        // THEN the ordering is numeric rather than lexical
        expect(compareVersions("1.10.0", "1.9.9")).toBeGreaterThan(0);
        expect(compareVersions("1.2.3", "1.2.3")).toBe(0);
        expect(compareVersions("0.0.1", "0.1.0")).toBeLessThan(0);
    });

    test("compares prerelease versions against their numeric core", () => {
        // GIVEN versions with equal cores but a prerelease suffix
        // WHEN they are compared
        // THEN the suffix follows the previous sort -V ordering
        expect(compareVersions("1.0.6", "1.0.6-beta.1")).toBeLessThan(0);
        expect(compareVersions("1.1.0-beta.1", "1.0.6")).toBeGreaterThan(0);
    });

    test("bumps the numeric core of a prerelease version", () => {
        // GIVEN a prerelease Cargo version
        // WHEN the patch is bumped
        // THEN the numeric core advances without the suffix
        expect(bumpPatchVersion("1.1.0-beta.1")).toBe("1.1.1");
    });

    test("does not throw for values without a numeric core", () => {
        // GIVEN a value that is not a version
        // WHEN it is compared
        // THEN comparison falls back instead of throwing
        expect(() => compareVersions("not-a-version", "1.2.3")).not.toThrow();
        expect(() => bumpPatchVersion("1.2")).toThrow();
    });
});

describe("nightly version resolution", () => {
    test("bumps the patch above the latest stable release", () => {
        // GIVEN a stable release behind Cargo.toml
        // WHEN the nightly base is resolved
        const { base, usedFallback } = resolveNightlyBase("1.0.5", "v1.2.3");

        // THEN the patch bumps past the stable tag
        expect(base).toBe("1.2.4");
        expect(usedFallback).toBe(false);
    });

    test("keeps a Cargo version ahead of the latest release", () => {
        // GIVEN Cargo.toml already ahead of the latest release
        // WHEN the nightly base is resolved
        const { base } = resolveNightlyBase("2.0.0", "v1.2.3");

        // THEN the Cargo version wins
        expect(base).toBe("2.0.0");
    });

    test("tolerates a prerelease Cargo version", () => {
        // GIVEN a prerelease Cargo version during release prep
        // WHEN the nightly base is resolved against a numeric stable tag
        const { base } = resolveNightlyBase("1.1.0-beta.1", "v1.0.6");

        // THEN the higher prerelease core wins instead of throwing
        expect(base).toBe("1.1.0-beta.1");
    });

    test("bumps the numeric core when falling back from a prerelease Cargo version", () => {
        // GIVEN an unusable stable release and a prerelease Cargo version
        // WHEN the nightly base is resolved
        const { base, usedFallback } = resolveNightlyBase("1.1.0-beta.1", null);

        // THEN the numeric core is bumped above the tracked version
        expect(base).toBe("1.1.1");
        expect(usedFallback).toBe(true);
    });

    test("falls back to Cargo.toml when no usable stable release exists", () => {
        // GIVEN missing or unusable stable release tags
        for (const tag of [null, "not-a-version"]) {
            // WHEN the nightly base is resolved
            const { base, usedFallback } = resolveNightlyBase("1.0.5", tag);

            // THEN the patch bumps above Cargo.toml and the fallback is flagged
            expect(base).toBe("1.0.6");
            expect(usedFallback).toBe(true);
        }
    });

    test("composes the nightly version from base, date, and run number", () => {
        // GIVEN resolved inputs
        // WHEN the nightly version is composed
        const { version, usedFallback } = resolveNightlyVersion({
            cargoVersion: "1.0.5",
            latestReleaseTag: "1.0.5",
            commitDate: "20261203",
            runNumber: "7"
        });

        // THEN the format matches the workflow artifact contract
        expect(version).toBe("1.0.6-nightly.20261203.7");
        expect(usedFallback).toBe(false);
    });

    test("formats commit timestamps in UTC", () => {
        // GIVEN known epoch timestamps
        // WHEN they are formatted
        // THEN the date is UTC in YYYYMMDD form
        expect(formatCommitDate(0)).toBe("19700101");
        expect(formatCommitDate(Date.UTC(2026, 11, 3) / 1000)).toBe("20261203");
    });
});

describe("build matrix selection", () => {
    const shortSha = "abc1234";
    const memosVersion = "26.11.1";
    const targets = [
        {
            runner: "ubuntu-22.04",
            rust_target: "x86_64-unknown-linux-gnu",
            bundles: "deb,appimage"
        },
        { runner: "windows-2022", rust_target: "x86_64-pc-windows-msvc", bundles: "nsis" }
    ];

    test("names artifacts from target, commit, and Memos version", () => {
        // GIVEN target, commit, and Memos inputs
        // WHEN the artifact name is built
        // THEN all components are joined in the expected order
        expect(makeArtifactName("x86_64-unknown-linux-gnu", shortSha, memosVersion)).toBe(
            "memospot-x86_64-unknown-linux-gnu-abc1234-memos-26.11.1"
        );
    });

    test("sanitizes Memos version characters for artifact names", () => {
        // GIVEN a Memos tag with characters outside the artifact-name charset
        // WHEN it is sanitized
        // THEN disallowed characters become hyphens
        expect(sanitizeMemosVersion("v26.11.1+build/42")).toBe("v26.11.1-build-42");
    });

    test("reuses only unexpired artifacts from the same commit and branch", () => {
        // GIVEN an artifact from a commit and branch
        const artifact = {
            name: "artifact",
            expired: false,
            head_sha: "deadbeef",
            head_branch: "main"
        };

        // WHEN provenance is checked
        // THEN only the exact commit and branch match is reusable
        expect(isReusableArtifact(artifact, "deadbeef", "main")).toBe(true);
        expect(isReusableArtifact({ ...artifact, expired: true }, "deadbeef", "main")).toBe(
            false
        );
        expect(isReusableArtifact(artifact, "other", "main")).toBe(false);
        expect(isReusableArtifact(artifact, "deadbeef", "other")).toBe(false);
    });

    test("selects only targets without a reusable artifact", () => {
        // GIVEN one target already produced a reusable artifact
        const reusableArtifactNames = new Set([
            makeArtifactName("x86_64-unknown-linux-gnu", shortSha, memosVersion)
        ]);

        // WHEN the missing matrix is selected
        const matrix = selectMissingTargets({
            targets,
            shortSha,
            memosVersion,
            reusableArtifactNames
        });

        // THEN the remaining target keeps its bundle selection
        expect(matrix).toEqual([
            {
                runner: "windows-2022",
                rust_target: "x86_64-pc-windows-msvc",
                bundles: "nsis",
                artifact: "memospot-x86_64-pc-windows-msvc-abc1234-memos-26.11.1"
            }
        ]);
    });

    test("follows the next page link", () => {
        // GIVEN a GitHub Link header with next and last pages
        const link =
            '<https://api.github.com/repositories/1/actions/artifacts?page=2>; rel="next", ' +
            '<https://api.github.com/repositories/1/actions/artifacts?page=5>; rel="last"';

        // WHEN the next page is parsed
        // THEN the next URL is returned
        expect(parseNextPageUrl(link)).toBe(
            "https://api.github.com/repositories/1/actions/artifacts?page=2"
        );
        expect(parseNextPageUrl(null)).toBeNull();
    });
});

describe("nightly version application", () => {
    test("parses a Cargo version line with trailing content", () => {
        // GIVEN a Cargo manifest with a trailing comment
        // WHEN the workspace version is parsed
        // THEN the quoted version is returned
        expect(parseCargoVersion('[workspace.package]\nversion = "1.0.5" # tracked\n')).toBe(
            "1.0.5"
        );
    });

    test("replaces exactly one Cargo version line", () => {
        // GIVEN a Cargo manifest with one top-level version line
        const text = '[workspace.package]\nversion = "1.0.5"\n';

        // WHEN the version is replaced
        const result = replaceCargoVersion(text, "1.0.6-nightly.20261203.1");

        // THEN only the top-level version changes
        expect(result).toBe('[workspace.package]\nversion = "1.0.6-nightly.20261203.1"\n');
    });

    test("preserves trailing content on the Cargo version line", () => {
        // GIVEN a version line with an inline comment
        const text = 'version = "1.0.5" # tracked\n';

        // WHEN the version is replaced
        const result = replaceCargoVersion(text, "1.0.6-nightly.20261203.1");

        // THEN the comment is preserved
        expect(result).toBe('version = "1.0.6-nightly.20261203.1" # tracked\n');
    });

    test("rejects Cargo manifests without a single version line", () => {
        // GIVEN manifests with zero or multiple top-level version lines
        // WHEN the version is replaced
        // THEN the operation fails fast
        expect(() => replaceCargoVersion("[workspace]\n", "1.0.6")).toThrow();
        expect(() =>
            replaceCargoVersion('version = "1.0.0"\nversion = "2.0.0"\n', "1.0.6")
        ).toThrow();
    });

    test("replaces the package.json version", () => {
        // GIVEN a package manifest
        const text = '{\n  "name": "memospot",\n  "version": "1.0.5"\n}\n';

        // WHEN the version is replaced
        const result = replacePackageVersion(text, "1.0.6-nightly.20261203.1");

        // THEN the document is valid JSON with the new version
        expect(JSON.parse(result)).toEqual({
            name: "memospot",
            version: "1.0.6-nightly.20261203.1"
        });
        expect(result.endsWith("\n")).toBe(true);
    });

    test("validates nightly versions", () => {
        // GIVEN valid and malformed nightly versions
        // WHEN they are validated
        // THEN only the safe version is accepted
        expect(validateVersion("1.0.6-nightly.20261203.1")).toBe("1.0.6-nightly.20261203.1");
        expect(() => validateVersion("")).toThrow();
        expect(() => validateVersion("1.0.6 bad")).toThrow();
        expect(() => validateVersion('1.0.6"')).toThrow();
    });
});
