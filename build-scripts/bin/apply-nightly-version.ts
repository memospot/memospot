#!/usr/bin/env bun
/**
 * Apply the ephemeral nightly version to Cargo and npm manifests.
 *
 * Runs after dependency installation and before a Tauri build, so the produced
 * artifacts carry the nightly version without committing it.
 */

import * as fs from "node:fs";
import { findRepositoryRoot } from "../lib/repository";

const CARGO_MANIFESTS = ["Cargo.toml", "crates/memospot/Cargo.toml"] as const;
const PACKAGE_MANIFESTS = [
    "package.json",
    "build-scripts/package.json",
    "src-ui/package.json"
] as const;

const VERSION_LINE = /^version = "[^"]*"/gm;
const VALID_VERSION = /^[0-9A-Za-z][0-9A-Za-z.+-]*$/;

function normalizeLineEndings(text: string): string {
    return text.replace(/\r\n?/g, "\n");
}

/**
 * Validate the nightly version before it is written into manifests.
 */
export function validateVersion(version: string): string {
    const trimmed = version.trim();
    if (!VALID_VERSION.test(trimmed)) {
        throw new Error(`Invalid nightly version "${version}".`);
    }
    return trimmed;
}

/**
 * Replace the single top-level `version = "..."` line in a Cargo manifest.
 *
 * The input must already use LF line endings.
 */
export function replaceCargoVersion(text: string, version: string): string {
    const matches = text.match(VERSION_LINE);
    if (matches?.length !== 1) {
        throw new Error(
            `Expected exactly one top-level version line, found ${matches?.length ?? 0}.`
        );
    }
    return text.replace(VERSION_LINE, `version = "${version}"`);
}

/**
 * Replace the version field in a package.json document.
 *
 * The input must already use LF line endings.
 */
export function replacePackageVersion(text: string, version: string): string {
    const data: unknown = JSON.parse(text);
    if (typeof data !== "object" || data === null || Array.isArray(data)) {
        throw new Error("Expected package.json to contain a JSON object.");
    }
    (data as Record<string, unknown>).version = version;
    return `${JSON.stringify(data, null, 2)}\n`;
}

function writeVersion(path: string, transform: (text: string) => string): void {
    const text = normalizeLineEndings(fs.readFileSync(path, "utf8"));
    fs.writeFileSync(path, transform(text), "utf8");
}

function main(): void {
    const version = validateVersion(process.env.NIGHTLY_VERSION ?? "");
    process.chdir(findRepositoryRoot());

    for (const path of CARGO_MANIFESTS) {
        writeVersion(path, (text) => replaceCargoVersion(text, version));
    }
    for (const path of PACKAGE_MANIFESTS) {
        writeVersion(path, (text) => replacePackageVersion(text, version));
    }

    console.log(`Applied nightly version ${version}.`);
}

if (import.meta.main) {
    try {
        main();
    } catch (error) {
        const message = error instanceof Error ? error.message : String(error);
        if (process.env.GITHUB_ACTIONS) {
            console.log(`::error::${message}`);
        } else {
            console.error(message);
        }
        process.exit(1);
    }
}
