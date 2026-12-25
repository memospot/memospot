import { describe, expect, test } from "bun:test";
import {
    getDownloadFilesGlob,
    getRequestedTag,
    getTagAlternatives,
    SUPPORTED_BUILDS
} from "../bin/download-memos";

describe("match assets according to environment", async () => {
    const argv = ["bun", "download-memos.ts"];

    test("dev machine", () => {
        // GIVEN a darwin/arm64 host WHEN files are matched
        // THEN only the darwin arm64 asset is selected
        expect(getDownloadFilesGlob(argv, { platform: "darwin", arch: "arm64" }, {})).toEqual([
            "memos-*-darwin-arm64.tar.gz"
        ]);

        // GIVEN a linux/x64 host WHEN files are matched
        // THEN only the linux x86_64 asset is selected
        expect(getDownloadFilesGlob(argv, { platform: "linux", arch: "x64" }, {})).toEqual([
            "memos-*-linux-x86_64.tar.gz"
        ]);

        // GIVEN a win32/x64 host WHEN files are matched THEN
        // win32 translates to the windows x86_64 asset
        expect(getDownloadFilesGlob(argv, { platform: "win32", arch: "x64" }, {})).toEqual([
            "memos-*-windows-x86_64.zip"
        ]);
    });

    test("CI=true", () => {
        const ciEnv = { CI: "true" };

        // GIVEN a linux/x64 CI host WHEN files are matched THEN
        // the host build and its predefined windows cross target
        // are selected, sorted
        expect(getDownloadFilesGlob(argv, { platform: "linux", arch: "x64" }, ciEnv)).toEqual([
            "memos-*-linux-x86_64.tar.gz",
            "memos-*-windows-x86_64.zip"
        ]);

        // GIVEN a darwin/arm64 CI host WHEN files are matched
        // THEN its predefined x86_64 cross target is included
        expect(
            getDownloadFilesGlob(argv, { platform: "darwin", arch: "arm64" }, ciEnv)
        ).toEqual(["memos-*-darwin-arm64.tar.gz", "memos-*-darwin-x86_64.tar.gz"]);

        // GIVEN a linux/arm64 CI host with no predefined cross
        // targets WHEN files are matched THEN only the host
        // build is selected
        expect(getDownloadFilesGlob(argv, { platform: "linux", arch: "arm64" }, ciEnv)).toEqual(
            ["memos-*-linux-arm64.tar.gz"]
        );
    });

    test("RUST_TARGET env, single target", () => {
        // GIVEN one explicit Rust target WHEN files are matched
        // THEN only that target's asset is selected
        expect(
            getDownloadFilesGlob(
                argv,
                { platform: "linux", arch: "x64" },
                {
                    RUST_TARGET: "x86_64-unknown-linux-gnu"
                }
            )
        ).toEqual(["memos-*-linux-x86_64.tar.gz"]);
    });
    test("RUST_TARGET env, multiple targets", () => {
        // GIVEN two explicit Rust targets WHEN files are matched
        // THEN both assets are selected, sorted
        expect(
            getDownloadFilesGlob(
                argv,
                { platform: "linux", arch: "x64" },
                {
                    RUST_TARGET: "x86_64-unknown-linux-gnu,aarch64-apple-darwin"
                }
            )
        ).toEqual(["memos-*-darwin-arm64.tar.gz", "memos-*-linux-x86_64.tar.gz"]);
    });

    test("--tag does not affect glob", () => {
        // GIVEN the same injected host and environment for both calls
        // WHEN the file glob is read with and without `--tag`
        const host = { platform: "linux", arch: "x64" };
        const base = getDownloadFilesGlob(["bun", "download-memos.ts"], host, {});
        const withTag = getDownloadFilesGlob(
            ["bun", "download-memos.ts", "--tag=26.11.1"],
            host,
            {}
        );

        // THEN the tag is tolerated and ignored for asset matching
        expect(withTag).toEqual(base);
    });

    test("--all with --tag returns all builds", () => {
        // GIVEN `--all` combined with `--tag`
        // WHEN the file glob is read
        const downloadFilesGlob = getDownloadFilesGlob(
            ["bun", "download-memos.ts", "--all", "--tag=26.11.1"],
            { platform: "linux", arch: "x64" },
            {}
        );

        // THEN all supported builds are matched without a parse error
        expect(downloadFilesGlob).toHaveLength(SUPPORTED_BUILDS.length);
        expect(downloadFilesGlob).toContain("memos-*-linux-x86_64.tar.gz");
        expect(downloadFilesGlob).toContain("memos-*-windows-arm64.zip");
    });
});

describe("test getRequestedTag", async () => {
    test("env prefixed", () => {
        // GIVEN a `v`-prefixed SemVer version in the environment
        // WHEN the requested tag is read
        const tag = getRequestedTag(["download-memos.ts"], "v1.2.3");

        // THEN the tag is preserved as-is for old SemVer releases
        expect(tag).toBe("v1.2.3");
    });

    test("env CalVer no prefix", () => {
        // GIVEN a bare CalVer version in the environment
        // WHEN the requested tag is read
        const tag = getRequestedTag(["download-memos.ts"], "26.11.1");

        // THEN the tag is preserved as-is for new CalVer releases
        expect(tag).toBe("26.11.1");
    });

    test("env undefined", () => {
        // GIVEN no version in the environment and no CLI flag
        // WHEN the requested tag is read
        const tag = getRequestedTag(["download-memos.ts"], undefined);

        // THEN no tag is requested
        expect(tag).toBe(null);
    });

    test("argv no prefix", () => {
        // GIVEN a bare SemVer tag on the command line
        // WHEN the requested tag is read
        const tag = getRequestedTag(["download-memos.ts", "--tag=1.2.3"], undefined);

        // THEN the tag is preserved as-is
        expect(tag).toBe("1.2.3");
    });

    test("argv takes precedence over env", () => {
        // GIVEN both CLI and environment versions
        // WHEN the requested tag is read
        const tag = getRequestedTag(["download-memos.ts", "--tag=26.11.1"], "v0.26.2");

        // THEN the CLI flag wins
        expect(tag).toBe("26.11.1");
    });

    test("argv tolerates --all alongside --tag", () => {
        // GIVEN `--tag` combined with the documented `--all` flag
        // WHEN the requested tag is read
        const tag = getRequestedTag(["download-memos.ts", "--all", "--tag=26.11.1"], undefined);

        // THEN the tag is returned instead of throwing on the sibling flag
        expect(tag).toBe("26.11.1");
    });

    test("argv tolerates --rust-target and --cross-compile", () => {
        // GIVEN `--tag` combined with other script flags
        // WHEN the requested tag is read
        const tag = getRequestedTag(
            [
                "download-memos.ts",
                "--rust-target=x86_64-unknown-linux-gnu",
                "--cross-compile",
                "--tag=v0.26.2"
            ],
            undefined
        );

        // THEN the tag is returned instead of throwing on sibling flags
        expect(tag).toBe("v0.26.2");
    });

    test("argv with only sibling flags returns null", () => {
        // GIVEN only sibling flags and no tag
        // WHEN the requested tag is read
        const tag = getRequestedTag(["download-memos.ts", "--all"], undefined);

        // THEN no tag is requested instead of throwing
        expect(tag).toBe(null);
    });

    test("argv bare --tag throws", () => {
        // GIVEN `--tag` without a value
        // WHEN the requested tag is read
        // THEN parsing fails fast instead of silently falling back to latest
        expect(() => getRequestedTag(["download-memos.ts", "--tag"], undefined)).toThrow();
    });

    test("argv unknown flag throws", () => {
        // GIVEN a misspelled flag
        // WHEN the requested tag is read
        // THEN parsing fails fast instead of silently falling back to latest
        expect(() =>
            getRequestedTag(["download-memos.ts", "--tagg=26.11.1"], undefined)
        ).toThrow();
    });

    test("argv invalid tag value throws", () => {
        // GIVEN explicitly malformed `--tag` values
        // WHEN the requested tag is read
        // THEN a descriptive error names the bad value instead of using latest
        expect(() => getRequestedTag(["download-memos.ts", "--tag=foo"], undefined)).toThrow(
            /Invalid tag "foo"/
        );
        expect(() => getRequestedTag(["download-memos.ts", "--tag=v0.26"], undefined)).toThrow(
            /Invalid tag "v0.26"/
        );
    });

    test("argv latest resolves to latest", () => {
        // GIVEN an explicit `latest` alias via flag or environment,
        // or the CI `NOT_SET`/empty placeholder
        // WHEN the requested tag is read
        // THEN null signals the latest release without an error
        expect(getRequestedTag(["download-memos.ts", "--tag=latest"], undefined)).toBe(null);
        expect(getRequestedTag(["download-memos.ts"], "NOT_SET")).toBe(null);
        expect(getRequestedTag(["download-memos.ts", "--tag="], undefined)).toBe(null);
    });

    test("env invalid throws", () => {
        // GIVEN a malformed `MEMOS_VERSION` and no CLI flag
        // WHEN the requested tag is read
        // THEN a descriptive error names the bad value
        expect(() => getRequestedTag(["download-memos.ts"], "foo")).toThrow(
            /Invalid tag "foo"/
        );
    });
});

describe("test getTagAlternatives", async () => {
    test("SemVer with prefix tries bare alternative", () => {
        // GIVEN an old SemVer tag with `v` prefix
        // WHEN alternatives are listed
        // THEN the bare form is tried second for compatibility
        expect(getTagAlternatives("v0.26.2")).toEqual(["v0.26.2", "0.26.2"]);
    });

    test("SemVer bare tries prefixed alternative", () => {
        // GIVEN an old SemVer tag without prefix
        // WHEN alternatives are listed
        // THEN the `v`-prefixed form is tried second
        expect(getTagAlternatives("0.26.2")).toEqual(["0.26.2", "v0.26.2"]);
    });
});
