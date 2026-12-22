import { describe, expect, it } from "bun:test";
import {
    compareVersionTags,
    formatBytes,
    formatElapsed,
    isActivePhase,
    isMajorMinorJump,
    mergeSessionState,
    parseVersionTag,
    progressPercent,
    relationFor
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
        const current = session(5n);
        expect(mergeSessionState(current, session(4n))).toBe(current);
        expect(mergeSessionState(current, session(6n)).revision).toBe(6n);
        expect(mergeSessionState(null, current)).toBe(current);
    });
});

describe("progressPercent", () => {
    it("computes a clamped percentage and null without a total", () => {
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
        expect(formatBytes(512)).toBe("512 B");
        expect(formatBytes(1536n)).toBe("1.5 KiB");
        expect(formatBytes(2 * 1024 * 1024)).toBe("2.0 MiB");
        expect(formatElapsed(0)).toBe("0:00");
        expect(formatElapsed(65_000)).toBe("1:05");
        expect(formatElapsed(600_000)).toBe("10:00");
    });
});

describe("parseVersionTag and isMajorMinorJump", () => {
    it("parses numeric cores with or without a leading v", () => {
        expect(parseVersionTag("26.11.3")).toEqual({ major: 26, minor: 11, patch: 3 });
        expect(parseVersionTag("v0.24.1")).toEqual({ major: 0, minor: 24, patch: 1 });
        expect(parseVersionTag("26.12.20-dev.3f0390d")).toEqual({
            major: 26,
            minor: 12,
            patch: 20
        });
        expect(parseVersionTag("nightly")).toBeNull();
        expect(parseVersionTag("26.11")).toBeNull();
    });

    it("flags only major/minor crossings", () => {
        expect(isMajorMinorJump("26.11.3", "26.12.0")).toBe(true);
        expect(isMajorMinorJump("v0.24.1", "0.25.0")).toBe(true);
        expect(isMajorMinorJump("26.11.3", "26.11.9")).toBe(false);
        expect(isMajorMinorJump("nightly", "26.12.0")).toBe(false);
    });
});

describe("phase helpers", () => {
    it("classifies active phases", () => {
        expect(isActivePhase("downloading")).toBe(true);
        expect(isActivePhase("healthChecking")).toBe(true);
        expect(isActivePhase("succeeded")).toBe(false);
        expect(isActivePhase("idle")).toBe(false);
        expect(isActivePhase(null)).toBe(false);
    });
});

describe("compareVersionTags and relationFor", () => {
    it("orders cores and prereleases semver-style", () => {
        expect(compareVersionTags("26.11.3", "26.11.5")).toBe(-1);
        expect(compareVersionTags("v26.11.3", "26.11.3")).toBe(0);
        expect(compareVersionTags("26.12.0", "26.12.0-rc.1")).toBe(1);
        expect(compareVersionTags("26.12.0-rc.1", "26.12.0-rc.2")).toBe(-1);
        expect(compareVersionTags("nightly", "26.12.0")).toBeNull();
    });

    it("recomputes relations from the current version", () => {
        expect(relationFor("26.11.5", "26.11.4")).toBe("older");
        expect(relationFor("26.11.3", "26.11.5")).toBe("newer");
        expect(relationFor("26.11.3", "v26.11.3")).toBe("current");
        expect(relationFor(null, "26.11.3")).toBeNull();
        expect(relationFor("nightly", "26.11.3")).toBeNull();
    });
});
