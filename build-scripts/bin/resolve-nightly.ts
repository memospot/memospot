#!/usr/bin/env bun
/**
 * Resolve the nightly version, Memos version, and missing build targets for the
 * Build (Nightly) workflow.
 *
 * Reads the GitHub Actions environment and writes step outputs to
 * `$GITHUB_OUTPUT` so the workflow matrix can consume them.
 */

import * as fs from "node:fs";
import { runSync } from "../lib/command";
import {
    fetchWithRateLimit,
    getDefaultGithubHeaders,
    getLatestReleaseTag
} from "../lib/github";
import { findRepositoryRoot } from "../lib/repository";
import type { GitHubArtifact, GitHubArtifactList } from "../types/github";

export interface BuildTarget {
    runner: string;
    rust_target: string;
    bundles: string;
}

export interface BuildMatrixEntry extends BuildTarget {
    artifact: string;
}

export interface ArtifactProvenance {
    name: string;
    expired: boolean;
    head_sha: string | undefined;
    head_branch: string | undefined;
}

const NUMERIC_VERSION = /^(\d+)\.(\d+)\.(\d+)$/;
const NUMBER_OF_VERSION_PARTS = 3;
const VERSION_COLLATOR = new Intl.Collator("en", { numeric: true });

export const BUILD_TARGETS: readonly BuildTarget[] = [
    { runner: "macos-15", rust_target: "aarch64-apple-darwin", bundles: "" },
    { runner: "macos-15-intel", rust_target: "x86_64-apple-darwin", bundles: "" },
    // RPM rejects hyphens in the version; nightlies ship deb and AppImage only.
    {
        runner: "ubuntu-22.04",
        rust_target: "x86_64-unknown-linux-gnu",
        bundles: "deb,appimage"
    },
    // MSI rejects non-numeric prerelease versions; nightlies ship NSIS only.
    { runner: "windows-2022", rust_target: "x86_64-pc-windows-msvc", bundles: "nsis" },
    { runner: "windows-2022", rust_target: "aarch64-pc-windows-msvc", bundles: "nsis" }
];

/**
 * Parse a numeric `major.minor.patch` version.
 *
 * @returns The version parts, or `null` when the value is not a numeric triple.
 */
export function parseNumericVersion(version: string): [number, number, number] | null {
    const match = NUMERIC_VERSION.exec(version);
    if (!match) {
        return null;
    }
    return [Number(match[1]), Number(match[2]), Number(match[3])];
}

function parseVersionCore(version: string): [number, number, number] | null {
    const core = version.split("+")[0].split("-")[0];
    return parseNumericVersion(core);
}

/**
 * Bump a version's patch component while preserving its numeric core.
 */
export function bumpPatchVersion(version: string): string {
    const parsed = parseVersionCore(version);
    if (!parsed) {
        throw new Error(`Cannot bump version "${version}" without a numeric core.`);
    }
    const [major, minor, patch] = parsed;
    return `${major}.${minor}.${patch + 1}`;
}

/**
 * Compare two versions, tolerating prerelease and build suffixes.
 *
 * Numeric cores compare numerically. When cores are equal, or a core is not
 * numeric, the full strings use numeric collation so a prerelease sorts above
 * its plain release, matching the previous `sort -V` behavior.
 *
 * @returns A negative value when `left` is lower, zero when equal, and a
 * positive value when `left` is higher.
 */
export function compareVersions(left: string, right: string): number {
    const leftCore = parseVersionCore(left);
    const rightCore = parseVersionCore(right);
    if (leftCore && rightCore) {
        for (let index = 0; index < NUMBER_OF_VERSION_PARTS; index++) {
            const difference = leftCore[index] - rightCore[index];
            if (difference !== 0) {
                return difference;
            }
        }
    }
    return VERSION_COLLATOR.compare(left, right);
}

function parseStableVersion(tag: string): string | null {
    const normalized = tag.replace(/^v/, "").split("-")[0];
    return parseNumericVersion(normalized) ? normalized : null;
}

/**
 * Resolve the base version for a nightly release.
 *
 * Uses the latest stable release when it is usable, otherwise bumps above
 * Cargo.toml so the nightly still sorts above the tracked version.
 */
export function resolveNightlyBase(
    cargoVersion: string,
    latestReleaseTag: string | null
): { base: string; usedFallback: boolean } {
    const stableVersion = latestReleaseTag ? parseStableVersion(latestReleaseTag) : null;
    if (stableVersion) {
        const nextPatch = bumpPatchVersion(stableVersion);
        return {
            base: compareVersions(nextPatch, cargoVersion) >= 0 ? nextPatch : cargoVersion,
            usedFallback: false
        };
    }
    return { base: bumpPatchVersion(cargoVersion), usedFallback: true };
}

/**
 * Compose the nightly version string.
 *
 * `usedFallback` reports that no usable stable release was found, so the caller
 * can warn before the nightly version silently diverges from the release line.
 */
export function resolveNightlyVersion(options: {
    cargoVersion: string;
    latestReleaseTag: string | null;
    commitDate: string;
    runNumber: string;
}): { version: string; usedFallback: boolean } {
    const { base, usedFallback } = resolveNightlyBase(
        options.cargoVersion,
        options.latestReleaseTag
    );
    return {
        version: `${base}-nightly.${options.commitDate}.${options.runNumber}`,
        usedFallback
    };
}

/**
 * Format a commit timestamp as a UTC `YYYYMMDD` date.
 */
export function formatCommitDate(epochSeconds: number): string {
    if (!Number.isFinite(epochSeconds)) {
        throw new Error(`Invalid commit timestamp "${epochSeconds}".`);
    }
    return new Date(epochSeconds * 1000).toISOString().slice(0, 10).replaceAll("-", "");
}

/**
 * Restrict a Memos tag to characters allowed in artifact names.
 */
export function sanitizeMemosVersion(version: string): string {
    return version.replace(/[^A-Za-z0-9._-]/g, "-");
}

/**
 * Build the artifact name for a target.
 */
export function makeArtifactName(
    rustTarget: string,
    shortSha: string,
    memosVersion: string
): string {
    return `memospot-${rustTarget}-${shortSha}-memos-${sanitizeMemosVersion(memosVersion)}`;
}

/**
 * Check whether an artifact was produced by the same commit on the same branch.
 */
export function isReusableArtifact(
    artifact: ArtifactProvenance,
    headSha: string,
    headBranch: string
): boolean {
    return (
        !artifact.expired &&
        artifact.head_sha === headSha &&
        artifact.head_branch === headBranch
    );
}

/**
 * Select targets that still need a build.
 */
export function selectMissingTargets(options: {
    targets: readonly BuildTarget[];
    shortSha: string;
    memosVersion: string;
    reusableArtifactNames: ReadonlySet<string>;
}): BuildMatrixEntry[] {
    return options.targets
        .map((target) => ({
            ...target,
            artifact: makeArtifactName(
                target.rust_target,
                options.shortSha,
                options.memosVersion
            )
        }))
        .filter((entry) => !options.reusableArtifactNames.has(entry.artifact));
}

/**
 * Extract the next-page URL from a GitHub `Link` header.
 */
export function parseNextPageUrl(linkHeader: string | null): string | null {
    if (!linkHeader) {
        return null;
    }
    for (const segment of linkHeader.split(",")) {
        const match = /<([^>]+)>\s*;\s*rel="next"/.exec(segment);
        if (match) {
            return match[1];
        }
    }
    return null;
}

function toArtifactProvenance(artifact: GitHubArtifact): ArtifactProvenance {
    return {
        name: artifact.name,
        expired: artifact.expired,
        head_sha: artifact.workflow_run?.head_sha,
        head_branch: artifact.workflow_run?.head_branch
    };
}

async function listArtifactProvenance(
    repository: string,
    artifactName: string
): Promise<ArtifactProvenance[]> {
    let url: string | null =
        `https://api.github.com/repos/${repository}/actions/artifacts?name=${encodeURIComponent(artifactName)}&per_page=100`;
    const artifacts: ArtifactProvenance[] = [];
    while (url) {
        const response = await fetchWithRateLimit(url);
        const page = (await response.json()) as GitHubArtifactList;
        artifacts.push(...page.artifacts.map(toArtifactProvenance));
        url = parseNextPageUrl(response.headers.get("link"));
    }
    return artifacts;
}

/**
 * Read the workspace version from a Cargo manifest.
 */
export function parseCargoVersion(text: string): string {
    const match = /^version = "([^"]*)"/m.exec(text);
    if (!match) {
        throw new Error("Unable to read the workspace version from Cargo.toml.");
    }
    return match[1];
}

function readCargoVersion(): string {
    return parseCargoVersion(fs.readFileSync("Cargo.toml", "utf8"));
}

async function getLatestStableReleaseTag(repository: string): Promise<string | null> {
    const url = `https://api.github.com/repos/${repository}/releases/latest`;
    try {
        const response = await fetch(url, {
            headers: getDefaultGithubHeaders(),
            signal: AbortSignal.timeout(15_000)
        });
        if (!response.ok) {
            console.debug(
                `Stable release lookup failed: ${response.status} ${response.statusText}`
            );
            return null;
        }
        const release = (await response.json()) as { tag_name?: string };
        return release.tag_name ?? null;
    } catch (error) {
        console.debug(
            `Stable release lookup failed: ${error instanceof Error ? error.message : String(error)}`
        );
        return null;
    }
}

async function resolveMemosVersion(input: string | undefined): Promise<string> {
    const requested = input ?? "";
    if (requested.length > 0 && requested !== "latest" && requested !== "NOT_SET") {
        if (!/^[A-Za-z0-9._-]+$/.test(requested)) {
            throw new Error("Invalid memos-version input.");
        }
        return requested;
    }
    const latest = await getLatestReleaseTag("memospot/memos-builds");
    if (!latest) {
        throw new Error("Failed to resolve Memos version.");
    }
    return latest;
}

function requireEnv(name: string): string {
    const value = process.env[name];
    if (!value) {
        throw new Error(`${name} is not set.`);
    }
    return value;
}

function writeGithubOutputs(outputs: Record<string, string>): void {
    const content = Object.entries(outputs)
        .map(([key, value]) => `${key}=${value}`)
        .join("\n");
    const outputFile = process.env.GITHUB_OUTPUT;
    if (outputFile) {
        fs.appendFileSync(outputFile, `${content}\n`);
        return;
    }
    console.log(content);
}

async function main(): Promise<void> {
    process.chdir(findRepositoryRoot());

    const repository = requireEnv("GITHUB_REPOSITORY");
    const headSha = requireEnv("GITHUB_SHA");
    const headBranch = requireEnv("GITHUB_REF_NAME");
    const runNumber = requireEnv("GITHUB_RUN_NUMBER");

    const shortSha = headSha.slice(0, 7);
    const commitEpochSeconds = Number(
        runSync("git", ["show", "-s", "--format=%ct", "HEAD"]).stdout.trim()
    );
    const commitDate = formatCommitDate(commitEpochSeconds);
    const cargoVersion = readCargoVersion();
    const latestReleaseTag = await getLatestStableReleaseTag(repository);
    const { version: nightlyVersion, usedFallback } = resolveNightlyVersion({
        cargoVersion,
        latestReleaseTag,
        commitDate,
        runNumber
    });
    if (usedFallback) {
        console.log(
            `::warning::Stable release lookup failed or was unusable; basing nightly version on Cargo.toml ${cargoVersion} instead.`
        );
    }

    const memosVersion = await resolveMemosVersion(process.env.MEMOS_INPUT);
    const reusableArtifactNames = new Set<string>();
    for (const target of BUILD_TARGETS) {
        const artifact = makeArtifactName(target.rust_target, shortSha, memosVersion);
        const artifacts = await listArtifactProvenance(repository, artifact);
        if (artifacts.some((entry) => isReusableArtifact(entry, headSha, headBranch))) {
            console.log(`Artifact ${artifact} already exists; skipping ${target.rust_target}.`);
            reusableArtifactNames.add(artifact);
        }
    }

    const matrix = selectMissingTargets({
        targets: BUILD_TARGETS,
        shortSha,
        memosVersion,
        reusableArtifactNames
    });

    writeGithubOutputs({
        nightly_version: nightlyVersion,
        memos_version: memosVersion,
        matrix: JSON.stringify(matrix)
    });

    console.log(`Nightly version: ${nightlyVersion}`);
    console.log(`Memos version: ${memosVersion}`);
    console.log(`Missing targets: ${matrix.length}`);
}

if (import.meta.main) {
    main().catch((error) => {
        const message = error instanceof Error ? error.message : String(error);
        if (process.env.GITHUB_ACTIONS) {
            console.log(`::error::${message}`);
        } else {
            console.error(message);
        }
        process.exit(1);
    });
}
