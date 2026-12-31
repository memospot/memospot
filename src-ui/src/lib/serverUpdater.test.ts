import { describe, expect, it } from "bun:test";
import {
    bundledDrift,
    type CachedReleaseList,
    compareVersionTags,
    formatBytes,
    formatElapsed,
    isActivePhase,
    isPrereleaseTag,
    mergeSessionState,
    parseVersionTag,
    persistReleaseCache,
    progressPercent,
    readReleaseCache,
    relationFor,
    runningToBundledRelation
} from "./serverUpdater";
import type { SessionState } from "./types/gen/SessionState";

function session(revision: bigint, overrides: Partial<SessionState> = {}): SessionState {
    return {
        revision,
        operationId: 1n,
        phase: "downloading",
        kind: "install",
        receivedBytes: 0n,
        totalBytes: 0n,
        awaitingConfirmation: false,
        error: null,
        logLines: [],
        resultVersion: null,
        resultBackupId: null,
        ...overrides
    };
}

describe("mergeSessionState", () => {
    it("keeps the newer revision and never regresses", () => {
        // GIVEN a current session at revision 5
        const current = session(5n);

        // WHEN older and newer snapshots merge THEN the newer
        // revision wins and an older snapshot never regresses state
        expect(mergeSessionState(current, session(4n))).toBe(current);
        expect(mergeSessionState(current, session(6n)).revision).toBe(6n);
        expect(mergeSessionState(null, current)).toBe(current);
    });
});

describe("progressPercent", () => {
    it("computes a clamped percentage and null without a total", () => {
        // GIVEN sessions with and without a byte total
        // WHEN progress is computed THEN it clamps to 100 and is
        // null when no total is known
        expect(progressPercent(null)).toBeNull();
        expect(progressPercent(session(1n))).toBeNull();
        expect(progressPercent(session(1n, { receivedBytes: 50n, totalBytes: 200n }))).toBe(25);
        expect(progressPercent(session(1n, { receivedBytes: 300n, totalBytes: 200n }))).toBe(
            100
        );
    });
});

describe("formatBytes and formatElapsed", () => {
    it("renders binary units and minute:second elapsed", () => {
        // GIVEN byte counts and elapsed milliseconds
        // WHEN they are formatted THEN binary units and m:ss render
        expect(formatBytes(512)).toBe("512 B");
        expect(formatBytes(1536n)).toBe("1.5 KiB");
        expect(formatBytes(2 * 1024 * 1024)).toBe("2.0 MiB");
        expect(formatElapsed(0)).toBe("0:00");
        expect(formatElapsed(65_000)).toBe("1:05");
        expect(formatElapsed(600_000)).toBe("10:00");
    });
});

describe("parseVersionTag", () => {
    it("parses numeric cores with or without a leading v", () => {
        // GIVEN bare, v-prefixed, and prerelease-suffixed tags
        // WHEN parsed THEN the numeric core is extracted, and
        // non-version labels parse to null
        expect(parseVersionTag("26.11.3")).toEqual({ first: 26, second: 11, third: 3 });
        expect(parseVersionTag("v0.24.1")).toEqual({ first: 0, second: 24, third: 1 });
        expect(parseVersionTag("26.12.20-dev.3f0390d")).toEqual({
            first: 26,
            second: 12,
            third: 20
        });
        expect(parseVersionTag("nightly")).toBeNull();
        expect(parseVersionTag("26.11")).toBeNull();
    });
});

describe("phase helpers", () => {
    it("classifies active phases", () => {
        // GIVEN in-progress and terminal phases
        // WHEN classified THEN only in-progress phases are active
        expect(isActivePhase("downloading")).toBe(true);
        expect(isActivePhase("succeeded")).toBe(false);
        expect(isActivePhase(null)).toBe(false);
    });
});

describe("compareVersionTags and relationFor", () => {
    it("orders cores and prereleases semver-style", () => {
        // GIVEN core and prerelease version pairs
        // WHEN compared THEN release cores order numerically and a
        // release outranks its prereleases
        expect(compareVersionTags("26.11.3", "26.11.5")).toBe(-1);
        expect(compareVersionTags("26.12.0", "26.12.0-rc.1")).toBe(1);
        expect(compareVersionTags("26.12.0-rc.1", "26.12.0-rc.2")).toBe(-1);
        expect(compareVersionTags("nightly", "26.12.0")).toBeNull();
    });

    it("recomputes relations from the current version", () => {
        // GIVEN a candidate version against the current version
        // WHEN the relation is computed THEN older/newer/current
        // reflect the comparison, and unknowns have no relation
        expect(relationFor("26.11.5", "26.11.4")).toBe("older");
        expect(relationFor("26.11.3", "26.11.5")).toBe("newer");
        expect(relationFor("26.11.3", "v26.11.3")).toBe("current");
        expect(relationFor(null, "26.11.3")).toBeNull();
        expect(relationFor("nightly", "26.11.3")).toBeNull();
    });
});

describe("bundledDrift", () => {
    it("names the drift sentence for every origin and relation cell", () => {
        // GIVEN each binary origin crossed with each known relation
        // WHEN the drift kind is picked THEN override and explicit
        // cells name behind/ahead/equal, bundled-origin divergence
        // names the running-binary drift, and bundled-current has
        // no statement because nothing custom is running
        expect(
            bundledDrift({
                targetKind: "managed",
                binaryOrigin: "override",
                bundledRelation: "newer"
            })
        ).toBe("overrideBehind");
        expect(
            bundledDrift({
                targetKind: "managed",
                binaryOrigin: "override",
                bundledRelation: "older"
            })
        ).toBe("overrideAhead");
        expect(
            bundledDrift({
                targetKind: "managed",
                binaryOrigin: "override",
                bundledRelation: "current"
            })
        ).toBe("overrideEqual");
        expect(
            bundledDrift({
                targetKind: "managed",
                binaryOrigin: "explicit",
                bundledRelation: "newer"
            })
        ).toBe("explicitBehind");
        expect(
            bundledDrift({
                targetKind: "managed",
                binaryOrigin: "explicit",
                bundledRelation: "older"
            })
        ).toBe("explicitAhead");
        expect(
            bundledDrift({
                targetKind: "managed",
                binaryOrigin: "explicit",
                bundledRelation: "current"
            })
        ).toBe("explicitEqual");
        expect(
            bundledDrift({
                targetKind: "managed",
                binaryOrigin: "bundled",
                bundledRelation: "newer"
            })
        ).toBe("bundledRunningOlder");
        expect(
            bundledDrift({
                targetKind: "managed",
                binaryOrigin: "bundled",
                bundledRelation: "older"
            })
        ).toBe("bundledRunningNewer");
        expect(
            bundledDrift({
                targetKind: "managed",
                binaryOrigin: "bundled",
                bundledRelation: "current"
            })
        ).toBeNull();
    });

    it("claims no drift for remote targets or unknown relations", () => {
        // GIVEN a remote bound target, or an unknown relation from
        // a missing/unparsable version on either side
        // WHEN the drift kind is picked THEN no statement is made,
        // because there is no bound local version to compare
        expect(
            bundledDrift({
                targetKind: "remote",
                binaryOrigin: "override",
                bundledRelation: "newer"
            })
        ).toBeNull();
        expect(
            bundledDrift({
                targetKind: "managed",
                binaryOrigin: "override",
                bundledRelation: "unknown"
            })
        ).toBeNull();
        expect(
            bundledDrift({
                targetKind: "invalidBinary",
                binaryOrigin: "explicit",
                bundledRelation: "older"
            })
        ).toBeNull();
    });
});

describe("runningToBundledRelation", () => {
    it("names the running version relation to the bundle for every drift cell", () => {
        // GIVEN each binary origin crossed with the bundle-relative
        // bundledRelation (newer means the bundle is ahead)
        // WHEN mapped THEN behind cells read older, ahead cells
        // read newer, equal cells read equal, and no-drift cells
        // claim no relation
        expect(
            runningToBundledRelation({
                targetKind: "managed",
                binaryOrigin: "override",
                bundledRelation: "newer"
            })
        ).toBe("older");
        expect(
            runningToBundledRelation({
                targetKind: "managed",
                binaryOrigin: "override",
                bundledRelation: "older"
            })
        ).toBe("newer");
        expect(
            runningToBundledRelation({
                targetKind: "managed",
                binaryOrigin: "override",
                bundledRelation: "current"
            })
        ).toBe("equal");
        expect(
            runningToBundledRelation({
                targetKind: "managed",
                binaryOrigin: "explicit",
                bundledRelation: "newer"
            })
        ).toBe("older");
        expect(
            runningToBundledRelation({
                targetKind: "managed",
                binaryOrigin: "explicit",
                bundledRelation: "older"
            })
        ).toBe("newer");
        expect(
            runningToBundledRelation({
                targetKind: "managed",
                binaryOrigin: "explicit",
                bundledRelation: "current"
            })
        ).toBe("equal");
        expect(
            runningToBundledRelation({
                targetKind: "managed",
                binaryOrigin: "bundled",
                bundledRelation: "newer"
            })
        ).toBe("older");
        expect(
            runningToBundledRelation({
                targetKind: "managed",
                binaryOrigin: "bundled",
                bundledRelation: "older"
            })
        ).toBe("newer");
        expect(
            runningToBundledRelation({
                targetKind: "managed",
                binaryOrigin: "bundled",
                bundledRelation: "current"
            })
        ).toBeNull();
        expect(
            runningToBundledRelation({
                targetKind: "remote",
                binaryOrigin: "override",
                bundledRelation: "newer"
            })
        ).toBeNull();
        expect(
            runningToBundledRelation({
                targetKind: "managed",
                binaryOrigin: "override",
                bundledRelation: "unknown"
            })
        ).toBeNull();
    });
});

describe("readReleaseCache", () => {
    const entry = (expiresAt: number): CachedReleaseList => ({
        releases: [{ tag: "v1", publishedAt: null, prerelease: false, relation: "unknown" }],
        page: 1,
        exhausted: false,
        expiresAt
    });
    const memoryStorage = (initial: string | null) => {
        let value = initial;
        return {
            getItem: (_key: string) => value,
            setItem: (_key: string, next: string) => {
                value = next;
            }
        };
    };

    it("keeps fresh entries and drops expired or malformed ones", () => {
        // GIVEN stored entries expiring after and before the
        // injected now, plus a malformed entry
        // WHEN read THEN only the fresh valid entry survives, so
        // an expired listing is refetched instead of served stale
        const storage = memoryStorage(
            JSON.stringify({ fresh: entry(2000), stale: entry(500), broken: { page: "1" } })
        );
        const cache = readReleaseCache(storage, 1000);
        expect([...cache.entries()]).toEqual([["fresh", entry(2000)]]);
    });

    it("returns an empty cache for missing or unparsable storage", () => {
        // GIVEN absent or corrupt stored value
        // WHEN read THEN an empty cache rather than a throw, so
        // the screen falls back to a fresh listing
        expect([...readReleaseCache(memoryStorage(null), 1000).entries()]).toEqual([]);
        expect([...readReleaseCache(memoryStorage("not json"), 1000).entries()]).toEqual([]);
    });

    it("round-trips through persistReleaseCache", () => {
        // GIVEN a cache entry WHEN persisted and read back
        // THEN the same entry returns, so a reopened window
        // reuses it inside the TTL
        const storage = memoryStorage(null);
        persistReleaseCache(storage, new Map([["owner/repo", entry(2000)]]));
        expect([...readReleaseCache(storage, 1000).entries()]).toEqual([
            ["owner/repo", entry(2000)]
        ]);
    });
});

describe("isPrereleaseTag", () => {
    it("flags prerelease suffixes but not build metadata or releases", () => {
        // GIVEN dev/rc tags, build-metadata tags, plain releases,
        // and an unparsable label
        // WHEN classified THEN only the prerelease suffixes flag,
        // so adopt asks the prerelease confirmation exactly for
        // bundled prerelease tags
        expect(isPrereleaseTag("26.12.20-dev.3f0390d")).toBe(true);
        expect(isPrereleaseTag("26.12.0-rc.1")).toBe(true);
        expect(isPrereleaseTag("v0.32.0-beta.1")).toBe(true);
        expect(isPrereleaseTag("26.12.0")).toBe(false);
        expect(isPrereleaseTag("26.12.0+meta")).toBe(false);
        expect(isPrereleaseTag("nightly")).toBe(false);
    });
});
