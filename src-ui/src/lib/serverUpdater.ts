import type { CurrentServerInfo } from "./types/gen/CurrentServerInfo";
import type { OperationPhase } from "./types/gen/OperationPhase";
import type { ReleaseListEntry } from "./types/gen/ReleaseListEntry";
import type { SessionState } from "./types/gen/SessionState";

const TERMINAL_PHASES: ReadonlySet<OperationPhase> = new Set([
    "idle",
    "succeeded",
    "rolledBack",
    "failed",
    "cancelled",
    "critical"
]);

export function isActivePhase(phase: OperationPhase | null | undefined): boolean {
    return phase !== null && phase !== undefined && !TERMINAL_PHASES.has(phase);
}

/**
 * Merge an incoming session snapshot into the current one.
 * Revisions increase on every backend mutation, so a stale poll
 * can never regress past a newer event (or vice versa).
 */
export function mergeSessionState(
    current: SessionState | null,
    incoming: SessionState
): SessionState {
    if (current === null) {
        return incoming;
    }
    return Number(incoming.revision) >= Number(current.revision) ? incoming : current;
}

/** Determinate progress in percent, or null when no total is known yet. */
export function progressPercent(state: SessionState | null): number | null {
    if (state === null) {
        return null;
    }
    const total = Number(state.totalBytes);
    if (!(total > 0)) {
        return null;
    }
    const received = Number(state.receivedBytes);
    return Math.min(100, Math.max(0, (received / total) * 100));
}

export function formatBytes(value: number | bigint): string {
    let bytes = Number(value);
    if (!Number.isFinite(bytes) || bytes < 0) {
        return "0 B";
    }
    const units = ["B", "KiB", "MiB", "GiB"];
    let unit = 0;
    while (bytes >= 1024 && unit < units.length - 1) {
        bytes /= 1024;
        unit += 1;
    }
    const rendered = unit === 0 ? String(Math.round(bytes)) : bytes.toFixed(1);
    return `${rendered} ${units[unit]}`;
}

export function formatElapsed(milliseconds: number): string {
    const totalSeconds = Math.max(0, Math.floor(milliseconds / 1000));
    const minutes = Math.floor(totalSeconds / 60);
    const seconds = totalSeconds % 60;
    return `${minutes}:${String(seconds).padStart(2, "0")}`;
}

/**
 * The three numeric components of a release tag, in order. The
 * names carry no versioning scheme: old SemVer tags and CalVer
 * tags both order by these components, latest first.
 */
export type ParsedVersionTag = {
    first: number;
    second: number;
    third: number;
};

/** Parse the numeric core of a release tag (`v0.24.1`, `26.12.20-dev.x`). */
export function parseVersionTag(tag: string): ParsedVersionTag | null {
    const trimmed = tag.trim().replace(/^v(?=\d)/, "");
    const core = trimmed.split(/[-+]/)[0];
    const parts = core.split(".");
    if (parts.length !== 3) {
        return null;
    }
    const numbers = parts.map((part) => (/^\d+$/.test(part) ? Number(part) : Number.NaN));
    if (numbers.some((part) => Number.isNaN(part))) {
        return null;
    }
    const [first, second, third] = numbers as [number, number, number];
    return { first, second, third };
}

/** Funnel phases in display order, for the progress stepper. */
export const PHASE_ORDER: readonly OperationPhase[] = [
    "downloading",
    "awaitingConfirmation",
    "extracting",
    "stopping",
    "backingUp",
    "swapping",
    "starting",
    "healthChecking",
    "rollingBack",
    "recovering"
];

/** Semver-ish tag comparison: -1/0/1, or null when either side is unparseable. */
export function compareVersionTags(a: string, b: string): number | null {
    const left = parseVersionTag(a);
    const right = parseVersionTag(b);
    if (left === null || right === null) {
        return null;
    }
    for (const key of ["first", "second", "third"] as const) {
        if (left[key] !== right[key]) {
            return left[key] < right[key] ? -1 : 1;
        }
    }
    const pre = (tag: string): string[] => {
        const core =
            tag
                .trim()
                .replace(/^v(?=\d)/, "")
                .split("+")[0] ?? "";
        const dash = core.indexOf("-");
        return dash === -1 ? [] : core.slice(dash + 1).split(".");
    };
    const leftPre = pre(a);
    const rightPre = pre(b);
    if (leftPre.length === 0 && rightPre.length === 0) return 0;
    if (leftPre.length === 0) return 1;
    if (rightPre.length === 0) return -1;
    const length = Math.min(leftPre.length, rightPre.length);
    for (let index = 0; index < length; index += 1) {
        const x = leftPre[index] ?? "";
        const y = rightPre[index] ?? "";
        if (x === y) continue;
        const xNumeric = /^\d+$/.test(x);
        const yNumeric = /^\d+$/.test(y);
        if (xNumeric && yNumeric) {
            return Number(x) < Number(y) ? -1 : 1;
        }
        if (xNumeric !== yNumeric) {
            return xNumeric ? -1 : 1;
        }
        return x < y ? -1 : 1;
    }
    if (leftPre.length === rightPre.length) return 0;
    return leftPre.length < rightPre.length ? -1 : 1;
}

/**
 * Whether a tag carries a semver prerelease suffix (`26.12.20-dev.3f0390d`).
 * Build metadata (`+meta`) is not a prerelease. Unparsable tags are not
 * prereleases here: adopt already refuses unknown versions outright.
 */
export function isPrereleaseTag(tag: string): boolean {
    if (parseVersionTag(tag) === null) {
        return false;
    }
    const core =
        tag
            .trim()
            .replace(/^v(?=\d)/, "")
            .split("+")[0] ?? "";
    const dash = core.indexOf("-");
    return dash !== -1 && core.slice(dash + 1).length > 0;
}

/**
 * The drift statement kind for the current-server card, or null
 * when no truthful statement exists. The backend gates the
 * relation itself (managed bound target, both versions known);
 * this mapping only picks the sentence for the resolved cell.
 * Bundled-origin drift is reachable when the bundled search
 * resolved a system binary instead of the shipped sidecar.
 */
export type BundledDrift =
    | "overrideBehind"
    | "overrideAhead"
    | "overrideEqual"
    | "explicitBehind"
    | "explicitAhead"
    | "explicitEqual"
    | "bundledRunningOlder"
    | "bundledRunningNewer";

export function bundledDrift(
    info: Pick<CurrentServerInfo, "targetKind" | "binaryOrigin" | "bundledRelation">
): BundledDrift | null {
    if (info.targetKind !== "managed" || info.bundledRelation === "unknown") {
        return null;
    }
    switch (info.binaryOrigin) {
        case "override":
            return info.bundledRelation === "newer"
                ? "overrideBehind"
                : info.bundledRelation === "older"
                  ? "overrideAhead"
                  : "overrideEqual";
        case "explicit":
            return info.bundledRelation === "newer"
                ? "explicitBehind"
                : info.bundledRelation === "older"
                  ? "explicitAhead"
                  : "explicitEqual";
        case "bundled":
            return info.bundledRelation === "newer"
                ? "bundledRunningOlder"
                : info.bundledRelation === "older"
                  ? "bundledRunningNewer"
                  : null;
    }
}

/**
 * The running version's relation to the bundled version, for
 * compact status fragments. The backend `bundledRelation`
 * describes the bundled candidate against the running version,
 * so behind/ahead cells invert here: a bundled candidate that
 * is newer means the running version is older than the bundle.
 */
export type RunningToBundledRelation = "older" | "newer" | "equal";

export function runningToBundledRelation(
    info: Pick<CurrentServerInfo, "targetKind" | "binaryOrigin" | "bundledRelation">
): RunningToBundledRelation | null {
    switch (bundledDrift(info)) {
        case "overrideBehind":
        case "explicitBehind":
        case "bundledRunningOlder":
            return "older";
        case "overrideAhead":
        case "explicitAhead":
        case "bundledRunningNewer":
            return "newer";
        case "overrideEqual":
        case "explicitEqual":
            return "equal";
        default:
            return null;
    }
}

/**
 * Per-source release-listing cache persisted in webview storage
 * with a five-minute TTL, so listing requests repeat at most
 * once per source per TTL window.
 */
export const RELEASE_CACHE_TTL_MS = 5 * 60 * 1000;

const RELEASE_CACHE_STORAGE_KEY = "memospot-server-updater-releases-v1";

export interface CachedReleaseList {
    releases: ReleaseListEntry[];
    page: number;
    exhausted: boolean;
    expiresAt: number;
}

export interface ReleaseCacheStorage {
    getItem(key: string): string | null;
    setItem(key: string, value: string): void;
}

function isCachedReleaseList(value: unknown): value is CachedReleaseList {
    if (typeof value !== "object" || value === null) return false;
    const entry = value as Partial<CachedReleaseList>;
    return (
        Array.isArray(entry.releases) &&
        typeof entry.page === "number" &&
        typeof entry.exhausted === "boolean" &&
        typeof entry.expiresAt === "number"
    );
}

export function readReleaseCache(
    storage: ReleaseCacheStorage,
    now: number
): Map<string, CachedReleaseList> {
    const cache = new Map<string, CachedReleaseList>();
    try {
        const raw = storage.getItem(RELEASE_CACHE_STORAGE_KEY);
        if (raw === null) return cache;
        const parsed: unknown = JSON.parse(raw);
        if (typeof parsed !== "object" || parsed === null) return cache;
        for (const [source, entry] of Object.entries(parsed)) {
            if (!isCachedReleaseList(entry) || entry.expiresAt <= now) continue;
            cache.set(source, entry);
        }
    } catch (err) {
        console.warn("Failed to read the server-updater release cache:", err);
        return new Map();
    }
    return cache;
}

export function persistReleaseCache(
    storage: ReleaseCacheStorage,
    cache: ReadonlyMap<string, CachedReleaseList>
) {
    try {
        storage.setItem(RELEASE_CACHE_STORAGE_KEY, JSON.stringify(Object.fromEntries(cache)));
    } catch (err) {
        console.warn("Failed to persist the server-updater release cache:", err);
    }
}

/** Release relation recomputed locally so a version change mid-session cannot leave stale rows. */
export function relationFor(
    current: string | null | undefined,
    candidate: string
): "current" | "newer" | "older" | null {
    if (current === null || current === undefined) {
        return null;
    }
    const compared = compareVersionTags(current, candidate);
    if (compared === null) {
        return null;
    }
    if (compared === 0) return "current";
    return compared < 0 ? "newer" : "older";
}
